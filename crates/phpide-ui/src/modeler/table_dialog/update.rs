//! `update` of the table dialog: every edit changes the table and the DDL
//! preview at once; Execute follows D23. No egui here.

use phpide_schema::{
    Check, Column, FkAction, ForeignKey, Identity, Index, IndexPart, PrimaryKey, Script,
};

use super::state::{Phase, Tab, TableDialog};
use crate::modeler::mvu::{Component, Msg};
use crate::modeler::script_runner::ScriptFailure;

/// What the user did in the dialog.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Action {
    SetTab(Tab),
    SetName(String),
    SetComment(String),
    AddColumn,
    RemoveColumn(usize),
    Column(usize, ColumnEdit),
    /// Adds the column to the primary key, or takes it out.
    TogglePrimary(String),
    AddForeignKey,
    RemoveForeignKey(usize),
    ForeignKey(usize, ForeignKeyEdit),
    AddIndex,
    RemoveIndex(usize),
    Index(usize, IndexEdit),
    AddCheck,
    RemoveCheck(usize),
    Check(usize, CheckEdit),
    Execute,
    /// The MySQL/MariaDB warning was accepted.
    ConfirmExecute,
    OpenInConsole,
    Cancel,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ColumnEdit {
    Name(String),
    Type(String),
    NotNull(bool),
    /// Empty: no default.
    Default(String),
    Comment(String),
    AutoIncrement(bool),
}

/// Column lists are typed as `a, b`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ForeignKeyEdit {
    Name(String),
    Columns(String),
    Table(String),
    ReferencedColumns(String),
    OnDelete(FkAction),
    OnUpdate(FkAction),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum IndexEdit {
    Name(String),
    /// `a, lower(b)`: names of columns, anything else an expression.
    Parts(String),
    Unique(bool),
    /// Empty: not partial.
    Predicate(String),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum CheckEdit {
    Name(String),
    Expression(String),
}

/// What a service answers.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Event {
    Executed(Result<(), ScriptFailure>),
}

/// What the dialog asks of the services.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Effect {
    Run {
        source: String,
        schema: String,
        script: Script,
    },
    OpenConsole {
        source: String,
        schema: String,
        text: String,
    },
    /// The model's table changed (model mode, Phase 38).
    ApplyToModel {
        path: std::path::PathBuf,
        id: Option<u32>,
        table: phpide_schema::Table,
        renames: Vec<(String, String)>,
    },
    /// Read the schema again (the explorer shows the change).
    Refresh {
        source: String,
        schema: String,
    },
    Close,
}

impl Component for TableDialog {
    type Action = Action;
    type Event = Event;
    type Effect = Effect;

    fn update(&mut self, msg: Msg<Action, Event>) -> Vec<Effect> {
        match msg {
            Msg::Action(action) => self.act(action),
            Msg::Event(Event::Executed(result)) => self.executed(result),
        }
    }
}

impl TableDialog {
    fn act(&mut self, action: Action) -> Vec<Effect> {
        match action {
            Action::SetTab(tab) => self.tab = tab,
            Action::Execute => return self.execute(false),
            Action::ConfirmExecute => return self.execute(true),
            Action::OpenInConsole => {
                return vec![Effect::OpenConsole {
                    source: self.source.clone(),
                    schema: self.schema.clone(),
                    text: self.preview.text(),
                }]
            }
            Action::Cancel if self.phase == Phase::Confirming => self.phase = Phase::Editing,
            Action::Cancel => return vec![Effect::Close],
            edit => {
                if self.phase == Phase::Running {
                    return Vec::new();
                }
                self.edit(edit);
                self.phase = Phase::Editing;
                self.refresh();
            }
        }
        Vec::new()
    }

    fn edit(&mut self, edit: Action) {
        let table = &mut self.table;
        match edit {
            Action::SetName(name) => table.name = name,
            Action::SetComment(text) => table.comment = non_empty(&text),
            Action::AddColumn => self.add_column(),
            Action::RemoveColumn(at) => self.remove_column(at),
            Action::Column(at, change) => self.edit_column(at, change),
            Action::TogglePrimary(name) => self.toggle_primary(&name),
            Action::AddForeignKey => table.foreign_keys.push(ForeignKey::default()),
            Action::RemoveForeignKey(at) => remove(&mut table.foreign_keys, at),
            Action::ForeignKey(at, change) => {
                if let Some(key) = table.foreign_keys.get_mut(at) {
                    edit_foreign_key(key, change);
                }
            }
            Action::AddIndex => {
                let name = format!("{}_idx{}", table.name, table.indexes.len() + 1);
                table.indexes.push(Index {
                    name: Some(name),
                    ..Index::default()
                });
            }
            Action::RemoveIndex(at) => remove(&mut table.indexes, at),
            Action::Index(at, change) => {
                if let Some(index) = table.indexes.get_mut(at) {
                    edit_index(index, change);
                }
            }
            Action::AddCheck => table.checks.push(Check::default()),
            Action::RemoveCheck(at) => remove(&mut table.checks, at),
            Action::Check(at, change) => {
                if let Some(check) = table.checks.get_mut(at) {
                    match change {
                        CheckEdit::Name(name) => check.name = non_empty(&name),
                        CheckEdit::Expression(text) => check.expression = text,
                    }
                }
            }
            _ => {}
        }
    }

    fn add_column(&mut self) {
        let mut number = self.table.columns.len() + 1;
        while self.table.column(&format!("column{number}")).is_some() {
            number += 1;
        }
        let data_type = match self.dialect {
            phpide_schema::Dialect::Sqlite => "TEXT",
            _ => "varchar(255)",
        };
        self.table
            .columns
            .push(Column::new(format!("column{number}"), data_type));
        self.origins.push(None);
    }

    fn remove_column(&mut self, at: usize) {
        if at >= self.table.columns.len() {
            return;
        }
        let name = self.table.columns.remove(at).name;
        self.origins.remove(at);
        if self.table.in_primary_key(&name) {
            self.toggle_primary(&name);
        }
    }

    fn edit_column(&mut self, at: usize, change: ColumnEdit) {
        let Some(column) = self.table.columns.get_mut(at) else {
            return;
        };
        match change {
            ColumnEdit::Name(name) => {
                let old = std::mem::replace(&mut column.name, name.clone());
                rename_references(&mut self.table, &old, &name);
            }
            ColumnEdit::Type(text) => column.data_type = text,
            ColumnEdit::NotNull(on) => column.nullable = !on,
            ColumnEdit::Default(text) => column.default = non_empty(&text),
            ColumnEdit::Comment(text) => column.comment = non_empty(&text),
            ColumnEdit::AutoIncrement(on) => {
                column.identity = on.then_some(Identity::ByDefault);
                if on {
                    column.nullable = false;
                    column.default = None;
                }
            }
        }
    }

    fn toggle_primary(&mut self, name: &str) {
        let key = self
            .table
            .primary_key
            .get_or_insert_with(PrimaryKey::default);
        if let Some(at) = key.columns.iter().position(|column| column == name) {
            key.columns.remove(at);
        } else {
            key.columns.push(name.to_string());
            if let Some(column) = self.table.column_mut(name) {
                column.nullable = false;
            }
        }
        if self
            .table
            .primary_key
            .as_ref()
            .is_some_and(|key| key.columns.is_empty())
        {
            self.table.primary_key = None;
        }
    }

    /// Execute (D23): read-only sources refuse; MySQL and MariaDB ask first.
    fn execute(&mut self, confirmed: bool) -> Vec<Effect> {
        if let Some(target) = &self.model {
            if !self.can_execute() {
                return Vec::new();
            }
            return vec![
                Effect::ApplyToModel {
                    path: target.path.clone(),
                    id: target.id,
                    table: self.table.clone(),
                    renames: self.renames(),
                },
                Effect::Close,
            ];
        }
        if self.read_only {
            self.phase = Phase::Failed {
                statement: None,
                message: "The data source is read-only.".into(),
            };
            return Vec::new();
        }
        if !self.can_execute() {
            return Vec::new();
        }
        if !self.preview.transactional && !confirmed {
            self.phase = Phase::Confirming;
            return Vec::new();
        }
        self.phase = Phase::Running;
        vec![Effect::Run {
            source: self.source.clone(),
            schema: self.schema.clone(),
            script: self.preview.clone(),
        }]
    }

    fn executed(&mut self, result: Result<(), ScriptFailure>) -> Vec<Effect> {
        let refresh = Effect::Refresh {
            source: self.source.clone(),
            schema: self.schema.clone(),
        };
        match result {
            Ok(()) => vec![refresh, Effect::Close],
            Err(failure) => {
                self.phase = Phase::Failed {
                    statement: Some(failure.statement),
                    message: failure.message,
                };
                // Without a transaction, what ran before the error stays.
                if self.preview.transactional {
                    Vec::new()
                } else {
                    vec![refresh]
                }
            }
        }
    }
}

fn non_empty(text: &str) -> Option<String> {
    (!text.trim().is_empty()).then(|| text.to_string())
}

fn remove<T>(items: &mut Vec<T>, at: usize) {
    if at < items.len() {
        items.remove(at);
    }
}

/// `a, b` → `["a", "b"]`.
pub(crate) fn split_names(text: &str) -> Vec<String> {
    text.split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect()
}

/// A renamed column keeps its place in the keys and indexes.
fn rename_references(table: &mut phpide_schema::Table, old: &str, new: &str) {
    let rename = |names: &mut Vec<String>| {
        for name in names.iter_mut().filter(|name| *name == old) {
            *name = new.to_string();
        }
    };
    if let Some(key) = &mut table.primary_key {
        rename(&mut key.columns);
    }
    for key in &mut table.foreign_keys {
        rename(&mut key.columns);
    }
    for index in &mut table.indexes {
        for part in &mut index.parts {
            match part {
                IndexPart::Column(name) if name == old => *name = new.to_string(),
                IndexPart::Expression(text) => *text = replace_word(text, old, new),
                IndexPart::Column(_) => {}
            }
        }
        if let Some(predicate) = &mut index.predicate {
            *predicate = replace_word(predicate, old, new);
        }
    }
    for check in &mut table.checks {
        check.expression = replace_word(&check.expression, old, new);
    }
}

/// `text` with the identifier `old` (bare or quoted) written `new`;
/// string literals are left alone.
pub(crate) fn replace_word(text: &str, old: &str, new: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while at < chars.len() {
        let ch = chars[at];
        if ch == '\'' {
            let end = chars[at + 1..]
                .iter()
                .position(|c| *c == '\'')
                .map_or(chars.len(), |n| at + n + 2);
            out.extend(&chars[at..end.min(chars.len())]);
            at = end;
            continue;
        }
        if word(ch) && (at == 0 || !word(chars[at - 1])) {
            let end = chars[at..]
                .iter()
                .position(|c| !word(*c))
                .map_or(chars.len(), |n| at + n);
            let token: String = chars[at..end].iter().collect();
            out.push_str(if token == old { new } else { &token });
            at = end;
            continue;
        }
        out.push(ch);
        at += 1;
    }
    out
}

fn edit_foreign_key(key: &mut ForeignKey, change: ForeignKeyEdit) {
    match change {
        ForeignKeyEdit::Name(name) => key.name = non_empty(&name),
        ForeignKeyEdit::Columns(text) => key.columns = split_names(&text),
        ForeignKeyEdit::Table(name) => key.referenced_table = name.trim().to_string(),
        ForeignKeyEdit::ReferencedColumns(text) => key.referenced_columns = split_names(&text),
        ForeignKeyEdit::OnDelete(action) => key.on_delete = action,
        ForeignKeyEdit::OnUpdate(action) => key.on_update = action,
    }
}

fn edit_index(index: &mut Index, change: IndexEdit) {
    match change {
        IndexEdit::Name(name) => index.name = non_empty(&name),
        IndexEdit::Parts(text) => {
            index.parts = split_parts(&text);
        }
        IndexEdit::Unique(on) => index.unique = on,
        IndexEdit::Predicate(text) => index.predicate = non_empty(&text),
    }
}

/// `a, lower(b)` → a column and an expression; commas inside parentheses
/// stay in their part.
pub(crate) fn split_parts(text: &str) -> Vec<IndexPart> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut current = String::new();
    for ch in text.chars().chain(std::iter::once(',')) {
        match ch {
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' if depth == 0 => {
                let part = current.trim().to_string();
                if !part.is_empty() {
                    let simple = part.chars().all(|c| c.is_alphanumeric() || c == '_');
                    parts.push(if simple {
                        IndexPart::Column(part)
                    } else {
                        IndexPart::Expression(part)
                    });
                }
                current.clear();
                continue;
            }
            _ => {}
        }
        current.push(ch);
    }
    parts
}

/// `a, lower(b)` for the index's field.
pub(crate) fn join_parts(parts: &[IndexPart]) -> String {
    parts
        .iter()
        .map(|part| match part {
            IndexPart::Column(name) => name.clone(),
            IndexPart::Expression(text) => text.clone(),
        })
        .collect::<Vec<_>>()
        .join(", ")
}
