//! Settings lists (`[pk, not null, default: 0, note: 'x']`), their values,
//! and column types as DBML writes them.

use super::lexer::{Tok, Token};
use super::parser::Parser;
use super::ParseError;

/// One item of a settings list.
#[derive(Debug, Clone)]
pub(crate) struct Setting {
    /// The words before `:`, lowercase, one space apart (`not null`).
    pub key: String,
    pub value: Vec<Token>,
    /// The value as written.
    pub raw: String,
}

impl Setting {
    /// The value as text (a string, a word, a color, a number).
    pub fn text(&self) -> Option<String> {
        match value(&self.value) {
            Value::Str(text)
            | Value::Word(text)
            | Value::Color(text)
            | Value::Number(text)
            | Value::Expr(text) => Some(text),
            Value::None | Value::Other => None,
        }
    }
}

/// A setting's value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Value {
    None,
    Str(String),
    Expr(String),
    Number(String),
    Color(String),
    /// Bare words, one space apart (`set null`, `true`).
    Word(String),
    Other,
}

pub(crate) fn value(tokens: &[Token]) -> Value {
    match tokens {
        [] => Value::None,
        [one] => match &one.tok {
            Tok::Str(text) => Value::Str(text.clone()),
            Tok::Expr(text) => Value::Expr(text.clone()),
            Tok::Number(text) => Value::Number(text.clone()),
            Tok::Color(text) => Value::Color(text.clone()),
            Tok::Ident(text) | Tok::Quoted(text) => Value::Word(text.clone()),
            _ => Value::Other,
        },
        [minus, number] if minus.is_sym('-') => match &number.tok {
            Tok::Number(text) => Value::Number(format!("-{text}")),
            _ => Value::Other,
        },
        many if many.iter().all(|t| matches!(t.tok, Tok::Ident(_))) => Value::Word(
            many.iter()
                .filter_map(Token::name)
                .collect::<Vec<_>>()
                .join(" "),
        ),
        _ => Value::Other,
    }
}

impl Parser<'_> {
    /// A `[ … ]` list; the parser stands on `[`.
    pub fn settings(&mut self) -> Result<Vec<Setting>, ParseError> {
        self.expect_sym('[')?;
        let mut found = Vec::new();
        let mut item: Vec<usize> = Vec::new();
        let mut depth = 0usize;
        loop {
            let Some(token) = self.peek().cloned() else {
                return Err(self.error("expected `]`"));
            };
            self.at += 1;
            match &token.tok {
                Tok::Sym(']') if depth == 0 => break,
                Tok::Sym(',') if depth == 0 => {
                    found.extend(self.setting(&item));
                    item.clear();
                }
                Tok::Newline => {}
                Tok::Sym('(') => {
                    depth += 1;
                    item.push(self.at - 1);
                }
                Tok::Sym(')') => {
                    depth = depth.saturating_sub(1);
                    item.push(self.at - 1);
                }
                _ => item.push(self.at - 1),
            }
        }
        found.extend(self.setting(&item));
        Ok(found)
    }

    fn setting(&self, indices: &[usize]) -> Option<Setting> {
        indices.first()?;
        let colon = indices.iter().position(|&i| self.toks[i].is_sym(':'));
        let (key_part, value_part) = match colon {
            Some(at) => (&indices[..at], &indices[at + 1..]),
            None => (indices, &indices[indices.len()..]),
        };
        let key = key_part
            .iter()
            .filter_map(|&i| self.toks[i].name())
            .collect::<Vec<_>>()
            .join(" ")
            .to_ascii_lowercase();
        let value: Vec<Token> = value_part.iter().map(|&i| self.toks[i].clone()).collect();
        let raw = match (value_part.first(), value_part.last()) {
            (Some(&a), Some(&b)) => self.text[self.toks[a].start..self.toks[b].end].to_string(),
            _ => String::new(),
        };
        Some(Setting { key, value, raw })
    }

    /// A column type up to its settings or the end of the line:
    /// `varchar(255)`, `"double precision"`, `decimal(10, 2)`, `int[]`,
    /// `v2.status`.
    pub fn column_type(&mut self) -> Result<String, ParseError> {
        let mut out = String::new();
        let mut depth = 0usize;
        while let Some(token) = self.peek().cloned() {
            let array = token.is_sym('[') && self.peek_at(1).is_some_and(|t| t.is_sym(']'));
            let stop = depth == 0
                && (token.tok == Tok::Newline
                    || token.is_sym('}')
                    || (token.is_sym('[') && !array));
            if stop {
                break;
            }
            self.at += 1;
            match &token.tok {
                Tok::Sym('[') => {
                    self.at += 1;
                    out.push_str("[]");
                }
                Tok::Sym('(') => {
                    depth += 1;
                    out.push('(');
                }
                Tok::Sym(')') => {
                    depth = depth.saturating_sub(1);
                    out.push(')');
                }
                Tok::Sym(',') => out.push(','),
                Tok::Sym(c) => out.push(*c),
                Tok::Str(text) => out.push_str(&format!("'{}'", text.replace('\'', "''"))),
                Tok::Ident(text) | Tok::Quoted(text) | Tok::Number(text) => {
                    let glued = out.is_empty() || out.ends_with(['(', ',', '.']);
                    if !glued {
                        out.push(' ');
                    }
                    out.push_str(text);
                }
                Tok::Expr(text) | Tok::Color(text) => out.push_str(text),
                Tok::Newline => {}
            }
        }
        if out.is_empty() {
            return Err(self.error("expected a column type"));
        }
        Ok(out)
    }
}
