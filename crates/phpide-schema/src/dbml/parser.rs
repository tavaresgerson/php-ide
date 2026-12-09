//! The DBML reader: the top-level loop and the small blocks (`Project`,
//! `enum`, `TableGroup`, sticky notes, blocks kept as read). Tables are in
//! `table.rs` and relations in `refs.rs`; the references between blocks
//! (refs, partials, areas) are resolved once every table is known.

use super::lexer::{tokenize, Tok, Token};
use super::refs::PendingRef;
use super::settings::{value, Value};
use super::{Document, Key, ParseError, SourceItem};
use crate::dbmodel::{Enum, EnumValue, Group, Model, ModelTable, Project, RawBlock, StickyNote};
use crate::model::Dialect;

/// `(schema, name)` as written.
pub(crate) type SchemaName = (Option<String>, String);

pub(crate) struct Parser<'a> {
    pub text: &'a str,
    pub toks: Vec<Token>,
    pub at: usize,
    pub model: Model,
    pub items: Vec<SourceItem>,
    pub warnings: Vec<String>,
    pub pending_refs: Vec<PendingRef>,
    /// `TablePartial` bodies by name.
    pub partials: Vec<(String, ModelTable)>,
    /// Areas and the table names they list, as written.
    pub group_tables: Vec<(u32, Vec<SchemaName>)>,
    /// The first token of the block being read.
    pub item_start: usize,
}

pub(crate) fn parse(text: &str) -> Result<Document, ParseError> {
    let toks = tokenize(text).map_err(|e| {
        let (line, column) = position(text, e.at);
        ParseError {
            line,
            column,
            message: e.message,
        }
    })?;
    let mut parser = Parser {
        text,
        toks,
        at: 0,
        model: Model::new(Dialect::PostgreSql),
        items: Vec::new(),
        warnings: Vec::new(),
        pending_refs: Vec::new(),
        partials: Vec::new(),
        group_tables: Vec::new(),
        item_start: 0,
    };
    let mut previous_end = 0;
    loop {
        parser.skip_newlines();
        let Some(first) = parser.peek().cloned() else {
            break;
        };
        parser.item_start = parser.at;
        let key = parser.item()?;
        let last = parser.at.min(parser.toks.len()).saturating_sub(1);
        let end = parser.toks[last].end;
        parser.items.push(SourceItem {
            key,
            leading: text[previous_end..first.start].to_string(),
            body: text[first.start..end].to_string(),
        });
        previous_end = end;
    }
    parser.resolve();
    let mut model = parser.model;
    model.ensure_styles();
    Ok(Document {
        base: model.clone(),
        model,
        warnings: parser.warnings,
        items: parser.items,
        trailing: text[previous_end..].to_string(),
    })
}

fn position(text: &str, at: usize) -> (usize, usize) {
    let before = &text[..at.min(text.len())];
    let line = before.matches('\n').count() + 1;
    let column = before.rsplit('\n').next().unwrap_or("").chars().count() + 1;
    (line, column)
}

impl Parser<'_> {
    pub fn peek(&self) -> Option<&Token> {
        self.toks.get(self.at)
    }

    pub fn peek_at(&self, offset: usize) -> Option<&Token> {
        self.toks.get(self.at + offset)
    }

    pub fn next(&mut self) -> Option<Token> {
        let token = self.toks.get(self.at).cloned();
        self.at += 1;
        token
    }

    pub fn skip_newlines(&mut self) {
        while self.peek().is_some_and(|t| t.tok == Tok::Newline) {
            self.at += 1;
        }
    }

    pub fn at_sym(&self, c: char) -> bool {
        self.peek().is_some_and(|t| t.is_sym(c))
    }

    pub fn eat_sym(&mut self, c: char) -> bool {
        let found = self.at_sym(c);
        if found {
            self.at += 1;
        }
        found
    }

    pub fn expect_sym(&mut self, c: char) -> Result<(), ParseError> {
        if self.eat_sym(c) {
            Ok(())
        } else {
            Err(self.error(&format!("expected `{c}`")))
        }
    }

    pub fn error(&self, message: &str) -> ParseError {
        let (line, column) = match self.peek().or(self.toks.last()) {
            Some(token) => (token.line, token.column),
            None => (1, 1),
        };
        ParseError {
            line,
            column,
            message: message.to_string(),
        }
    }

    /// A name: a bare word, a quoted name or a number (`2fa`).
    pub fn name(&mut self) -> Result<String, ParseError> {
        let token = self.peek().cloned();
        let name = match token.map(|t| t.tok) {
            Some(Tok::Ident(text) | Tok::Quoted(text) | Tok::Number(text)) => text,
            _ => return Err(self.error("expected a name")),
        };
        self.at += 1;
        Ok(name)
    }

    /// `name` or `schema.name`.
    pub fn qualified_name(&mut self) -> Result<(Option<String>, String), ParseError> {
        let first = self.name()?;
        if self.at_sym('.') {
            self.at += 1;
            let second = self.name()?;
            return Ok((Some(first), second));
        }
        Ok((None, first))
    }

    /// The end of a line inside a block: a line break, or the block's `}`.
    pub fn end_line(&mut self) -> Result<(), ParseError> {
        match self.peek() {
            Some(t) if t.tok == Tok::Newline => {
                self.at += 1;
                Ok(())
            }
            Some(t) if t.is_sym('}') => Ok(()),
            None => Ok(()),
            _ => Err(self.error("unexpected text at the end of the line")),
        }
    }

    /// A string: `'text'`, or a bare word kept as text.
    pub fn string_value(&mut self) -> Result<String, ParseError> {
        match self.next().map(|t| t.tok) {
            Some(Tok::Str(text) | Tok::Ident(text) | Tok::Quoted(text)) => Ok(text),
            _ => {
                self.at -= 1;
                Err(self.error("expected a string"))
            }
        }
    }

    /// One top-level block.
    fn item(&mut self) -> Result<Key, ParseError> {
        let Some(first) = self.peek().cloned() else {
            return Err(self.error("expected a block"));
        };
        let keyword = first.name().unwrap_or_default().to_ascii_lowercase();
        let is_named_note =
            keyword == "note" && self.peek_at(1).is_some_and(|t| t.name().is_some());
        match keyword.as_str() {
            "project" => self.project(),
            "table" => self.table(),
            "tablepartial" => self.partial(),
            "ref" => self.reference(),
            "enum" => self.enumeration(),
            "tablegroup" => self.group(),
            _ if is_named_note => self.sticky_note(),
            _ => Ok(self.raw()),
        }
    }

    fn project(&mut self) -> Result<Key, ParseError> {
        self.at += 1;
        let name = if self.at_sym('{') {
            String::new()
        } else {
            self.name()?
        };
        let id = self.model.alloc_id();
        let mut project = Project {
            id,
            name,
            ..Project::default()
        };
        self.expect_sym('{')?;
        loop {
            self.skip_newlines();
            if self.eat_sym('}') {
                break;
            }
            let key = self.name()?;
            if key.eq_ignore_ascii_case("note") {
                project.note = Some(self.note_body()?);
                self.end_line()?;
                continue;
            }
            self.expect_sym(':')?;
            let start = self.at;
            while self
                .peek()
                .is_some_and(|t| t.tok != Tok::Newline && !t.is_sym('}'))
            {
                self.at += 1;
            }
            let tokens = &self.toks[start..self.at];
            if key.eq_ignore_ascii_case("database_type") {
                if let Value::Str(label) | Value::Word(label) = value(tokens) {
                    match Dialect::from_label(&label) {
                        Some(dialect) => self.model.dialect = dialect,
                        None => self.warnings.push(format!(
                            "database_type '{label}' is not modeled; PostgreSQL is used"
                        )),
                    }
                }
            }
            let raw = self.slice(start, self.at);
            project.settings.push((key, raw));
            self.end_line()?;
        }
        self.model.project = Some(project);
        Ok(Key::Project)
    }

    /// `Note: 'text'` or `Note { 'text' }` after the word `Note`.
    pub fn note_body(&mut self) -> Result<String, ParseError> {
        if self.eat_sym(':') {
            return self.string_value();
        }
        self.expect_sym('{')?;
        self.skip_newlines();
        let text = self.string_value()?;
        self.skip_newlines();
        self.expect_sym('}')?;
        Ok(text)
    }

    /// The text of tokens `start..end`.
    pub fn slice(&self, start: usize, end: usize) -> String {
        if start >= end {
            return String::new();
        }
        self.text[self.toks[start].start..self.toks[end - 1].end].to_string()
    }

    fn enumeration(&mut self) -> Result<Key, ParseError> {
        self.at += 1;
        let (schema, name) = self.qualified_name()?;
        let alias = self.alias()?;
        let id = self.model.alloc_id();
        let mut found = Enum {
            id,
            schema,
            name,
            alias,
            values: Vec::new(),
        };
        self.expect_sym('{')?;
        loop {
            self.skip_newlines();
            if self.eat_sym('}') {
                break;
            }
            let name = self.name()?;
            let mut note = None;
            if self.at_sym('[') {
                for setting in self.settings()? {
                    if setting.key == "note" {
                        note = setting.text();
                    }
                }
            }
            found.values.push(EnumValue { name, note });
        }
        self.model.enums.push(found);
        Ok(Key::Enum(id))
    }

    /// `as Alias` after a name.
    pub fn alias(&mut self) -> Result<Option<String>, ParseError> {
        if self.peek().is_some_and(|t| t.is("as")) {
            self.at += 1;
            return Ok(Some(self.name()?));
        }
        Ok(None)
    }

    fn group(&mut self) -> Result<Key, ParseError> {
        self.at += 1;
        let name = self.name()?;
        let id = self.model.alloc_id();
        let mut group = Group {
            id,
            name,
            ..Group::default()
        };
        if self.at_sym('[') {
            for setting in self.settings()? {
                match setting.key.as_str() {
                    "color" => group.color = setting.text(),
                    "note" => group.note = setting.text(),
                    _ => {}
                }
            }
        }
        self.expect_sym('{')?;
        let mut names = Vec::new();
        loop {
            self.skip_newlines();
            if self.eat_sym('}') {
                break;
            }
            if self.peek().is_some_and(|t| t.is("note"))
                && self
                    .peek_at(1)
                    .is_some_and(|t| t.is_sym(':') || t.is_sym('{'))
            {
                self.at += 1;
                group.note = Some(self.note_body()?);
                continue;
            }
            names.push(self.qualified_name()?);
        }
        self.group_tables.push((id, names));
        self.model.groups.push(group);
        Ok(Key::Group(id))
    }

    fn sticky_note(&mut self) -> Result<Key, ParseError> {
        self.at += 1;
        let name = self.name()?;
        let id = self.model.alloc_id();
        let mut note = StickyNote {
            id,
            name,
            ..StickyNote::default()
        };
        if self.at_sym('[') {
            for setting in self.settings()? {
                if setting.key == "color" {
                    note.color = setting.text();
                }
            }
        }
        note.text = self.note_body()?;
        self.model.notes.push(note);
        Ok(Key::Note(id))
    }

    /// A block kept as read: up to the `}` that closes the first `{` of
    /// the statement, or to the end of the line.
    pub fn raw(&mut self) -> Key {
        let mut depth = 0usize;
        while let Some(token) = self.peek() {
            if token.tok == Tok::Newline && depth == 0 {
                break;
            }
            let (open, close) = (token.is_sym('{'), token.is_sym('}'));
            self.at += 1;
            if open {
                depth += 1;
            } else if close {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    break;
                }
            }
        }
        let id = self.model.alloc_id();
        self.model.raw.push(RawBlock {
            id,
            text: self.slice(self.item_start, self.at),
        });
        Key::Raw(id)
    }
}
