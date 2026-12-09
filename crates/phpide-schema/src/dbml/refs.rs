//! Relations: `Ref` blocks in their short and long forms and inline
//! `ref:` settings, read as they come and resolved into foreign keys once
//! every table is known (a `Ref` may come before its tables). Also the
//! other references resolved at the end: `~partial` injections and the
//! tables of each area.

use super::lexer::{Tok, Token};
use super::parser::Parser;
use super::settings::Setting;
use super::{Key, ParseError};
use crate::dbmodel::{InlineAt, ManyToMany, ModelTable, RawBlock, RefStyle};
use crate::model::{FkAction, ForeignKey};

/// One side of a relation: `schema.table.column` or `table.(a, b)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Endpoint {
    pub schema: Option<String>,
    pub table: String,
    pub columns: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Op {
    /// `>`: the left side references the right.
    ManyToOne,
    /// `<`: the right side references the left.
    OneToMany,
    /// `-`: the right side (the inline column) references the left.
    OneToOne,
    /// `<>`.
    ManyToMany,
}

#[derive(Debug, Clone)]
pub(crate) struct PendingRef {
    /// The `Ref` block's id; `None` for an inline ref.
    pub id: Option<u32>,
    pub name: Option<String>,
    pub left: Endpoint,
    pub op: Op,
    pub right: Endpoint,
    pub settings: Vec<Setting>,
    /// The inline setting's value as written.
    pub inline: Option<String>,
}

/// The operator and the far side of an inline `ref: > users.id`.
pub(crate) fn inline_target(tokens: &[Token]) -> Option<(Op, Endpoint)> {
    let (op, used) = operator(tokens)?;
    let endpoint = endpoint(&tokens[used..])?;
    Some((op, endpoint))
}

fn operator(tokens: &[Token]) -> Option<(Op, usize)> {
    let mut at = 0;
    while tokens.get(at).is_some_and(|t| t.is_sym('?')) {
        at += 1;
    }
    let first = tokens.get(at)?;
    let second = tokens.get(at + 1);
    let (op, len) = if first.is_sym('<') && second.is_some_and(|t| t.is_sym('>')) {
        (Op::ManyToMany, 2)
    } else if first.is_sym('<') {
        (Op::OneToMany, 1)
    } else if first.is_sym('>') {
        (Op::ManyToOne, 1)
    } else if first.is_sym('-') {
        (Op::OneToOne, 1)
    } else {
        return None;
    };
    at += len;
    while tokens.get(at).is_some_and(|t| t.is_sym('?')) {
        at += 1;
    }
    Some((op, at))
}

/// Parses an endpoint from tokens: names separated by `.`, the last
/// possibly a `(a, b)` list.
fn endpoint(tokens: &[Token]) -> Option<Endpoint> {
    let mut names = Vec::new();
    let mut columns = None;
    let mut at = 0;
    loop {
        let token = tokens.get(at)?;
        if token.is_sym('(') {
            let mut list = Vec::new();
            at += 1;
            while let Some(t) = tokens.get(at) {
                at += 1;
                match &t.tok {
                    Tok::Sym(')') => break,
                    Tok::Sym(',') => {}
                    _ => list.push(t.name()?.to_string()),
                }
            }
            columns = Some(list);
            break;
        }
        names.push(token.name()?.to_string());
        at += 1;
        if !tokens.get(at).is_some_and(|t| t.is_sym('.')) {
            break;
        }
        at += 1;
    }
    let columns = match columns {
        Some(list) => list,
        None => vec![names.pop()?],
    };
    let table = names.pop()?;
    Some(Endpoint {
        schema: names.pop(),
        table,
        columns,
    })
}

impl Parser<'_> {
    /// `Ref [name]: a > b [settings]` or `Ref [name] { a > b [settings] }`.
    pub(crate) fn reference(&mut self) -> Result<Key, ParseError> {
        self.at += 1;
        let name = if self.at_sym(':') || self.at_sym('{') {
            None
        } else {
            Some(self.name()?)
        };
        let long = self.eat_sym('{');
        if !long {
            self.expect_sym(':')?;
        }
        self.skip_newlines();
        let start = self.at;
        while self
            .peek()
            .is_some_and(|t| t.tok != Tok::Newline && !t.is_sym('[') && !t.is_sym('}'))
        {
            self.at += 1;
        }
        let tokens: Vec<Token> = self.toks[start..self.at].to_vec();
        let parsed = split_relation(&tokens);
        let settings = if self.at_sym('[') {
            self.settings()?
        } else {
            Vec::new()
        };
        if long {
            self.skip_newlines();
            self.expect_sym('}')?;
        }
        let Some((left, op, right)) = parsed else {
            return Err(self.error("expected `table.column > table.column`"));
        };
        let id = self.model.alloc_id();
        self.pending_refs.push(PendingRef {
            id: Some(id),
            name,
            left,
            op,
            right,
            settings,
            inline: None,
        });
        Ok(match op {
            Op::ManyToMany => Key::ManyToMany(id),
            _ => Key::Ref(id),
        })
    }

    /// Partials, refs and areas, once every table is known.
    pub(crate) fn resolve(&mut self) {
        self.inject_partials();
        for pending in std::mem::take(&mut self.pending_refs) {
            if let Err(message) = self.place(&pending) {
                self.unplaced(&pending, message);
            }
        }
        for (id, names) in std::mem::take(&mut self.group_tables) {
            let resolved: Vec<String> = names
                .iter()
                .filter_map(|(schema, name)| {
                    self.model
                        .resolve(schema.as_deref(), name)
                        .map(ModelTable::qualified)
                })
                .collect();
            if let Some(group) = self.model.groups.iter_mut().find(|g| g.id == id) {
                group.tables = resolved;
            }
        }
    }

    fn inject_partials(&mut self) {
        let partials = std::mem::take(&mut self.partials);
        for table in &mut self.model.tables {
            let mut insert_at = 0;
            for name in table.partials.clone() {
                let Some((_, partial)) = partials.iter().find(|(n, _)| *n == name) else {
                    self.warnings
                        .push(format!("TablePartial {name} is not defined"));
                    continue;
                };
                for column in &partial.table.columns {
                    if table.table.column(&column.name).is_none() {
                        table.table.columns.insert(insert_at, column.clone());
                        table.inherited.insert(column.name.clone());
                        insert_at += 1;
                    }
                }
                if table.table.primary_key.is_none() {
                    table.table.primary_key = partial.table.primary_key.clone();
                }
                if table.partial_color.is_none() {
                    table.partial_color = partial.color.clone();
                }
            }
        }
    }

    /// The child table, its columns and the parent of a resolved ref.
    fn sides(&self, pending: &PendingRef) -> Result<(String, String), String> {
        let find = |end: &Endpoint| {
            self.model
                .resolve(end.schema.as_deref(), &end.table)
                .map(ModelTable::qualified)
                .ok_or_else(|| format!("table {} is not defined", end.table))
        };
        Ok((find(&pending.left)?, find(&pending.right)?))
    }

    fn place(&mut self, pending: &PendingRef) -> Result<(), String> {
        let (left, right) = self.sides(pending)?;
        if pending.op == Op::ManyToMany {
            let mut relation = ManyToMany {
                id: pending.id.unwrap_or_else(|| self.model.alloc_id()),
                name: pending.name.clone(),
                left,
                left_columns: pending.left.columns.clone(),
                right,
                right_columns: pending.right.columns.clone(),
                ..ManyToMany::default()
            };
            for setting in &pending.settings {
                match setting.key.as_str() {
                    "color" => relation.color = setting.text(),
                    "note" => relation.note = setting.text(),
                    _ => {}
                }
            }
            if pending.inline.is_some() {
                return Err("an inline many-to-many ref is kept as written".into());
            }
            self.model.many_to_many.push(relation);
            return Ok(());
        }
        let host = left.clone();
        let (child, child_end, parent, parent_end) = match pending.op {
            Op::ManyToOne => (left, &pending.left, right, &pending.right),
            _ if pending.inline.is_some() && pending.op == Op::OneToOne => {
                (left, &pending.left, right, &pending.right)
            }
            _ => (right, &pending.right, left, &pending.left),
        };
        let mut key = ForeignKey {
            name: pending.name.clone(),
            columns: child_end.columns.clone(),
            referenced_columns: parent_end.columns.clone(),
            ..ForeignKey::default()
        };
        let mut style = RefStyle {
            id: pending.id.unwrap_or_else(|| self.model.alloc_id()),
            table: child.clone(),
            columns: key.columns.clone(),
            one_to_one: pending.op == Op::OneToOne,
            ..RefStyle::default()
        };
        apply_settings(&mut key, &mut style, &pending.settings);
        if pending.inline.is_some() {
            style.inline = Some(InlineAt {
                table: host,
                column: pending.left.columns[0].clone(),
            });
        }
        self.model.add_foreign_key(&child, &parent, key);
        self.model.refs.push(style);
        Ok(())
    }

    /// A ref that names an unknown table: kept as written, with a warning.
    fn unplaced(&mut self, pending: &PendingRef, message: String) {
        self.warnings.push(message);
        match (&pending.inline, pending.id) {
            (Some(raw), _) => {
                if let Some(table) = self
                    .model
                    .resolve(pending.left.schema.as_deref(), &pending.left.table)
                {
                    let name = table.qualified();
                    if let Some(table) = self.model.table_mut(&name) {
                        table
                            .column_settings
                            .entry(pending.left.columns[0].clone())
                            .or_default()
                            .push(("ref".into(), raw.clone()));
                    }
                }
            }
            (None, Some(id)) => {
                if let Some(item) = self
                    .items
                    .iter_mut()
                    .find(|i| matches!(i.key, Key::Ref(x) | Key::ManyToMany(x) if x == id))
                {
                    item.key = Key::Raw(id);
                    let text = item.body.clone();
                    self.model.raw.push(RawBlock { id, text });
                }
            }
            (None, None) => {}
        }
    }
}

fn apply_settings(key: &mut ForeignKey, style: &mut RefStyle, settings: &[Setting]) {
    for setting in settings {
        let text = setting.text();
        match setting.key.as_str() {
            "delete" => key.on_delete = FkAction::parse(text.as_deref()),
            "update" => key.on_update = FkAction::parse(text.as_deref()),
            "color" => style.color = text,
            "note" => style.note = text,
            _ => style
                .settings
                .push((setting.key.clone(), setting.raw.clone())),
        }
    }
}

/// `a.b > c.d` → the two endpoints and the operator.
fn split_relation(tokens: &[Token]) -> Option<(Endpoint, Op, Endpoint)> {
    let at = tokens
        .iter()
        .position(|t| t.is_sym('<') || t.is_sym('>') || t.is_sym('-') || t.is_sym('?'))?;
    let left = endpoint(&tokens[..at])?;
    let (op, used) = operator(&tokens[at..])?;
    let right = endpoint(&tokens[at + used..])?;
    Some((left, op, right))
}
