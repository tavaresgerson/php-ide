//! DBML tokens with their place in the text (byte offsets, line and
//! column), so the parser can keep each block's original text (D38) and
//! report errors where they are. Comments (`//`, `/* */`) are dropped;
//! line breaks are tokens, because a table's body is one item per line.

/// One token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Tok {
    /// A bare word: keyword or name (`Table`, `users`, `not`).
    Ident(String),
    /// `"a name"`, unquoted.
    Quoted(String),
    /// `'text'` or `'''text'''`, unescaped (multi-line ones dedented).
    Str(String),
    /// `` `expression` ``, without the backquotes.
    Expr(String),
    Number(String),
    /// `#rgb` or `#rrggbb`, with the `#`.
    Color(String),
    Sym(char),
    Newline,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Token {
    pub tok: Tok,
    pub start: usize,
    pub end: usize,
    pub line: usize,
    pub column: usize,
}

impl Token {
    /// The name this token stands for (a bare or quoted word).
    pub(crate) fn name(&self) -> Option<&str> {
        match &self.tok {
            Tok::Ident(text) | Tok::Quoted(text) => Some(text),
            _ => None,
        }
    }

    /// Whether this is the keyword `word` (any case).
    pub(crate) fn is(&self, word: &str) -> bool {
        matches!(&self.tok, Tok::Ident(text) if text.eq_ignore_ascii_case(word))
    }

    pub(crate) fn is_sym(&self, c: char) -> bool {
        self.tok == Tok::Sym(c)
    }
}

/// A lexing error: an unterminated string or comment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LexError {
    pub at: usize,
    pub message: String,
}

pub(crate) fn tokenize(text: &str) -> Result<Vec<Token>, LexError> {
    let mut lexer = Lexer {
        text,
        bytes: text.as_bytes(),
        at: 0,
        tokens: Vec::new(),
    };
    lexer.run()?;
    let mut line = 1;
    let mut line_start = 0;
    let mut cursor = 0;
    for token in &mut lexer.tokens {
        for (offset, byte) in text.as_bytes()[cursor..token.start].iter().enumerate() {
            if *byte == b'\n' {
                line += 1;
                line_start = cursor + offset + 1;
            }
        }
        cursor = token.start;
        token.line = line;
        token.column = text[line_start..token.start].chars().count() + 1;
    }
    Ok(lexer.tokens)
}

struct Lexer<'a> {
    text: &'a str,
    bytes: &'a [u8],
    at: usize,
    tokens: Vec<Token>,
}

impl Lexer<'_> {
    fn run(&mut self) -> Result<(), LexError> {
        while self.at < self.bytes.len() {
            let c = self.bytes[self.at];
            let next = self.bytes.get(self.at + 1).copied();
            match c {
                b'\n' => self.push(Tok::Newline, self.at, self.at + 1),
                b' ' | b'\t' | b'\r' => self.at += 1,
                b'/' if next == Some(b'/') => self.skip_to(b"\n", false)?,
                b'/' if next == Some(b'*') => self.skip_to(b"*/", true)?,
                b'\'' => self.string()?,
                b'"' => self.delimited(b'"', Tok::Quoted)?,
                b'`' => self.delimited(b'`', Tok::Expr)?,
                b'#' => self.color(),
                _ if c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80 => self.word(),
                _ => {
                    let ch = self.text[self.at..].chars().next().unwrap_or(' ');
                    self.push(Tok::Sym(ch), self.at, self.at + ch.len_utf8());
                }
            }
        }
        Ok(())
    }

    fn push(&mut self, tok: Tok, start: usize, end: usize) {
        self.tokens.push(Token {
            tok,
            start,
            end,
            line: 0,
            column: 0,
        });
        self.at = end;
    }

    fn skip_to(&mut self, end: &[u8], required: bool) -> Result<(), LexError> {
        let from = self.at + 2;
        match find(&self.bytes[from..], end) {
            Some(offset) if end == b"\n" => self.at = from + offset,
            Some(offset) => self.at = from + offset + end.len(),
            None if required => {
                return Err(LexError {
                    at: self.at,
                    message: "unterminated comment".into(),
                })
            }
            None => self.at = self.bytes.len(),
        }
        Ok(())
    }

    fn word(&mut self) {
        let start = self.at;
        let mut end = start;
        while end < self.bytes.len() {
            let b = self.bytes[end];
            if b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80 {
                end += 1;
            } else {
                break;
            }
        }
        let word = &self.text[start..end];
        let numeric = word.bytes().all(|b| b.is_ascii_digit());
        if numeric
            && self.bytes.get(end) == Some(&b'.')
            && self.bytes.get(end + 1).is_some_and(u8::is_ascii_digit)
        {
            let mut tail = end + 1;
            while self.bytes.get(tail).is_some_and(u8::is_ascii_digit) {
                tail += 1;
            }
            let number = self.text[start..tail].to_string();
            return self.push(Tok::Number(number), start, tail);
        }
        let tok = if numeric {
            Tok::Number(word.to_string())
        } else {
            Tok::Ident(word.to_string())
        };
        self.push(tok, start, end);
    }

    fn color(&mut self) {
        let start = self.at;
        let mut end = start + 1;
        while self.bytes.get(end).is_some_and(u8::is_ascii_hexdigit) {
            end += 1;
        }
        let tok = Tok::Color(self.text[start..end].to_string());
        self.push(tok, start, end);
    }

    /// `"…"` and `` `…` `` with `\` escapes.
    fn delimited(&mut self, quote: u8, make: fn(String) -> Tok) -> Result<(), LexError> {
        let start = self.at;
        let (content, end) = self.until(start + 1, &[quote])?;
        self.push(make(content), start, end);
        Ok(())
    }

    fn string(&mut self) -> Result<(), LexError> {
        let start = self.at;
        if self.bytes[start..].starts_with(b"'''") {
            let (content, end) = self.until(start + 3, b"'''")?;
            self.push(Tok::Str(dedent(&content)), start, end);
        } else {
            let (content, end) = self.until(start + 1, b"'")?;
            self.push(Tok::Str(content), start, end);
        }
        Ok(())
    }

    /// The text up to `close` (unescaped) and the offset after it.
    fn until(&self, from: usize, close: &[u8]) -> Result<(String, usize), LexError> {
        let mut out = String::new();
        let mut at = from;
        while at < self.bytes.len() {
            if self.bytes[at..].starts_with(close) {
                return Ok((out, at + close.len()));
            }
            let ch = self.text[at..].chars().next().unwrap_or(' ');
            if ch == '\\' {
                let escaped = self.text[at + 1..].chars().next();
                match escaped {
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some(other) => out.push(other),
                    None => {}
                }
                at += 1 + escaped.map_or(0, char::len_utf8);
                continue;
            }
            out.push(ch);
            at += ch.len_utf8();
        }
        Err(LexError {
            at: from,
            message: "unterminated string".into(),
        })
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// A multi-line string without its first and last line breaks and the
/// indentation all its lines share.
pub(crate) fn dedent(text: &str) -> String {
    let text = text.strip_prefix('\n').unwrap_or(text);
    let text = text.strip_prefix("\r\n").unwrap_or(text);
    let trimmed = match text.rfind('\n') {
        Some(at) if text[at + 1..].trim().is_empty() => &text[..at],
        _ => text,
    };
    let indent = trimmed
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| line.len() - line.trim_start().len())
        .min()
        .unwrap_or(0);
    trimmed
        .lines()
        .map(|line| line.get(indent..).unwrap_or(line.trim_start()))
        .collect::<Vec<_>>()
        .join("\n")
}
