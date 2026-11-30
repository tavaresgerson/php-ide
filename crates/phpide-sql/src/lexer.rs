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
//!   `DELIMITER` command;
//! - SQL Server: `[…]` identifiers, `N'…'` strings, `GO` on a line of its
//!   own between batches (a client command, never sent), `;` that does not
//!   end a statement inside `BEGIN … END` and `CASE … END`, and procedures,
//!   functions and triggers that run to the next `GO`;
//! - Oracle: `q'[…]'` (and `N'…'`, `nq'…'`) strings, a `/` on a line of its
//!   own as a terminator, and PL/SQL (`BEGIN`, `DECLARE`, `CREATE PROCEDURE`,
//!   `FUNCTION`, `PACKAGE`, `TRIGGER`, `TYPE`) that runs to that `/`;
//! - ClickHouse: backslash escapes in strings.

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
    /// The statement terminator: `;`, the one set with `DELIMITER`, a SQL
    /// Server `GO` line or an Oracle `/` line.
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

/// What a `;` means in the statement being read (SQL Server and Oracle).
#[derive(Debug, Default)]
struct Blocks {
    /// The first code words of the statement, lower case (four at most).
    first: Vec<String>,
    /// `BEGIN … END` and `CASE … END` open (SQL Server).
    depth: usize,
    /// The statement runs to the next `GO` (SQL Server procedures,
    /// functions, triggers) or `/` line (Oracle PL/SQL).
    to_separator: bool,
}

impl Blocks {
    fn word(&mut self, word: &str, next: Option<String>, dialect: Dialect) {
        let lower = word.to_ascii_lowercase();
        if self.first.len() < 4 {
            self.first.push(lower.clone());
            self.to_separator = match dialect {
                Dialect::SqlServer => sqlserver_module(&self.first),
                Dialect::Oracle => plsql(&self.first),
                _ => false,
            };
        }
        if dialect != Dialect::SqlServer {
            return;
        }
        match lower.as_str() {
            // BEGIN TRAN(SACTION), BEGIN DISTRIBUTED TRAN, BEGIN DIALOG and
            // BEGIN CONVERSATION open no block.
            "begin"
                if !matches!(
                    next.as_deref(),
                    Some("tran" | "transaction" | "distributed" | "dialog" | "conversation")
                ) =>
            {
                self.depth += 1
            }
            "case" => self.depth += 1,
            "end" => self.depth = self.depth.saturating_sub(1),
            _ => {}
        }
    }

    /// Whether a `;` here ends the statement.
    fn ends_at_semicolon(&self) -> bool {
        self.depth == 0 && !self.to_separator
    }
}

/// `CREATE`/`ALTER`/`CREATE OR ALTER` of a procedure, function or trigger:
/// its body is the rest of the batch.
fn sqlserver_module(first: &[String]) -> bool {
    let words: Vec<&str> = first.iter().map(String::as_str).collect();
    let object = match words.as_slice() {
        ["create" | "alter", "or", "alter", object, ..] => *object,
        ["create" | "alter", object, ..] => *object,
        _ => return false,
    };
    matches!(object, "proc" | "procedure" | "function" | "trigger")
}

/// An anonymous block or a stored PL/SQL unit, ended by a `/` line.
fn plsql(first: &[String]) -> bool {
    let words: Vec<&str> = first.iter().map(String::as_str).collect();
    let rest = match words.as_slice() {
        ["begin" | "declare", ..] => return true,
        ["create", "or", "replace", rest @ ..] => rest,
        ["create", rest @ ..] => rest,
        _ => return false,
    };
    let rest = match rest {
        ["editionable" | "noneditionable", rest @ ..] => rest,
        rest => rest,
    };
    matches!(
        rest.first(),
        Some(&("procedure" | "function" | "package" | "trigger" | "type"))
    )
}

/// The tokens of `sql`, covering every byte, in order.
pub fn tokenize(sql: &str, dialect: Dialect) -> Vec<Token> {
    let bytes = sql.as_bytes();
    let postgres = dialect == Dialect::PostgreSql;
    let mysql = dialect == Dialect::MySql;
    let sqlserver = dialect == Dialect::SqlServer;
    let oracle = dialect == Dialect::Oracle;
    // Backslash escapes in '…' strings.
    let backslash = mysql || dialect == Dialect::ClickHouse;
    let mut tokens = Vec::new();
    let mut delimiter = String::from(";");
    let mut statement_has_code = false;
    let mut blocks = Blocks::default();
    let mut index = 0;
    while index < bytes.len() {
        let start = index;
        let rest = &bytes[index..];
        // `GO` (SQL Server) and `/` (Oracle) on a line of their own end the
        // statement wherever they are.
        if (sqlserver || oracle) && at_line_start(bytes, index) {
            let end = line_end(bytes, index);
            let line = &sql[index..end];
            if (sqlserver && go_line(line)) || (oracle && line.trim() == "/") {
                tokens.push(Token {
                    kind: TokenKind::Terminator,
                    range: index..end,
                });
                index = end;
                statement_has_code = false;
                blocks = Blocks::default();
                continue;
            }
        }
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
        let kind = if rest.starts_with(delimiter.as_bytes())
            && (!(sqlserver || oracle) || blocks.ends_at_semicolon())
        {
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
                    index = quote_end(bytes, index, b'\'', backslash);
                    TokenKind::String
                }
                b'[' if sqlserver => {
                    index = bracket_end(bytes, index);
                    TokenKind::QuotedIdent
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
                    let next = bytes.get(index + 1).copied();
                    if let Some(end) = oracle.then(|| q_quote_end(bytes, index)).flatten() {
                        // Oracle `q'[…]'`, `nq'…'`.
                        index = end;
                        TokenKind::String
                    } else if postgres && (byte == b'e' || byte == b'E') && next == Some(b'\'') {
                        // PostgreSQL `E'…'`: a string with backslash escapes.
                        index = quote_end(bytes, index + 1, b'\'', true);
                        TokenKind::String
                    } else if (sqlserver || oracle)
                        && (byte == b'n' || byte == b'N')
                        && next == Some(b'\'')
                    {
                        // `N'…'`: a national (Unicode) string.
                        index = quote_end(bytes, index + 1, b'\'', false);
                        TokenKind::String
                    } else {
                        index = word_end(bytes, index);
                        if sqlserver || oracle {
                            let word = &sql[start..index];
                            let next = (sqlserver && word.eq_ignore_ascii_case("begin"))
                                .then(|| next_word(sql, index))
                                .flatten();
                            blocks.word(word, next, dialect);
                        }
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
            TokenKind::Terminator => {
                statement_has_code = false;
                blocks = Blocks::default();
            }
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

/// A SQL Server `GO` line: `GO`, optionally a count, optionally a comment.
fn go_line(line: &str) -> bool {
    let line = line.trim();
    let Some(head) = line.get(..2) else {
        return false;
    };
    let after = &line[2..];
    // `GOTO x` and `go_on` are code.
    if !head.eq_ignore_ascii_case("go")
        || !(after.is_empty() || after.starts_with(char::is_whitespace))
    {
        return false;
    }
    let rest = after
        .trim_start()
        .trim_start_matches(|c: char| c.is_ascii_digit())
        .trim_start();
    rest.is_empty() || rest.starts_with("--")
}

/// The next word after `index` (spaces and comments skipped), lower case.
fn next_word(sql: &str, mut index: usize) -> Option<String> {
    let bytes = sql.as_bytes();
    loop {
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        let rest = &bytes[index..];
        if rest.starts_with(b"--") {
            index = line_end(bytes, index);
        } else if rest.starts_with(b"/*") {
            index = block_comment_end(bytes, index, false);
        } else {
            break;
        }
    }
    if index < bytes.len() && is_ident_start(bytes[index]) {
        let end = word_end(bytes, index);
        Some(sql[index..end].to_ascii_lowercase())
    } else {
        None
    }
}

/// One past a SQL Server `[…]` identifier (`]]` is a `]`).
fn bracket_end(bytes: &[u8], index: usize) -> usize {
    let mut at = index + 1;
    while at < bytes.len() {
        if bytes[at] == b']' {
            if bytes.get(at + 1) == Some(&b']') {
                at += 2;
            } else {
                return at + 1;
            }
        } else {
            at += 1;
        }
    }
    bytes.len()
}

/// One past an Oracle quoted string `q'X…X'` (`nq'…'`, any case) starting
/// at `index`, where `[`, `{`, `(` and `<` close with their pair; `None`
/// when there is none here.
fn q_quote_end(bytes: &[u8], index: usize) -> Option<usize> {
    let mut at = index;
    if matches!(bytes[at], b'n' | b'N') {
        at += 1;
    }
    if !matches!(bytes.get(at), Some(b'q' | b'Q')) || bytes.get(at + 1) != Some(&b'\'') {
        return None;
    }
    if index > 0 && is_ident(bytes[index - 1]) {
        return None;
    }
    let open = *bytes.get(at + 2)?;
    let close = match open {
        b'[' => b']',
        b'{' => b'}',
        b'(' => b')',
        b'<' => b'>',
        other => other,
    };
    let body = at + 3;
    let mut end = body;
    while end + 1 < bytes.len() {
        if bytes[end] == close && bytes[end + 1] == b'\'' {
            return Some(end + 2);
        }
        end += 1;
    }
    Some(bytes.len())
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

    #[test]
    fn sqlserver_oracle_and_clickhouse_quotes() {
        use TokenKind::*;
        assert_eq!(
            kinds("SELECT [a]]b], N'ação' FROM [dbo].[t]", Dialect::SqlServer),
            [
                (Word, "SELECT"),
                (QuotedIdent, "[a]]b]"),
                (Punct, ","),
                (String, "N'ação'"),
                (Word, "FROM"),
                (QuotedIdent, "[dbo]"),
                (Punct, "."),
                (QuotedIdent, "[t]"),
            ]
        );
        // `[` is an operator elsewhere (PostgreSQL arrays).
        assert_eq!(kinds("SELECT a[1]", Dialect::PostgreSql)[2], (Punct, "["));
        assert_eq!(
            kinds(
                "SELECT q'[it's; ok]', nq'{x}', q'!a!' FROM dual",
                Dialect::Oracle
            ),
            [
                (Word, "SELECT"),
                (String, "q'[it's; ok]'"),
                (Punct, ","),
                (String, "nq'{x}'"),
                (Punct, ","),
                (String, "q'!a!'"),
                (Word, "FROM"),
                (Word, "dual"),
            ]
        );
        assert_eq!(
            kinds("SELECT 'a\\'b;' FROM t", Dialect::ClickHouse)[1],
            (String, "'a\\'b;'")
        );
    }
}
