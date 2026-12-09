//! `update` of a schema comparison: comparing, picking what goes into the
//! script (renames included), editing the script and running it on the
//! target (D23). No egui here.

use phpide_db::DriverKind;
use phpide_schema::compare::{compare, migration, Picked, Status, TableComparison};
use phpide_schema::{generator, Dialect, Script, Table};

use super::state::{CompareTab, DdlRow, Phase, SideSpec};
use crate::modeler::mvu::{Component, Msg};
use crate::modeler::script_runner::ScriptFailure;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Action {
    /// The source side: a schema or a DDL file.
    SetSource(SideSpec, String),
    /// The target side: a data source and schema, with its dialect.
    SetTarget(SideSpec, String, Dialect),
    Compare,
    Select(String),
    ToggleExpanded(String),
    /// Includes or leaves out a whole table.
    ToggleTable(String),
    /// Includes or leaves out change `n` of a table.
    ToggleChange(String, usize),
    /// Accepts or refuses rename `n` of a table (refused: drop and add).
    ToggleRename(String, usize),
    ShowSame(bool),
    EditScript(String),
    ResetScript,
    Execute,
    ConfirmExecute,
    CancelConfirm,
    OpenInConsole,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Event {
    SourceTables(Result<Vec<Table>, String>, Option<u64>),
    TargetTables(Result<Vec<Table>, String>, Option<u64>),
    Executed(Result<(), ScriptFailure>),
}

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
    /// Read the target again (after the script ran).
    RefreshTarget,
    /// Read both sides again (Compare).
    ReloadSides,
}

impl Component for CompareTab {
    type Action = Action;
    type Event = Event;
    type Effect = Effect;

    fn update(&mut self, msg: Msg<Action, Event>) -> Vec<Effect> {
        match msg {
            Msg::Action(action) => self.act(action),
            Msg::Event(event) => self.on_event(event),
        }
    }
}

impl CompareTab {
    fn act(&mut self, action: Action) -> Vec<Effect> {
        match action {
            Action::SetSource(spec, label) => {
                self.source = super::state::Side::new(spec, label);
                self.clear();
            }
            Action::SetTarget(spec, label, dialect) => {
                self.target = super::state::Side::new(spec, label);
                self.target_dialect = dialect;
                self.clear();
            }
            Action::Compare => {
                self.compare();
                return vec![Effect::ReloadSides];
            }
            Action::Select(name) => self.select(name),
            Action::ToggleExpanded(name) => {
                if !self.expanded.remove(&name) {
                    self.expanded.insert(name);
                }
            }
            Action::ToggleTable(name) => self.pick(&name, |pick, _| {
                let on = !pick.include.iter().any(|on| *on);
                pick.include.iter_mut().for_each(|value| *value = on);
            }),
            Action::ToggleChange(name, at) => self.pick(&name, |pick, _| {
                if let Some(value) = pick.include.get_mut(at) {
                    *value = !*value;
                }
            }),
            Action::ToggleRename(name, at) => {
                self.pick(&name, |pick, table| toggle_rename(pick, table, at))
            }
            Action::ShowSame(on) => self.show_same = on,
            Action::EditScript(text) => {
                self.edited = text != self.script.text();
                self.text = text;
            }
            Action::ResetScript => self.regenerate(true),
            Action::Execute => return self.execute(false),
            Action::ConfirmExecute => return self.execute(true),
            Action::CancelConfirm => self.phase = Phase::Idle,
            Action::OpenInConsole => {
                let (source, schema) = self.target_place();
                return vec![Effect::OpenConsole {
                    source,
                    schema,
                    text: self.text.clone(),
                }];
            }
        }
        Vec::new()
    }

    fn on_event(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::SourceTables(result, revision) => {
                read_side(&mut self.source, result, revision);
                self.compare_when_ready();
            }
            Event::TargetTables(result, revision) => {
                read_side(&mut self.target, result, revision);
                self.compare_when_ready();
            }
            Event::Executed(Ok(())) => {
                self.phase = Phase::Done;
                return vec![Effect::RefreshTarget];
            }
            Event::Executed(Err(failure)) => {
                self.phase = Phase::Failed {
                    statement: Some(failure.statement),
                    message: failure.message,
                };
                if !self.script.transactional {
                    return vec![Effect::RefreshTarget];
                }
            }
        }
        Vec::new()
    }

    /// Forgets the comparison (a side changed).
    fn clear(&mut self) {
        self.tables.clear();
        self.picks.clear();
        self.ddl.clear();
        self.selected = None;
        self.regenerate(true);
    }

    fn compare_when_ready(&mut self) {
        if self.ready() {
            self.compare();
        }
    }

    /// Compares the sides; picks keep what the user chose for tables that
    /// did not change.
    fn compare(&mut self) {
        let (Some(source), Some(target)) = (&self.source.tables, &self.target.tables) else {
            return;
        };
        let previous = std::mem::take(&mut self.picks);
        self.tables = compare(source, target);
        self.picks = self
            .tables
            .iter()
            .map(|table| {
                let fresh = default_pick(table);
                previous
                    .iter()
                    .find(|p| {
                        p.name == table.name
                            && p.include.len() == fresh.include.len()
                            && p.renames == fresh.renames
                    })
                    .cloned()
                    .unwrap_or(fresh)
            })
            .collect();
        let first = self
            .tables
            .iter()
            .find(|t| t.status != Status::Same)
            .map(|t| t.name.clone());
        match self
            .selected
            .clone()
            .filter(|name| self.table(name).is_some())
            .or(first)
        {
            Some(name) => self.select(name),
            None => self.ddl.clear(),
        }
        self.regenerate(false);
    }

    fn select(&mut self, name: String) {
        self.ddl = match self.tables.iter().find(|t| t.name == name) {
            Some(table) => ddl_rows(table, self.target_dialect),
            None => Vec::new(),
        };
        self.selected = Some(name);
    }

    /// Changes the pick of one table and writes the script again.
    fn pick(&mut self, name: &str, change: impl FnOnce(&mut Picked, &TableComparison)) {
        let Some(at) = self.tables.iter().position(|t| t.name == name) else {
            return;
        };
        change(&mut self.picks[at], &self.tables[at]);
        self.regenerate(false);
    }

    /// The script of the picks; an edited script is kept unless `force`.
    fn regenerate(&mut self, force: bool) {
        let (_, schema) = self.target_place();
        let schema = (!schema.is_empty()).then_some(schema.as_str());
        self.script = migration(self.target_dialect, schema, &self.tables, &self.picks);
        if force || !self.edited {
            self.text = self.script.text();
            self.edited = false;
        }
    }

    fn execute(&mut self, confirmed: bool) -> Vec<Effect> {
        if !self.can_execute() {
            return Vec::new();
        }
        let script = if self.edited {
            script_from_text(&self.text, self.target_dialect)
        } else {
            self.script.clone()
        };
        if !script.transactional && !confirmed {
            self.phase = Phase::Confirming;
            return Vec::new();
        }
        self.phase = Phase::Running;
        let (source, schema) = self.target_place();
        vec![Effect::Run {
            source,
            schema,
            script,
        }]
    }
}

fn read_side(
    side: &mut super::state::Side,
    result: Result<Vec<Table>, String>,
    revision: Option<u64>,
) {
    side.revision = revision;
    match result {
        Ok(tables) => {
            side.tables = Some(tables);
            side.error = None;
        }
        Err(error) => side.error = Some(error),
    }
}

/// Everything picked but dropping a table: that is the user's call.
fn default_pick(table: &TableComparison) -> Picked {
    let renames = table.suggested_renames.clone();
    let include = match table.status {
        Status::OnlySource => vec![true],
        Status::OnlyTarget => vec![false],
        Status::Different => vec![true; table.changes(&renames).len()],
        Status::Same => Vec::new(),
    };
    Picked {
        name: table.name.clone(),
        renames,
        include,
    }
}

/// A refused rename becomes a drop and an add; the changes are picked anew.
fn toggle_rename(pick: &mut Picked, table: &TableComparison, at: usize) {
    let Some(pair) = table.suggested_renames.get(at) else {
        return;
    };
    if let Some(position) = pick.renames.iter().position(|p| p == pair) {
        pick.renames.remove(position);
    } else {
        pick.renames.push(pair.clone());
    }
    pick.include = vec![true; table.changes(&pick.renames).len()];
}

/// Both sides' `CREATE TABLE`, line by line.
pub(crate) fn ddl_rows(table: &TableComparison, dialect: Dialect) -> Vec<DdlRow> {
    let text = |side: &Option<Table>| {
        side.as_ref()
            .map(|t| generator(dialect).create_table(None, t).text())
            .unwrap_or_default()
    };
    let (source, target) = (text(&table.source), text(&table.target));
    let diff = similar::TextDiff::from_lines(&target, &source);
    let mut rows = Vec::new();
    for change in diff.iter_all_changes() {
        let line = change.value().trim_end_matches('\n').to_string();
        rows.push(match change.tag() {
            similar::ChangeTag::Equal => DdlRow {
                source: Some(line.clone()),
                target: Some(line),
                changed: false,
            },
            similar::ChangeTag::Insert => DdlRow {
                source: Some(line),
                target: None,
                changed: true,
            },
            similar::ChangeTag::Delete => DdlRow {
                source: None,
                target: Some(line),
                changed: true,
            },
        });
    }
    rows
}

/// An edited script as statements: SQLite's PRAGMAs at the start and the
/// end run outside the transaction.
pub(crate) fn script_from_text(text: &str, dialect: Dialect) -> Script {
    let kind = match dialect {
        Dialect::Sqlite => DriverKind::Sqlite,
        Dialect::PostgreSql => DriverKind::PostgreSql,
        Dialect::MySql | Dialect::MariaDb => DriverKind::MySql,
    };
    let mut body: Vec<String> = phpide_db::split_statements(text, kind)
        .into_iter()
        .map(|sql| sql.trim().to_string())
        .filter(|sql| !code_of(sql).is_empty())
        .collect();
    let pragma = |sql: &String| code_of(sql).to_ascii_uppercase().starts_with("PRAGMA");
    let before_count = body.iter().take_while(|sql| pragma(sql)).count();
    let before: Vec<String> = body.drain(..before_count).collect();
    let after_count = body.iter().rev().take_while(|sql| pragma(sql)).count();
    let after = body.split_off(body.len() - after_count);
    Script {
        foreign_keys_off: before.iter().any(|sql| {
            code_of(sql)
                .to_ascii_lowercase()
                .replace(' ', "")
                .contains("foreign_keys=off")
        }),
        before,
        body,
        after,
        transactional: dialect.transactional_ddl(),
        notes: Vec::new(),
    }
}

/// A statement without its leading comment lines.
fn code_of(sql: &str) -> &str {
    let mut rest = sql.trim_start();
    while rest.starts_with("--") {
        rest = rest
            .split_once('\n')
            .map_or("", |(_, tail)| tail)
            .trim_start();
    }
    rest
}
