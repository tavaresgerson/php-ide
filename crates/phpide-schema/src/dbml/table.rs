//! `Table` and `TablePartial` blocks: columns with their settings,
//! `indexes`, `checks`, the table's note, `records` and `~partial`
//! injections.

use super::lexer::Tok;
use super::parser::Parser;
use super::refs::{Endpoint, PendingRef};
use super::settings::{value, Setting, Value};
use super::{Key, ParseError};
use crate::dbmodel::ModelTable;
use crate::model::{Check, Column, Identity, Index, IndexPart, PrimaryKey, Table};

impl Parser<'_> {
    pub(crate) fn table(&mut self) -> Result<Key, ParseError> {
        self.at += 1;
        let (schema, name) = self.qualified_name()?;
        let id = self.model.alloc_id();
        let mut table = ModelTable {
            id,
            schema,
            table: Table::named(name),
            ..ModelTable::default()
        };
        self.table_rest(&mut table)?;
        self.model.tables.push(table);
        Ok(Key::Table(id))
    }

    /// A `TablePartial`: kept as read, its body injected where `~name` is.
    pub(crate) fn partial(&mut self) -> Result<Key, ParseError> {
        let start = self.at;
        self.at += 1;
        let name = self.name()?;
        let mut table = ModelTable::default();
        self.table_rest(&mut table)?;
        self.partials.push((name, table));
        let end = self.at;
        self.at = start;
        let key = self.raw();
        self.at = end;
        Ok(key)
    }

    fn table_rest(&mut self, table: &mut ModelTable) -> Result<(), ParseError> {
        table.alias = self.alias()?;
        if self.at_sym('[') {
            for setting in self.settings()? {
                match setting.key.as_str() {
                    "headercolor" => table.color = setting.text(),
                    "note" => table.table.comment = setting.text(),
                    _ => table.settings.push((setting.key, setting.raw)),
                }
            }
        }
        self.expect_sym('{')?;
        loop {
            self.skip_newlines();
            if self.eat_sym('}') {
                return Ok(());
            }
            self.body_line(table)?;
        }
    }

    fn body_line(&mut self, table: &mut ModelTable) -> Result<(), ParseError> {
        let next_is_block = self.peek_at(1).is_some_and(|t| t.is_sym('{'));
        let next_is_note = self
            .peek_at(1)
            .is_some_and(|t| t.is_sym(':') || t.is_sym('{'));
        let first = self.peek().cloned();
        let Some(first) = first else {
            return Err(self.error("expected `}`"));
        };
        if first.is("indexes") && next_is_block {
            self.at += 1;
            return self.indexes(table);
        }
        if first.is("checks") && next_is_block {
            self.at += 1;
            return self.checks(table);
        }
        if first.is("note") && next_is_note {
            self.at += 1;
            table.table.comment = Some(self.note_body()?);
            return self.end_line();
        }
        if first.is("records") {
            let start = self.at;
            while self.peek().is_some_and(|t| !t.is_sym('{')) {
                self.at += 1;
            }
            self.skip_block()?;
            table.records = Some(self.slice(start, self.at));
            return self.end_line();
        }
        if self.eat_sym('~') {
            table.partials.push(self.name()?);
            return self.end_line();
        }
        self.column(table)
    }

    /// Skips a `{ … }` block, nested blocks included.
    fn skip_block(&mut self) -> Result<(), ParseError> {
        self.expect_sym('{')?;
        let mut depth = 1;
        while depth > 0 {
            let Some(token) = self.next() else {
                return Err(self.error("expected `}`"));
            };
            if token.is_sym('{') {
                depth += 1;
            } else if token.is_sym('}') {
                depth -= 1;
            }
        }
        Ok(())
    }

    fn column(&mut self, table: &mut ModelTable) -> Result<(), ParseError> {
        let name = self.name()?;
        let data_type = self.column_type()?;
        let mut column = Column::new(&name, data_type);
        if self.at_sym('[') {
            for setting in self.settings()? {
                self.column_setting(table, &mut column, setting)?;
            }
        }
        table.table.columns.retain(|c| c.name != name);
        table.table.columns.push(column);
        self.end_line()
    }

    fn column_setting(
        &mut self,
        table: &mut ModelTable,
        column: &mut Column,
        setting: Setting,
    ) -> Result<(), ParseError> {
        let name = column.name.clone();
        match setting.key.as_str() {
            "pk" | "primary key" => {
                column.nullable = false;
                table.table.primary_key = Some(PrimaryKey {
                    name: None,
                    columns: vec![name],
                });
            }
            "null" => column.nullable = true,
            "not null" => column.nullable = false,
            "unique" => table.table.indexes.push(Index {
                name: None,
                parts: vec![IndexPart::Column(name)],
                unique: true,
                constraint: true,
                predicate: None,
            }),
            "increment" => {
                column.identity.get_or_insert(Identity::ByDefault);
            }
            "identity" if setting.text().as_deref() == Some("always") => {
                column.identity = Some(Identity::Always);
            }
            "generated" => column.generated = setting.text(),
            "default" => column.default = default_sql(&setting.value),
            "note" => column.comment = setting.text(),
            "check" => {
                if let Value::Expr(expression) = value(&setting.value) {
                    table.table.checks.push(Check {
                        name: None,
                        expression,
                    });
                }
            }
            "ref" => self.inline_ref(table, &name, &setting)?,
            _ => table
                .column_settings
                .entry(name)
                .or_default()
                .push((setting.key, setting.raw)),
        }
        Ok(())
    }

    fn inline_ref(
        &mut self,
        table: &ModelTable,
        column: &str,
        setting: &Setting,
    ) -> Result<(), ParseError> {
        let host = Endpoint {
            schema: table.schema.clone(),
            table: table.table.name.clone(),
            columns: vec![column.to_string()],
        };
        let (op, target) = super::refs::inline_target(&setting.value)
            .ok_or_else(|| self.error("expected `ref: > table.column`"))?;
        self.pending_refs.push(PendingRef {
            id: None,
            name: None,
            left: host,
            op,
            right: target,
            settings: Vec::new(),
            inline: Some(setting.raw.clone()),
        });
        Ok(())
    }

    fn indexes(&mut self, table: &mut ModelTable) -> Result<(), ParseError> {
        self.expect_sym('{')?;
        loop {
            self.skip_newlines();
            if self.eat_sym('}') {
                return Ok(());
            }
            let parts = self.index_parts()?;
            let settings = if self.at_sym('[') {
                self.settings()?
            } else {
                Vec::new()
            };
            index_from(table, parts, settings);
            self.end_line()?;
        }
    }

    /// `col`, `` `expr` ``, or `(a, `b`, c [desc])`.
    fn index_parts(&mut self) -> Result<Vec<IndexPart>, ParseError> {
        if !self.eat_sym('(') {
            return Ok(vec![self.index_part()?]);
        }
        let mut parts = Vec::new();
        loop {
            parts.push(self.index_part()?);
            if self.eat_sym(',') {
                continue;
            }
            self.expect_sym(')')?;
            return Ok(parts);
        }
    }

    fn index_part(&mut self) -> Result<IndexPart, ParseError> {
        let part = match self.peek().map(|t| t.tok.clone()) {
            Some(Tok::Expr(text)) => {
                self.at += 1;
                IndexPart::Expression(text)
            }
            _ => IndexPart::Column(self.name()?),
        };
        if !self.at_sym('[')
            || self
                .peek_at(1)
                .is_none_or(|t| !(t.is("asc") || t.is("desc")))
        {
            return Ok(part);
        }
        let direction = self
            .settings()?
            .into_iter()
            .find(|s| s.key == "desc" || s.key == "asc")
            .map(|s| s.key.to_ascii_uppercase());
        Ok(match (part, direction) {
            (IndexPart::Column(name), Some(dir)) => IndexPart::Expression(format!("{name} {dir}")),
            (IndexPart::Expression(text), Some(dir)) => {
                IndexPart::Expression(format!("{text} {dir}"))
            }
            (part, None) => part,
        })
    }

    fn checks(&mut self, table: &mut ModelTable) -> Result<(), ParseError> {
        self.expect_sym('{')?;
        loop {
            self.skip_newlines();
            if self.eat_sym('}') {
                return Ok(());
            }
            let Some(Tok::Expr(expression)) = self.next().map(|t| t.tok) else {
                self.at -= 1;
                return Err(self.error("expected a check expression in backquotes"));
            };
            let mut name = None;
            if self.at_sym('[') {
                for setting in self.settings()? {
                    if setting.key == "name" {
                        name = setting.text();
                    }
                }
            }
            table.table.checks.push(Check { name, expression });
            self.end_line()?;
        }
    }
}

/// An index line's settings applied: a primary key, or an index.
fn index_from(table: &mut ModelTable, parts: Vec<IndexPart>, settings: Vec<Setting>) {
    let mut index = Index {
        parts,
        ..Index::default()
    };
    let mut primary = false;
    let mut extra = Vec::new();
    for setting in settings {
        match setting.key.as_str() {
            "pk" | "primary key" => primary = true,
            "unique" => index.unique = true,
            "name" => index.name = setting.text(),
            "where" => index.predicate = setting.text(),
            _ => extra.push((setting.key, setting.raw)),
        }
    }
    if primary {
        let columns: Vec<String> = index
            .parts
            .iter()
            .filter_map(|p| p.column().map(str::to_string))
            .collect();
        for name in &columns {
            if let Some(column) = table.table.column_mut(name) {
                column.nullable = false;
            }
        }
        table.table.primary_key = Some(PrimaryKey {
            name: index.name,
            columns,
        });
        return;
    }
    if !extra.is_empty() {
        table.index_settings.insert(index_key(&index), extra);
    }
    table.table.indexes.push(index);
}

/// How an index is found in `index_settings`: its name, or its parts.
pub(crate) fn index_key(index: &Index) -> String {
    index.name.clone().unwrap_or_else(|| {
        index
            .parts
            .iter()
            .map(|p| match p {
                IndexPart::Column(name) => name.clone(),
                IndexPart::Expression(text) => text.clone(),
            })
            .collect::<Vec<_>>()
            .join(",")
    })
}

/// A DBML default as an SQL expression: a string becomes a literal,
/// `null` no default.
fn default_sql(tokens: &[super::lexer::Token]) -> Option<String> {
    match value(tokens) {
        Value::Str(text) => Some(format!("'{}'", text.replace('\'', "''"))),
        Value::Expr(text) | Value::Number(text) => Some(text),
        Value::Word(word) if word.eq_ignore_ascii_case("null") => None,
        Value::Word(word) if word.eq_ignore_ascii_case("true") => Some("TRUE".into()),
        Value::Word(word) if word.eq_ignore_ascii_case("false") => Some("FALSE".into()),
        Value::Word(word) => Some(word),
        Value::Color(text) => Some(text),
        Value::None | Value::Other => None,
    }
}
