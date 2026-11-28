//! The SQL lexer shared by the splitter, parameters and analysis.
//!
//! Tokens cover the whole text (whitespace and comments included), so a
//! caller can rebuild the text or map a byte offset to its token. Dialect
//! rules:
//! - all: `'…'`, `"…"` and `` `…` `` quotes (doubled quote escapes), `-- …` and
//!   `/* … */` comments, `;` terminator, `?` and `:name` parameters;
//! - PostgreSQL: dollar quoting (`$$ … $$`, `$tag$ … $tag$`), `E'…'` strings
//!   with backslash escapes, nested block comments, `$1` parameters, and the
//!   `?|`/`?&` JSON operators;
//! - MySQL/MariaDB: `# …` comments, backslash escapes in strings, `"…"` as a
//!   string, `/*! … */` (executable comments are code) and the client's
//!   `DELIMITER` command.

use std::ops::Range;

use crate::Dialect;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    Whitespace,
    LineComment,
    BlockComment,
    /// MySQL `/*! … */`: runs on the server, so it is code.
    ExecutableComment,
    /// `'…'` (and MySQL `"…"`).
    String,
    /// `"…"` or `` `…` ``.
    QuotedIdent,
    /// PostgreSQL `$$ … $$` or `$tag$ … $tag$`.
    DollarString,
    /// Keywords and identifiers.
    Word,
    Number,
    /// `?`, `?1`, `:name` and (PostgreSQL) `$1`.
    Parameter,
    /// Operators and punctuation, one character (`::` is one token).
    Punct,
    /// The statement terminator: `;`, or the one set with `DELIMITER`.
    Terminator,
    /// A MySQL client `DELIMITER` line (never sent to the server).
    DelimiterCommand,
}

impl TokenKind {
    /// Whether the token is part of a statement (not space, comment or
    /// terminator).
    pub fn is_code(self) -> bool {
        !matches!(
            self,
            TokenKind::Whitespace
                | TokenKind::LineComment
                | TokenKind::BlockComment
                | TokenKind::Terminator
                | TokenKind::DelimiterCommand
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    pub range: Range<usize>,
}

impl Token {
    pub fn text<'a>(&self, sql: &'a str) -> &'a str {
        &sql[self.range.clone()]
    }
}

/// The tokens of `sql`, covering every byte, in order.
pub fn tokenize(sql: &str, dialect: Dialect) -> Vec<Token> {
    let bytes = sql.as_bytes();
    let postgres = dialect == Dialect::PostgreSql;
    let mysql = dialect == Dialect::MySql;
    let mut tokens = Vec::new();
    let mut delimiter = String::from(";");
    let mut statement_has_code = false;
    let mut index = 0;
    while index < bytes.len() {
        let start = index;
        let rest = &bytes[index..];
        if mysql && !statement_has_code && at_line_start(bytes, index) {
            if let Some(command) = delimiter_command(sql, index) {
                if let Some(value) = command.value {
                    delimiter = value;
                }
                tokens.push(Token {
                    kind: TokenKind::DelimiterCommand,
                    range: index..command.next,
                });
                index = command.next;
                continue;
            }
        }
        let kind = if rest.starts_with(delimiter.as_bytes()) {
            index += delimiter.len();
            TokenKind::Terminator
        } else {
            match bytes[index] {
                b'-' if rest.starts_with(b"--") => {
                    index = line_end(bytes, index);
                    TokenKind::LineComment
                }
                b'#' if mysql => {
                    index = line_end(bytes, index);
                    TokenKind::LineComment
                }
                b'/' if rest.starts_with(b"/*") => {
                    index = block_comment_end(bytes, index, postgres);
                    if mysql && rest.starts_with(b"/*!") {
                        TokenKind::ExecutableComment
                    } else {
                        TokenKind::BlockComment
                    }
                }
                b'\'' => {
                    index = quote_end(bytes, index, b'\'', mysql);
                    TokenKind::String
                }
                b'"' => {
                    index = quote_end(bytes, index, b'"', mysql);
                    if mysql {
                        TokenKind::String
                    } else {
                        TokenKind::QuotedIdent
                    }
                }
                b'`' => {
                    index = quote_end(bytes, index, b'`', false);
                    TokenKind::QuotedIdent
                }
                b'$' if postgres => match dollar_quote_end(sql, index) {
                    Some(end) => {
                        index = end;
                        TokenKind::DollarString
                    }
                    None if bytes.get(index + 1).is_some_and(u8::is_ascii_digit) => {
                        index = digits_end(bytes, index + 1);
                        TokenKind::Parameter
                    }
                    None => {
                        index += 1;
                        TokenKind::Punct
                    }
                },
                byte if byte.is_ascii_whitespace() => {
                    while index < bytes.len() && bytes[index].is_ascii_whitespace() {
                        index += 1;
                    }
                    TokenKind::Whitespace
                }
                byte if is_ident_start(byte) => {
                    // PostgreSQL `E'…'`: a string with backslash escapes.
                    if postgres
                        && (byte == b'e' || byte == b'E')
                        && bytes.get(index + 1) == Some(&b'\'')
                    {
                        index = quote_end(bytes, index + 1, b'\'', true);
                        TokenKind::String
                    } else {
                        index = word_end(bytes, index);
                        TokenKind::Word
                    }
                }
                byte if byte.is_ascii_digit()
                    || (byte == b'.' && bytes.get(index + 1).is_some_and(u8::is_ascii_digit)) =>
                {
                    index = number_end(bytes, index);
                    TokenKind::Number
                }
                b'?' => {
                    if postgres && matches!(bytes.get(index + 1), Some(b'|' | b'&')) {
                        index += 2;
                        TokenKind::Punct
                    } else {
                        index = digits_end(bytes, index + 1);
                        TokenKind::Parameter
                    }
                }
                b':' => {
                    let next = bytes.get(index + 1).copied();
                    if next == Some(b':') {
                        index += 2;
                        TokenKind::Punct
                    } else if next.is_some_and(is_ident_start) {
                        index = word_end(bytes, index + 1);
                        TokenKind::Parameter
                    } else {
                        index += 1;
                        TokenKind::Punct
                    }
                }
                _ => {
                    // Bytes of a multi-byte character are words, so every
                    // token ends on a character boundary.
                    index += 1;
                    TokenKind::Punct
                }
            }
        };
        match kind {
            TokenKind::Terminator => statement_has_code = false,
            kind if kind.is_code() => statement_has_code = true,
            _ => {}
        }
        tokens.push(Token {
            kind,
            range: start..index,
        });
    }
    tokens
}

fn is_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || byte >= 0x80
}

fn is_ident(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte >= 0x80
}

fn word_end(bytes: &[u8], mut index: usize) -> usize {
    while index < bytes.len() && (is_ident(bytes[index]) || bytes[index] == b'$') {
        index += 1;
    }
    index
}

fn digits_end(bytes: &[u8], mut index: usize) -> usize {
    while index < bytes.len() && bytes[index].is_ascii_digit() {
        index += 1;
    }
    index
}

/// `12`, `1.5`, `.5`, `1e-3`, `0x1F` (hex and suffixes stay in the token).
fn number_end(bytes: &[u8], mut index: usize) -> usize {
    while index < bytes.len() {
        let byte = bytes[index];
        let exponent_sign = (byte == b'+' || byte == b'-')
            && matches!(bytes[index - 1], b'e' | b'E')
            && bytes.get(index + 1).is_some_and(u8::is_ascii_digit);
        if is_ident(byte) || byte == b'.' || exponent_sign {
            index += 1;
        } else {
            break;
        }
    }
    index
}

fn at_line_start(bytes: &[u8], index: usize) -> bool {
    bytes[..index]
        .iter()
        .rev()
        .take_while(|byte| **byte != b'\n')
        .all(|byte| *byte == b' ' || *byte == b'\t' || *byte == b'\r')
}

struct DelimiterCommand {
    value: Option<String>,
    next: usize,
}

/// `DELIMITER <token>` on its own line (a mysql client command, never sent).
fn delimiter_command(sql: &str, index: usize) -> Option<DelimiterCommand> {
    const WORD: &str = "delimiter";
    let line = &sql[index..line_end(sql.as_bytes(), index)];
    let head = line.get(..WORD.len())?;
    if !head.eq_ignore_ascii_case(WORD) {
        return None;
    }
    let tail = &line[WORD.len()..];
    if !tail.starts_with([' ', '\t']) {
        return None;
    }
    let value = tail.split_whitespace().next().map(str::to_string);
    Some(DelimiterCommand {
        value,
        next: index + line.len(),
    })
}

/// Index of the `\n` ending the line (or the end of the text).
fn line_end(bytes: &[u8], index: usize) -> usize {
    bytes[index..]
        .iter()
        .position(|byte| *byte == b'\n')
        .map_or(bytes.len(), |at| index + at)
}

/// One past the end of a `/* … */` comment (unterminated: end of text).
fn block_comment_end(bytes: &[u8], index: usize, nested: bool) -> usize {
    let mut depth = 0usize;
    let mut at = index;
    while at + 1 < bytes.len() {
        if bytes[at] == b'/' && bytes[at + 1] == b'*' {
            if depth == 0 || nested {
                depth += 1;
            }
            at += 2;
        } else if bytes[at] == b'*' && bytes[at + 1] == b'/' {
            depth -= 1;
            at += 2;
            if depth == 0 {
                return at;
            }
        } else {
            at += 1;
        }
    }
    bytes.len()
}

/// One past the closing quote (unterminated: end of text). A doubled quote is
/// an escaped quote; with `backslash`, so is `\'`.
fn quote_end(bytes: &[u8], index: usize, quote: u8, backslash: bool) -> usize {
    let mut at = index + 1;
    while at < bytes.len() {
        match bytes[at] {
            b'\\' if backslash => at += 2,
            byte if byte == quote => {
                if bytes.get(at + 1) == Some(&quote) {
                    at += 2;
                } else {
                    return at + 1;
                }
            }
            _ => at += 1,
        }
    }
    bytes.len()
}

/// One past a PostgreSQL dollar-quoted string starting at `index`, or `None`
/// when the `$` does not open one (`$1` parameters, `a$b` identifiers).
fn dollar_quote_end(sql: &str, index: usize) -> Option<usize> {
    let bytes = sql.as_bytes();
    if index > 0 && is_ident(bytes[index - 1]) {
        return None;
    }
    let tag_len = bytes[index + 1..]
        .iter()
        .position(|byte| !is_ident(*byte))
        .unwrap_or(bytes.len() - index - 1);
    if bytes.get(index + 1 + tag_len) != Some(&b'$') {
        return None;
    }
    if tag_len > 0 && bytes[index + 1].is_ascii_digit() {
        return None;
    }
    let tag = &sql[index..index + tag_len + 2];
    let body = index + tag.len();
    Some(
        sql[body..]
            .find(tag)
            .map_or(sql.len(), |at| body + at + tag.len()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(sql: &str, dialect: Dialect) -> Vec<(TokenKind, &str)> {
        tokenize(sql, dialect)
            .into_iter()
            .filter(|token| token.kind != TokenKind::Whitespace)
            .map(|token| (token.kind, &sql[token.range]))
            .collect()
    }

    #[test]
    fn tokens_cover_the_text() {
        let sql = "SELECT a.\"b c\", 'x''y', 1.5e-3, $$body$$ -- c\n/* d */ FROM t WHERE id = :id;";
        let tokens = tokenize(sql, Dialect::PostgreSql);
        let rebuilt: String = tokens.iter().map(|token| token.text(sql)).collect();
        assert_eq!(rebuilt, sql);
        let mut end = 0;
        for token in &tokens {
            assert_eq!(token.range.start, end);
            end = token.range.end;
        }
    }

    #[test]
    fn kinds_by_dialect() {
        use TokenKind::*;
        assert_eq!(
            kinds("SELECT x::int, :name, ?, $1 FROM t", Dialect::PostgreSql),
            [
                (Word, "SELECT"),
                (Word, "x"),
                (Punct, "::"),
                (Word, "int"),
                (Punct, ","),
                (Parameter, ":name"),
                (Punct, ","),
                (Parameter, "?"),
                (Punct, ","),
                (Parameter, "$1"),
                (Word, "FROM"),
                (Word, "t"),
            ]
        );
        // `?|` is a JSON operator in PostgreSQL; `:=` is never a parameter.
        assert_eq!(
            kinds("data ?| b, @v := 1", Dialect::PostgreSql)[1],
            (Punct, "?|")
        );
        assert!(!kinds("SET @v := 1", Dialect::MySql)
            .iter()
            .any(|(kind, _)| *kind == Parameter));
        // MySQL: "…" is a string and `#` a comment.
        assert_eq!(
            kinds("SELECT \"a\" # c", Dialect::MySql),
            [(Word, "SELECT"), (String, "\"a\""), (LineComment, "# c")]
        );
        assert_eq!(
            kinds("SELECT E'it\\'s'", Dialect::PostgreSql)[1],
            (String, "E'it\\'s'")
        );
    }
}
