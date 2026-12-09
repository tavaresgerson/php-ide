//! The inside of a `CREATE TABLE (…)`: columns with their inline
//! constraints, and the table constraints (keys, unique, foreign keys,
//! checks, MySQL's inline indexes).

use super::tokens::{join, split_list, Tok};
use crate::model::{
    Check, Column, FkAction, ForeignKey, Identity, Index, IndexPart, PrimaryKey, Table,
};

/// A read position in a token list.
pub(crate) struct Cursor<'a> {
    tokens: &'a [Tok],
    pub(crate) at: usize,
}

impl<'a> Cursor<'a> {
    pub(crate) fn new(tokens: &'a [Tok]) -> Self {
        Cursor { tokens, at: 0 }
    }

    pub(crate) fn peek(&self) -> Option<&'a Tok> {
        self.tokens.get(self.at)
    }

    pub(crate) fn next(&mut self) -> Option<&'a Tok> {
        let token = self.tokens.get(self.at);
        self.at += 1;
        token
    }

    /// Consumes the keywords if they come next, all of them.
    pub(crate) fn eat(&mut self, words: &[&str]) -> bool {
        let all = words
            .iter()
            .enumerate()
            .all(|(i, word)| self.tokens.get(self.at + i).is_some_and(|t| t.is(word)));
        if all {
            self.at += words.len();
        }
        all
    }

    /// A possibly qualified name (`schema.table`): its last part.
    pub(crate) fn name(&mut self) -> Option<String> {
        let mut name = self.next()?.name()?.to_string();
        while self.peek() == Some(&Tok::Sym('.')) {
            self.at += 1;
            name = self.next()?.name()?.to_string();
        }
        Some(name)
    }

    pub(crate) fn group(&mut self) -> Option<&'a str> {
        match self.peek() {
            Some(Tok::Group(text)) => {
                self.at += 1;
                Some(text)
            }
            _ => None,
        }
    }

    pub(crate) fn rest(&self) -> &'a [Tok] {
        &self.tokens[self.at.min(self.tokens.len())..]
    }
}

/// Words that end a column's type or default.
const STOPS: [&str; 18] = [
    "NOT",
    "NULL",
    "DEFAULT",
    "PRIMARY",
    "UNIQUE",
    "REFERENCES",
    "CHECK",
    "CONSTRAINT",
    "AUTO_INCREMENT",
    "AUTOINCREMENT",
    "GENERATED",
    "COMMENT",
    "COLLATE",
    "ON",
    "AS",
    "IDENTITY",
    "KEY",
    "CHARSET",
];

fn is_stop(token: &Tok, after: Option<&Tok>) -> bool {
    STOPS.iter().any(|word| token.is(word))
        || (token.is("CHARACTER") && after.is_some_and(|t| t.is("SET")))
}

/// Fills `table` from the text inside `CREATE TABLE name (…)`.
pub(crate) fn elements(table: &mut Table, text: &str) {
    for element in split_list(text) {
        let mut cursor = Cursor::new(&element);
        let name = if cursor.eat(&["CONSTRAINT"]) {
            cursor.name()
        } else {
            None
        };
        if !constraint(table, &mut cursor, name) {
            let mut cursor = Cursor::new(&element);
            column(table, &mut cursor);
        }
    }
}

/// A table constraint; `false` when the element is a column.
pub(crate) fn constraint(table: &mut Table, cursor: &mut Cursor, name: Option<String>) -> bool {
    if cursor.eat(&["PRIMARY", "KEY"]) {
        let columns = names(cursor.group().unwrap_or_default());
        table.primary_key = Some(PrimaryKey { name, columns });
    } else if cursor.eat(&["FOREIGN", "KEY"]) {
        let name = name.or_else(|| {
            matches!(cursor.peek(), Some(Tok::Word(_) | Tok::Quoted(_)))
                .then(|| cursor.name())
                .flatten()
        });
        let columns = names(cursor.group().unwrap_or_default());
        table.foreign_keys.push(references(cursor, name, columns));
    } else if cursor.eat(&["CHECK"]) {
        let expression = cursor.group().unwrap_or_default().to_string();
        table.checks.push(Check { name, expression });
    } else if cursor.eat(&["UNIQUE"]) {
        let _ = cursor.eat(&["KEY"]) || cursor.eat(&["INDEX"]);
        let index_name = index_name(cursor).or(name);
        let parts = parts(cursor.group().unwrap_or_default());
        table.indexes.push(Index {
            name: index_name,
            parts,
            unique: true,
            constraint: true,
            predicate: None,
        });
    } else if cursor.eat(&["KEY"]) || cursor.eat(&["INDEX"]) {
        let index_name = index_name(cursor);
        let parts = parts(cursor.group().unwrap_or_default());
        table.indexes.push(Index {
            name: index_name,
            parts,
            ..Index::default()
        });
    } else {
        return cursor
            .peek()
            .is_some_and(|t| t.is("FULLTEXT") || t.is("SPATIAL") || t.is("EXCLUDE"));
    }
    true
}

/// The name of an index before its column list, if written.
fn index_name(cursor: &mut Cursor) -> Option<String> {
    match cursor.peek() {
        Some(Tok::Word(_) | Tok::Quoted(_)) => cursor.name(),
        _ => None,
    }
}

/// `REFERENCES t (c) [ON DELETE …] [ON UPDATE …]`.
pub(crate) fn references(
    cursor: &mut Cursor,
    name: Option<String>,
    columns: Vec<String>,
) -> ForeignKey {
    let mut key = ForeignKey {
        name,
        columns,
        ..ForeignKey::default()
    };
    if cursor.eat(&["REFERENCES"]) {
        key.referenced_table = cursor.name().unwrap_or_default();
        key.referenced_columns = names(cursor.group().unwrap_or_default());
    }
    while cursor.eat(&["ON"]) {
        let delete = cursor.eat(&["DELETE"]);
        if !delete {
            cursor.eat(&["UPDATE"]);
        }
        let action = fk_action(cursor);
        if delete {
            key.on_delete = action;
        } else {
            key.on_update = action;
        }
    }
    key
}

fn fk_action(cursor: &mut Cursor) -> FkAction {
    for (words, action) in [
        (&["CASCADE"][..], FkAction::Cascade),
        (&["RESTRICT"], FkAction::Restrict),
        (&["SET", "NULL"], FkAction::SetNull),
        (&["SET", "DEFAULT"], FkAction::SetDefault),
        (&["NO", "ACTION"], FkAction::NoAction),
    ] {
        if cursor.eat(words) {
            return action;
        }
    }
    FkAction::NoAction
}

/// `a, "b"` → names.
pub(crate) fn names(text: &str) -> Vec<String> {
    split_list(text)
        .iter()
        .filter_map(|part| part.first().and_then(Tok::name).map(str::to_string))
        .collect()
}

/// Index parts: a column (its length, order and collation dropped) or an
/// expression.
pub(crate) fn parts(text: &str) -> Vec<IndexPart> {
    split_list(text)
        .into_iter()
        .map(|part| {
            let column = part.first().and_then(Tok::name).filter(|_| {
                part[1..]
                    .iter()
                    .all(|t| matches!(t, Tok::Group(_)) || t.is("ASC") || t.is("DESC"))
            });
            match column {
                Some(name) => IndexPart::Column(name.to_string()),
                None => {
                    let text = join(&part);
                    let trimmed = text.trim_end_matches(" ASC").trim_end_matches(" DESC");
                    IndexPart::Expression(crate::sql::strip_outer_parens(trimmed).to_string())
                }
            }
        })
        .collect()
}

/// A column and its inline constraints.
fn column(table: &mut Table, cursor: &mut Cursor) {
    let Some(name) = cursor.next().and_then(Tok::name).map(str::to_string) else {
        return;
    };
    let mut type_tokens = Vec::new();
    while let Some(token) = cursor.peek() {
        if is_stop(token, cursor.rest().get(1)) {
            break;
        }
        type_tokens.push(token.clone());
        cursor.at += 1;
    }
    let mut column = Column::new(&name, join(&type_tokens));
    while cursor.peek().is_some() {
        if !column_clause(table, &mut column, cursor) {
            cursor.at += 1;
        }
    }
    table.columns.push(column);
}

/// One inline clause of a column; `false` when not understood.
fn column_clause(table: &mut Table, column: &mut Column, cursor: &mut Cursor) -> bool {
    let name = if cursor.eat(&["CONSTRAINT"]) {
        cursor.name()
    } else {
        None
    };
    if cursor.eat(&["NOT", "NULL"]) {
        column.nullable = false;
    } else if cursor.eat(&["NULL"]) {
        column.nullable = true;
    } else if cursor.eat(&["DEFAULT"]) {
        column.default = Some(expression(cursor));
    } else if cursor.eat(&["PRIMARY", "KEY"]) {
        let _ = cursor.eat(&["ASC"]) || cursor.eat(&["DESC"]);
        table.primary_key = Some(PrimaryKey {
            name,
            columns: vec![column.name.clone()],
        });
        column.nullable = false;
    } else if cursor.eat(&["UNIQUE"]) {
        let _ = cursor.eat(&["KEY"]);
        table.indexes.push(Index {
            name: None,
            parts: vec![IndexPart::Column(column.name.clone())],
            unique: true,
            constraint: true,
            predicate: None,
        });
    } else if cursor.peek().is_some_and(|t| t.is("REFERENCES")) {
        table
            .foreign_keys
            .push(references(cursor, name, vec![column.name.clone()]));
    } else if cursor.eat(&["CHECK"]) {
        let expression = cursor.group().unwrap_or_default().to_string();
        table.checks.push(Check { name, expression });
    } else if cursor.eat(&["AUTO_INCREMENT"]) || cursor.eat(&["AUTOINCREMENT"]) {
        column.identity = Some(Identity::ByDefault);
    } else if cursor.eat(&["COMMENT"]) {
        column.comment = cursor.next().map(|t| unquote(&t.raw()));
    } else if cursor.eat(&["GENERATED"]) || cursor.peek().is_some_and(|t| t.is("AS")) {
        generated(column, cursor);
    } else if cursor.eat(&["COLLATE"])
        || cursor.eat(&["CHARACTER", "SET"])
        || cursor.eat(&["CHARSET"])
    {
        cursor.next();
    } else if cursor.eat(&["ON", "UPDATE"]) {
        expression(cursor);
    } else {
        return false;
    }
    true
}

/// `GENERATED {ALWAYS|BY DEFAULT} AS IDENTITY [(…)]` or `[GENERATED ALWAYS] AS (…) [STORED|VIRTUAL]`.
fn generated(column: &mut Column, cursor: &mut Cursor) {
    let always = cursor.eat(&["ALWAYS"]);
    let by_default = !always && cursor.eat(&["BY", "DEFAULT"]);
    cursor.eat(&["AS"]);
    if cursor.eat(&["IDENTITY"]) {
        cursor.group();
        column.identity = Some(if by_default {
            Identity::ByDefault
        } else {
            Identity::Always
        });
        column.nullable = false;
        return;
    }
    let body = cursor.group().unwrap_or_default();
    let kind = if cursor.eat(&["STORED"]) || cursor.eat(&["PERSISTENT"]) {
        "STORED"
    } else {
        cursor.eat(&["VIRTUAL"]);
        "VIRTUAL"
    };
    column.generated = Some(format!("ALWAYS AS ({body}) {kind}"));
}

/// A default's expression: everything up to the next clause.
fn expression(cursor: &mut Cursor) -> String {
    let mut tokens = Vec::new();
    while let Some(token) = cursor.peek() {
        if !tokens.is_empty() && is_stop(token, cursor.rest().get(1)) {
            break;
        }
        tokens.push(token.clone());
        cursor.at += 1;
    }
    join(&tokens)
}

/// `'it''s'` → `it's`.
pub(crate) fn unquote(text: &str) -> String {
    text.trim_matches('\'')
        .replace("''", "'")
        .replace("\\'", "'")
}
