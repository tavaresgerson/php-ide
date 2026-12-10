//! The Database tool window: toolbar, notices, filter and the explorer tree
//! — data sources › schemas › tables, views, materialized views, routines,
//! sequences › columns, keys, foreign keys, indexes, checks, triggers — with
//! context menus, keyboard navigation and type-to-filter.

use std::collections::HashSet;

use eframe::egui::{self, Color32};
use phpide_db::datasource::SourceColor;
use phpide_db::grid::quote_ident;
use phpide_db::introspect::{ObjectRef, RoutineKind, Schema, Table, TableKind};
use phpide_db::DriverKind;
use phpide_icons::IconId;

use super::dialog::SourceDialog;
use super::{DatabaseState, DropRequest, Link};
use crate::design::components::{
    menu_check_item, menu_item, menu_separator, menu_submenu, Button, ButtonKind, EmptyState,
    IconButton, Spinner, TextInput, TreeRow,
};
use crate::design::tokens::{space, typography};
use crate::PhpIdeApp;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Group {
    Tables,
    Views,
    MaterializedViews,
    Routines,
    Sequences,
}

impl Group {
    const ALL: [Group; 5] = [
        Group::Tables,
        Group::Views,
        Group::MaterializedViews,
        Group::Routines,
        Group::Sequences,
    ];

    fn label(self) -> &'static str {
        match self {
            Group::Tables => "tables",
            Group::Views => "views",
            Group::MaterializedViews => "materialized views",
            Group::Routines => "routines",
            Group::Sequences => "sequences",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ObjectKind {
    Table,
    View,
    MaterializedView,
    Function,
    Procedure,
    /// An Oracle package.
    Package,
    Sequence,
}

impl ObjectKind {
    fn label(self) -> &'static str {
        match self {
            ObjectKind::Table => "table",
            ObjectKind::View => "view",
            ObjectKind::MaterializedView => "materialized view",
            ObjectKind::Function => "function",
            ObjectKind::Procedure => "procedure",
            ObjectKind::Package => "package",
            ObjectKind::Sequence => "sequence",
        }
    }

    fn has_data(self) -> bool {
        matches!(
            self,
            ObjectKind::Table | ObjectKind::View | ObjectKind::MaterializedView
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Folder {
    Columns,
    Keys,
    ForeignKeys,
    Indexes,
    Checks,
    Triggers,
}

impl Folder {
    fn label(self) -> &'static str {
        match self {
            Folder::Columns => "columns",
            Folder::Keys => "keys",
            Folder::ForeignKeys => "foreign keys",
            Folder::Indexes => "indexes",
            Folder::Checks => "checks",
            Folder::Triggers => "triggers",
        }
    }
}

/// A node of the explorer, by path (data source id first).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum Node {
    Source(String),
    Schema(String, String),
    Group(String, String, Group),
    /// Routines are keyed `name(arguments)`, the others by name.
    Object(String, String, ObjectKind, String),
    Folder(String, String, String, Folder),
    Item(String, String, String, Folder, String),
    /// "Loading…", errors and hints.
    Message(String, usize),
    /// Redis (by number) and MongoDB databases.
    NosqlDb(String, String),
    /// Redis: the keys under a prefix (`user:`), and a key.
    KeyFolder(String, String, Vec<u8>),
    Key(String, String, Vec<u8>),
    /// Redis: the next keys SCAN reads.
    MoreKeys(String, String),
    /// MongoDB: a collection (or a view) and an index.
    Collection(String, String, String),
    MongoIndex(String, String, String, String),
}

impl Node {
    pub fn source(&self) -> &str {
        match self {
            Node::Source(id)
            | Node::Schema(id, _)
            | Node::Group(id, _, _)
            | Node::Object(id, _, _, _)
            | Node::Folder(id, _, _, _)
            | Node::Item(id, _, _, _, _)
            | Node::Message(id, _)
            | Node::NosqlDb(id, _)
            | Node::KeyFolder(id, _, _)
            | Node::Key(id, _, _)
            | Node::MoreKeys(id, _)
            | Node::Collection(id, _, _)
            | Node::MongoIndex(id, _, _, _) => id,
        }
    }

    /// A Redis or MongoDB node (under its data source).
    pub fn is_nosql(&self) -> bool {
        matches!(
            self,
            Node::NosqlDb(..)
                | Node::KeyFolder(..)
                | Node::Key(..)
                | Node::MoreKeys(..)
                | Node::Collection(..)
                | Node::MongoIndex(..)
        )
    }

    fn schema(&self) -> Option<&str> {
        match self {
            Node::Schema(_, schema)
            | Node::Group(_, schema, _)
            | Node::Object(_, schema, _, _)
            | Node::Folder(_, schema, _, _)
            | Node::Item(_, schema, _, _, _) => Some(schema),
            _ => None,
        }
    }

    /// The name to copy.
    fn name(&self, db: &DatabaseState) -> String {
        match self {
            Node::Source(id) => db.source(id).map(|s| s.name.clone()).unwrap_or_default(),
            Node::Schema(_, schema) => schema.clone(),
            Node::Group(_, _, group) => group.label().to_string(),
            Node::Object(_, _, _, key) => key.split('(').next().unwrap_or(key).to_string(),
            Node::Folder(_, _, _, folder) => folder.label().to_string(),
            Node::Item(_, _, _, _, name) => name.clone(),
            Node::Message(_, _) | Node::MoreKeys(..) => String::new(),
            Node::NosqlDb(_, name)
            | Node::Collection(_, _, name)
            | Node::MongoIndex(_, _, _, name) => name.clone(),
            Node::KeyFolder(_, _, key) | Node::Key(_, _, key) => phpide_db::nosql::bytes_text(key),
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct TreeState {
    pub expanded: HashSet<Node>,
    pub selected: Option<Node>,
    /// Type-to-filter text (also typed straight into the tree).
    pub filter: String,
    /// The tree takes the keyboard: a row was clicked last.
    pub active: bool,
    /// Scroll the selected row into view (Go to Declaration from SQL).
    pub reveal: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Tint {
    Source(Option<SourceColor>),
    Folder,
    Table,
    View,
    Routine,
    Sequence,
    Key,
    Foreign,
    Column,
    Index,
    Check,
    Trigger,
    Muted,
    Error,
}

#[derive(Debug, Clone)]
pub(crate) struct Row {
    pub node: Node,
    pub depth: usize,
    pub label: String,
    pub detail: String,
    pub icon: IconId,
    pub tint: Tint,
    /// `Some` for nodes that open.
    pub expanded: Option<bool>,
}

impl Row {
    pub(super) fn message(id: &str, depth: usize, index: usize, text: String, tint: Tint) -> Row {
        Row {
            node: Node::Message(id.to_string(), index),
            depth,
            label: text,
            detail: String::new(),
            icon: if tint == Tint::Error {
                IconId::Error
            } else {
                IconId::Info
            },
            tint,
            expanded: None,
        }
    }
}

/// A data source's color in the current theme (`tokens::source_colors`).
pub(crate) fn source_color(theme: &crate::design::Theme, color: SourceColor) -> Color32 {
    use crate::design::tokens::source_colors as c;
    let (dark, light) = match color {
        SourceColor::Red => c::RED,
        SourceColor::Orange => c::ORANGE,
        SourceColor::Yellow => c::YELLOW,
        SourceColor::Green => c::GREEN,
        SourceColor::Blue => c::BLUE,
        SourceColor::Violet => c::VIOLET,
        SourceColor::Gray => c::GRAY,
    };
    if theme.id.is_dark() {
        dark
    } else {
        light
    }
}

fn tint_color(theme: &crate::design::Theme, tint: Tint) -> Color32 {
    let (p, s) = (&theme.palette, &theme.syntax);
    match tint {
        Tint::Source(Some(color)) => source_color(theme, color),
        Tint::Source(None) => p.accent,
        Tint::Folder => p.folder,
        Tint::Table => s.type_,
        Tint::View => s.function,
        Tint::Routine => s.method,
        Tint::Sequence => s.number,
        Tint::Key => p.warning,
        Tint::Foreign => p.info,
        Tint::Column => p.text_secondary,
        Tint::Index => s.attribute,
        Tint::Check => p.success,
        Tint::Trigger => s.keyword,
        Tint::Muted => p.text_muted,
        Tint::Error => p.error,
    }
}

/// Chars `[start, end)` of `label` matching `filter` (lowercase).
fn match_range(label: &str, filter: &str) -> Option<(usize, usize)> {
    if filter.is_empty() {
        return None;
    }
    let label: Vec<char> = label.to_lowercase().chars().collect();
    let filter: Vec<char> = filter.chars().collect();
    (0..=label.len().saturating_sub(filter.len()))
        .find(|&start| label[start..].starts_with(&filter))
        .map(|start| (start, start + filter.len()))
}

fn table_matches(schema: &Schema, filter: &str) -> bool {
    schema
        .tables
        .iter()
        .any(|t| t.name.to_lowercase().contains(filter))
        || schema
            .routines
            .iter()
            .any(|r| r.name.to_lowercase().contains(filter))
        || schema
            .sequences
            .iter()
            .any(|s| s.name.to_lowercase().contains(filter))
}

/// The visible rows of the tree, top to bottom.
pub(crate) fn rows(db: &DatabaseState) -> Vec<Row> {
    let filter = db.tree.filter.trim().to_lowercase();
    let filtering = !filter.is_empty();
    let mut out = Vec::new();
    for source in &db.store.list {
        let id = source.id.as_str();
        let node = Node::Source(id.to_string());
        let expanded = db.tree.expanded.contains(&node) || filtering;
        let link = db.link(id);
        let detail = match link {
            Some(Link::Connecting) => "connecting…".to_string(),
            Some(Link::Connected(version)) => version.clone(),
            Some(Link::Failed(_)) => "not connected".to_string(),
            None => source.target(),
        };
        let label = if source.read_only {
            format!("{} (read-only)", source.name)
        } else {
            source.name.clone()
        };
        out.push(Row {
            node,
            depth: 0,
            label,
            detail,
            icon: IconId::Database,
            tint: Tint::Source(source.color),
            expanded: Some(expanded),
        });
        if !expanded {
            continue;
        }
        if let Some(Link::Failed(error)) = link {
            out.push(Row::message(id, 1, 0, error.clone(), Tint::Error));
        }
        if !source.driver.is_sql() {
            super::nosql::rows(&mut out, db, source, &filter);
            continue;
        }
        let catalog = db.catalogs.get(id);
        let schemas = db.visible_schemas(id);
        if schemas.is_empty() {
            let text = match link {
                Some(Link::Connecting) => Some("Connecting…"),
                Some(Link::Connected(_)) if catalog.and_then(|c| c.list.as_ref()).is_some() => {
                    Some("No schema shown — right-click › Schemas")
                }
                Some(Link::Connected(_)) => Some("Reading schemas…"),
                _ => None,
            };
            if let Some(text) = text {
                out.push(Row::message(id, 1, 1, text.to_string(), Tint::Muted));
            }
            continue;
        }
        let current = catalog
            .and_then(|c| c.list.as_ref())
            .and_then(|list| list.current.clone());
        for schema in schemas {
            let loaded = catalog.and_then(|c| c.schemas.get(&schema));
            if filtering
                && !schema.to_lowercase().contains(&filter)
                && !loaded.is_some_and(|s| table_matches(s, &filter))
            {
                continue;
            }
            let schema_node = Node::Schema(id.to_string(), schema.clone());
            let open = db.tree.expanded.contains(&schema_node) || (filtering && loaded.is_some());
            let loading = catalog.is_some_and(|c| c.loading.contains(&schema));
            out.push(Row {
                node: schema_node,
                depth: 1,
                label: schema.clone(),
                detail: match (loading, current.as_deref() == Some(schema.as_str())) {
                    (true, _) => "reading…".into(),
                    (false, true) => "default".into(),
                    _ => String::new(),
                },
                icon: IconId::Schema,
                tint: Tint::Folder,
                expanded: Some(open),
            });
            if !open {
                continue;
            }
            match loaded {
                Some(loaded) => schema_rows(&mut out, db, id, loaded, &filter),
                None => {
                    let failed = catalog.and_then(|c| c.failed.get(&schema));
                    let (text, tint) = match failed {
                        Some(error) => (error.clone(), Tint::Error),
                        None => ("Loading…".to_string(), Tint::Muted),
                    };
                    out.push(Row::message(id, 2, 2, text, tint));
                }
            }
        }
    }
    out
}

fn schema_rows(out: &mut Vec<Row>, db: &DatabaseState, id: &str, schema: &Schema, filter: &str) {
    let filtering = !filter.is_empty();
    let keep = |name: &str| !filtering || name.to_lowercase().contains(filter);
    let schema_name = schema.name.as_str();
    for group in Group::ALL {
        let mut members: Vec<Row> = Vec::new();
        let object = |kind: ObjectKind,
                      key: String,
                      label: String,
                      detail: String,
                      icon,
                      tint,
                      opens: bool| {
            let node = Node::Object(id.to_string(), schema_name.to_string(), kind, key);
            let open = opens.then(|| db.tree.expanded.contains(&node));
            Row {
                node,
                depth: 3,
                label,
                detail,
                icon,
                tint,
                expanded: open,
            }
        };
        match group {
            Group::Tables | Group::Views | Group::MaterializedViews => {
                let (kind, object_kind, icon, tint) = match group {
                    Group::Tables => (
                        TableKind::Table,
                        ObjectKind::Table,
                        IconId::Table,
                        Tint::Table,
                    ),
                    Group::Views => (TableKind::View, ObjectKind::View, IconId::Eye, Tint::View),
                    _ => (
                        TableKind::MaterializedView,
                        ObjectKind::MaterializedView,
                        IconId::Eye,
                        Tint::View,
                    ),
                };
                for table in schema
                    .tables
                    .iter()
                    .filter(|t| t.kind == kind && keep(&t.name))
                {
                    members.push(object(
                        object_kind,
                        table.name.clone(),
                        table.name.clone(),
                        table.comment.clone().unwrap_or_default(),
                        icon,
                        tint,
                        true,
                    ));
                }
            }
            Group::Routines => {
                for routine in schema.routines.iter().filter(|r| keep(&r.name)) {
                    let key = format!("{}({})", routine.name, routine.arguments);
                    let kind = match routine.kind {
                        RoutineKind::Function => ObjectKind::Function,
                        RoutineKind::Procedure => ObjectKind::Procedure,
                        RoutineKind::Package => ObjectKind::Package,
                    };
                    let detail = routine
                        .returns
                        .clone()
                        .unwrap_or_else(|| kind.label().to_string());
                    members.push(object(
                        kind,
                        key.clone(),
                        key,
                        detail,
                        IconId::Function,
                        Tint::Routine,
                        false,
                    ));
                }
            }
            Group::Sequences => {
                for sequence in schema.sequences.iter().filter(|s| keep(&s.name)) {
                    members.push(object(
                        ObjectKind::Sequence,
                        sequence.name.clone(),
                        sequence.name.clone(),
                        String::new(),
                        IconId::Sequence,
                        Tint::Sequence,
                        false,
                    ));
                }
            }
        }
        if members.is_empty() {
            continue;
        }
        let group_node = Node::Group(id.to_string(), schema_name.to_string(), group);
        let open = db.tree.expanded.contains(&group_node) || filtering;
        out.push(Row {
            node: group_node,
            depth: 2,
            label: group.label().to_string(),
            detail: members.len().to_string(),
            icon: IconId::Folder,
            tint: Tint::Folder,
            expanded: Some(open),
        });
        if !open {
            continue;
        }
        for member in members {
            let opened = member.expanded == Some(true);
            let table_name = match &member.node {
                Node::Object(_, _, _, name) => name.clone(),
                _ => String::new(),
            };
            out.push(member);
            if opened {
                if let Some(table) = schema.table(&table_name) {
                    table_rows(out, db, id, schema_name, table);
                }
            }
        }
    }
}

fn list(columns: &[String]) -> String {
    columns.join(", ")
}

fn table_rows(out: &mut Vec<Row>, db: &DatabaseState, id: &str, schema: &str, table: &Table) {
    let folder = |folder: Folder| {
        Node::Folder(
            id.to_string(),
            schema.to_string(),
            table.name.clone(),
            folder,
        )
    };
    let item = |folder: Folder, name: &str| {
        Node::Item(
            id.to_string(),
            schema.to_string(),
            table.name.clone(),
            folder,
            name.to_string(),
        )
    };
    let mut folders: Vec<(Folder, Vec<Row>)> = Vec::new();

    let columns = table
        .columns
        .iter()
        .map(|column| {
            let mut detail = column.type_name.clone();
            if !column.nullable {
                detail.push_str(" · not null");
            }
            if column.auto_increment {
                detail.push_str(" · auto");
            } else if let Some(default) = &column.default {
                detail.push_str(&format!(" = {default}"));
            }
            let key = table.is_key_column(&column.name);
            Row {
                node: item(Folder::Columns, &column.name),
                depth: 5,
                label: column.name.clone(),
                detail,
                icon: if key { IconId::Key } else { IconId::Column },
                tint: if key { Tint::Key } else { Tint::Column },
                expanded: None,
            }
        })
        .collect();
    folders.push((Folder::Columns, columns));

    if let Some(key) = &table.primary_key {
        let name = key.name.clone().unwrap_or_else(|| "primary key".into());
        folders.push((
            Folder::Keys,
            vec![Row {
                node: item(Folder::Keys, &name),
                depth: 5,
                label: name,
                detail: format!("({})", list(&key.columns)),
                icon: IconId::Key,
                tint: Tint::Key,
                expanded: None,
            }],
        ));
    }
    let foreign = table
        .foreign_keys
        .iter()
        .enumerate()
        .map(|(index, key)| {
            let name = key
                .name
                .clone()
                .unwrap_or_else(|| format!("foreign key {}", index + 1));
            let mut detail = format!(
                "({}) → {}({})",
                list(&key.columns),
                key.referenced_table,
                list(&key.referenced_columns)
            );
            if let Some(rule) = &key.on_delete {
                detail.push_str(&format!(" · on delete {}", rule.to_lowercase()));
            }
            Row {
                node: item(Folder::ForeignKeys, &name),
                depth: 5,
                label: name,
                detail,
                icon: IconId::Link,
                tint: Tint::Foreign,
                expanded: None,
            }
        })
        .collect::<Vec<_>>();
    folders.push((Folder::ForeignKeys, foreign));
    let indexes = table
        .indexes
        .iter()
        .map(|index| Row {
            node: item(Folder::Indexes, &index.name),
            depth: 5,
            label: index.name.clone(),
            detail: format!(
                "({}){}",
                list(&index.columns),
                if index.unique { " · unique" } else { "" }
            ),
            icon: IconId::Index,
            tint: Tint::Index,
            expanded: None,
        })
        .collect();
    folders.push((Folder::Indexes, indexes));
    let checks = table
        .checks
        .iter()
        .enumerate()
        .map(|(index, check)| {
            let name = check
                .name
                .clone()
                .unwrap_or_else(|| format!("check {}", index + 1));
            Row {
                node: item(Folder::Checks, &name),
                depth: 5,
                label: name,
                detail: check.expression.clone(),
                icon: IconId::CheckConstraint,
                tint: Tint::Check,
                expanded: None,
            }
        })
        .collect();
    folders.push((Folder::Checks, checks));
    let triggers = table
        .triggers
        .iter()
        .map(|trigger| Row {
            node: item(Folder::Triggers, &trigger.name),
            depth: 5,
            label: trigger.name.clone(),
            detail: format!("{} {}", trigger.timing, trigger.events.join(", ")),
            icon: IconId::Trigger,
            tint: Tint::Trigger,
            expanded: None,
        })
        .collect();
    folders.push((Folder::Triggers, triggers));

    for (kind, items) in folders {
        if items.is_empty() {
            continue;
        }
        let node = folder(kind);
        let open = db.tree.expanded.contains(&node);
        out.push(Row {
            node,
            depth: 4,
            label: kind.label().to_string(),
            detail: items.len().to_string(),
            icon: IconId::Folder,
            tint: Tint::Folder,
            expanded: Some(open),
        });
        if open {
            out.extend(items);
        }
    }
}

/// What the explorer can ask for.
#[derive(Debug, Clone)]
pub(crate) enum Action {
    /// Export Data… of a table.
    Export(Node),
    /// Import Data… into a schema or a table.
    Import(Node),
    /// Dump… (or Restore…) of a data source, schema or table.
    Dump(Node, bool),
    New(DriverKind),
    AddDetected(usize),
    DismissDetected,
    DismissNotice,
    Edit(String),
    Duplicate(String),
    AskRemove(String),
    Remove(String),
    Connect(String),
    Disconnect(String),
    Toggle(Node),
    Select(Node),
    Activate(Node),
    Refresh(Node),
    OpenData(Node),
    Ddl(Node),
    Copy(String),
    AskDrop(Node),
    Drop(DropRequest),
    ToggleSchema(String, String),
    /// The console of a data source, in a schema.
    OpenConsole(String, Option<String>),
    FilterPush(String),
    FilterPop,
    FilterClear,
    /// Redis and MongoDB (Phase 22).
    Nosql(super::nosql::NosqlAction),
    /// New › Table… in a schema (the modeler, Phase 25): source, schema.
    NewTable(String, String),
    /// Modify Table… of a table node (Ctrl+F6).
    ModifyTable(Node),
    /// Diagram… of a schema (Phase 26): source, schema.
    Diagram(String, String),
    /// Compare With… of a schema (Phase 27): source, schema.
    Compare(String, String),
}

/// Whether the modeler supports the node's data source (D24).
fn modeled(db: &DatabaseState, node: &Node) -> bool {
    db.source(node.source())
        .is_some_and(|source| crate::modeler::service::dialect_of(source.driver, None).is_some())
}

/// The routine or table behind an object node.
pub(crate) fn object_ref(db: &DatabaseState, node: &Node) -> Option<(String, String, ObjectRef)> {
    let Node::Object(id, schema, kind, key) = node else {
        return None;
    };
    let object = match kind {
        ObjectKind::Table => ObjectRef::Table(key.clone()),
        ObjectKind::View => ObjectRef::View(key.clone()),
        ObjectKind::MaterializedView => ObjectRef::MaterializedView(key.clone()),
        ObjectKind::Sequence => ObjectRef::Sequence(key.clone()),
        ObjectKind::Function | ObjectKind::Procedure | ObjectKind::Package => {
            let routine = db
                .catalogs
                .get(id)?
                .schemas
                .get(schema)?
                .routines
                .iter()
                .find(|routine| format!("{}({})", routine.name, routine.arguments) == *key)?;
            ObjectRef::Routine {
                name: routine.name.clone(),
                kind: routine.kind,
                arguments: routine.arguments.clone(),
            }
        }
    };
    Some((id.clone(), schema.clone(), object))
}

fn qualified_name(db: &DatabaseState, node: &Node) -> Option<String> {
    let schema = node.schema()?;
    let driver = db.source(node.source())?.driver;
    let name = node.name(db);
    let quote = |text: &str| {
        if text
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        {
            text.to_string()
        } else {
            quote_ident(driver, text)
        }
    };
    Some(format!("{}.{}", quote(schema), quote(&name)))
}

/// The `DROP` for an object node.
pub(crate) fn drop_request(db: &DatabaseState, node: &Node) -> Option<DropRequest> {
    let Node::Object(id, schema, kind, key) = node else {
        return None;
    };
    let driver = db.source(id)?.driver;
    let (_, _, object) = object_ref(db, node)?;
    let quote = |text: &str| quote_ident(driver, text);
    let name = match &object {
        ObjectRef::Routine { name, .. } => name.clone(),
        _ => key.clone(),
    };
    let target = format!("{}.{}", quote(schema), quote(&name));
    let sql = match (&object, driver) {
        (ObjectRef::Table(_), _) => format!("DROP TABLE {target}"),
        (ObjectRef::View(_), _) => format!("DROP VIEW {target}"),
        (ObjectRef::MaterializedView(_), _) => format!("DROP MATERIALIZED VIEW {target}"),
        (ObjectRef::Sequence(_), _) => format!("DROP SEQUENCE {target}"),
        (
            ObjectRef::Routine {
                kind, arguments, ..
            },
            DriverKind::PostgreSql,
        ) => {
            let what = if *kind == RoutineKind::Procedure {
                "PROCEDURE"
            } else {
                "FUNCTION"
            };
            format!("DROP {what} {target}({arguments})")
        }
        (ObjectRef::Routine { kind, .. }, _) => {
            let what = match kind {
                RoutineKind::Function => "FUNCTION",
                RoutineKind::Procedure => "PROCEDURE",
                RoutineKind::Package => "PACKAGE",
            };
            format!("DROP {what} {target}")
        }
    };
    Some(DropRequest {
        source: id.clone(),
        schema: schema.clone(),
        label: format!("{} \"{}\"", kind.label(), name),
        sql,
    })
}

fn toolbar(db: &DatabaseState, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    let selected = db.tree.selected.clone();
    let source_id = selected.as_ref().map(|node| node.source().to_string());
    let connected = source_id.as_deref().is_some_and(|id| db.is_connected(id));
    let busy = db.nosql_busy()
        || db
            .catalogs
            .values()
            .any(|catalog| !catalog.loading.is_empty())
        || db
            .store
            .list
            .iter()
            .any(|s| db.link(&s.id) == Some(&Link::Connecting));
    let object = selected
        .as_ref()
        .filter(|node| matches!(node, Node::Object(..)));
    ui.horizontal(|ui| {
        ui.add_space(space::S3);
        let plus = IconButton::new(IconId::Plus, "New Data Source").show(ui);
        egui::Popup::menu(&plus).show(|ui| {
            ui.set_min_width(230.0);
            for driver in [
                DriverKind::PostgreSql,
                DriverKind::MySql,
                DriverKind::SqlServer,
                DriverKind::Oracle,
                DriverKind::ClickHouse,
                DriverKind::Sqlite,
                DriverKind::Redis,
                DriverKind::MongoDb,
            ] {
                // The Beta mark sits where a shortcut would: the menu has none.
                let mark = if super::is_beta(driver) { "Beta" } else { "" };
                if menu_item(ui, Some(IconId::Database), driver.label(), mark, true).clicked() {
                    actions.push(Action::New(driver));
                    ui.close();
                }
            }
            if !db.detected.is_empty() {
                menu_separator(ui);
                for (index, detected) in db.detected.iter().enumerate() {
                    let label = format!("{} — {}", detected.source.name, detected.origin);
                    if menu_item(ui, Some(IconId::File), &label, "", true).clicked() {
                        actions.push(Action::AddDetected(index));
                        ui.close();
                    }
                }
            }
        });
        if IconButton::new(IconId::Refresh, "Refresh")
            .shortcut("F5")
            .enabled(selected.is_some())
            .show(ui)
            .clicked()
        {
            if let Some(node) = &selected {
                actions.push(Action::Refresh(node.clone()));
            }
        }
        let (icon, tooltip) = if connected {
            (IconId::Disconnect, "Disconnect")
        } else {
            (IconId::Connect, "Connect")
        };
        if IconButton::new(icon, tooltip)
            .enabled(source_id.is_some())
            .show(ui)
            .clicked()
        {
            if let Some(id) = &source_id {
                actions.push(if connected {
                    Action::Disconnect(id.clone())
                } else {
                    Action::Connect(id.clone())
                });
            }
        }
        if IconButton::new(IconId::Edit, "Data Source Properties")
            .shortcut("Shift+Enter")
            .enabled(source_id.is_some())
            .show(ui)
            .clicked()
        {
            if let Some(id) = &source_id {
                actions.push(Action::Edit(id.clone()));
            }
        }
        let data = object
            .is_some_and(|node| matches!(node, Node::Object(_, _, kind, _) if kind.has_data()));
        let nosql_data = selected
            .as_ref()
            .filter(|node| matches!(node, Node::Key(..) | Node::Collection(..)));
        if IconButton::new(IconId::Table, "Open Data")
            .shortcut("F4")
            .enabled(data || nosql_data.is_some())
            .show(ui)
            .clicked()
        {
            if let Some(node) = object {
                actions.push(Action::OpenData(node.clone()));
            } else if let Some(node) = nosql_data {
                actions.push(Action::Nosql(super::nosql::NosqlAction::Open(node.clone())));
            }
        }
        if IconButton::new(IconId::Code, "Generate DDL")
            .shortcut("Ctrl+B")
            .enabled(object.is_some())
            .show(ui)
            .clicked()
        {
            if let Some(node) = object {
                actions.push(Action::Ddl(node.clone()));
            }
        }
        if IconButton::new(IconId::Terminal, "Open Console")
            .enabled(source_id.is_some())
            .show(ui)
            .clicked()
        {
            if let Some(node) = &selected {
                actions.push(console_action(node));
            }
        }
        if busy {
            let _ = Spinner::show(ui, 14.0);
        }
    });
}

fn banner(
    ui: &mut egui::Ui,
    color: Color32,
    icon: IconId,
    text: &str,
    buttons: impl FnOnce(&mut egui::Ui),
) {
    let p = crate::design::current(ui.ctx()).palette;
    egui::Frame::new()
        .fill(color.gamma_multiply(0.12))
        .inner_margin(egui::Margin::symmetric(space::S4 as i8, space::S3 as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
                crate::design::components::paint_icon(ui.painter(), rect, icon, color);
                ui.label(egui::RichText::new(text).color(p.text_primary));
            });
            ui.horizontal(|ui| buttons(ui));
        });
}

fn notices(db: &DatabaseState, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    let p = crate::design::current(ui.ctx()).palette;
    if let Some(notice) = &db.notice {
        banner(ui, p.warning, IconId::Warning, notice, |ui| {
            if Button::new("Dismiss")
                .kind(ButtonKind::Ghost)
                .show(ui)
                .clicked()
            {
                actions.push(Action::DismissNotice);
            }
        });
    }
    if let Some(detected) = db.detected.first() {
        let text = format!(
            "{} found in {}: {} ({})",
            if db.detected.len() > 1 {
                "Databases"
            } else {
                "A database"
            },
            detected.origin,
            detected.source.name,
            detected.source.driver.label()
        );
        banner(ui, p.info, IconId::Info, &text, |ui| {
            if Button::primary("Add Data Source").show(ui).clicked() {
                actions.push(Action::AddDetected(0));
            }
            if Button::new("Dismiss")
                .kind(ButtonKind::Ghost)
                .show(ui)
                .clicked()
            {
                actions.push(Action::DismissDetected);
            }
        });
    }
}

/// Open Console from a node: its data source, in its schema.
fn console_action(node: &Node) -> Action {
    let schema = match node {
        Node::Schema(_, schema) | Node::Object(_, schema, ..) => Some(schema.clone()),
        Node::Group(_, schema, ..) | Node::Folder(_, schema, ..) | Node::Item(_, schema, ..) => {
            Some(schema.clone())
        }
        Node::NosqlDb(_, db)
        | Node::KeyFolder(_, db, _)
        | Node::Key(_, db, _)
        | Node::MoreKeys(_, db)
        | Node::Collection(_, db, _)
        | Node::MongoIndex(_, db, _, _) => Some(db.clone()),
        _ => None,
    };
    Action::OpenConsole(node.source().to_string(), schema)
}

fn push(ui: &mut egui::Ui, actions: &mut Vec<Action>, action: Action) {
    actions.push(action);
    ui.close();
}

fn context_menu(db: &DatabaseState, ui: &mut egui::Ui, node: &Node, actions: &mut Vec<Action>) {
    ui.set_min_width(230.0);
    let read_only = db.source(node.source()).is_some_and(|s| s.read_only);
    match node {
        Node::Source(id) => {
            if db.is_connected(id) {
                if menu_item(ui, Some(IconId::Disconnect), "Disconnect", "", true).clicked() {
                    push(ui, actions, Action::Disconnect(id.clone()));
                }
            } else if menu_item(ui, Some(IconId::Connect), "Connect", "", true).clicked() {
                push(ui, actions, Action::Connect(id.clone()));
            }
            if menu_item(ui, Some(IconId::Refresh), "Refresh", "F5", true).clicked() {
                push(ui, actions, Action::Refresh(node.clone()));
            }
            if menu_item(ui, Some(IconId::Terminal), "Open Console", "", true).clicked() {
                push(ui, actions, console_action(node));
            }
            menu_separator(ui);
            if menu_item(ui, Some(IconId::Edit), "Properties…", "Shift+Enter", true).clicked() {
                push(ui, actions, Action::Edit(id.clone()));
            }
            if menu_item(ui, Some(IconId::Copy), "Duplicate", "Ctrl+D", true).clicked() {
                push(ui, actions, Action::Duplicate(id.clone()));
            }
            if db
                .source(id)
                .is_some_and(|s| s.driver.is_network() && s.driver.is_sql())
            {
                menu_separator(ui);
                if menu_item(ui, Some(IconId::Export), "Dump…", "", true).clicked() {
                    push(ui, actions, Action::Dump(node.clone(), false));
                }
                if menu_item(ui, Some(IconId::Import), "Restore…", "", !read_only).clicked() {
                    push(ui, actions, Action::Dump(node.clone(), true));
                }
            }
            if let Some(list) = db.catalogs.get(id).and_then(|c| c.list.as_ref()) {
                let visible = db.visible_schemas(id);
                menu_submenu(ui, Some(IconId::Schema), "Schemas", true, |ui| {
                    ui.set_min_width(200.0);
                    for entry in &list.schemas {
                        let shown = visible.contains(&entry.name);
                        if menu_check_item(ui, None, &entry.name, "", shown).clicked() {
                            actions.push(Action::ToggleSchema(id.clone(), entry.name.clone()));
                        }
                    }
                });
            }
            menu_separator(ui);
            if menu_item(ui, Some(IconId::Copy), "Copy Name", "Ctrl+C", true).clicked() {
                push(ui, actions, Action::Copy(node.name(db)));
            }
            menu_separator(ui);
            if menu_item(
                ui,
                Some(IconId::Trash),
                "Remove Data Source…",
                "Delete",
                true,
            )
            .clicked()
            {
                push(ui, actions, Action::AskRemove(id.clone()));
            }
        }
        Node::Schema(id, schema) => {
            if menu_item(ui, Some(IconId::Refresh), "Refresh", "F5", true).clicked() {
                push(ui, actions, Action::Refresh(node.clone()));
            }
            if menu_item(ui, Some(IconId::Terminal), "Open Console", "", true).clicked() {
                push(ui, actions, console_action(node));
            }
            if menu_item(ui, Some(IconId::Copy), "Copy Name", "Ctrl+C", true).clicked() {
                push(ui, actions, Action::Copy(schema.clone()));
            }
            if crate::modeler::service::dialect_of(
                db.source(id).map_or(DriverKind::Fake, |s| s.driver),
                None,
            )
            .is_some()
            {
                menu_submenu(ui, Some(IconId::Plus), "New", true, |ui| {
                    if menu_item(ui, Some(IconId::Table), "Table…", "", !read_only).clicked() {
                        push(ui, actions, Action::NewTable(id.clone(), schema.clone()));
                    }
                });
                if menu_item(ui, Some(IconId::Schema), "Diagram…", "", true).clicked() {
                    push(ui, actions, Action::Diagram(id.clone(), schema.clone()));
                }
                if menu_item(ui, Some(IconId::Diff), "Compare With…", "", true).clicked() {
                    push(ui, actions, Action::Compare(id.clone(), schema.clone()));
                }
            }
            menu_separator(ui);
            if menu_item(ui, Some(IconId::Import), "Import Data…", "", !read_only).clicked() {
                push(ui, actions, Action::Import(node.clone()));
            }
            if db.source(id).is_some_and(|s| s.driver.is_network()) {
                if menu_item(ui, Some(IconId::Export), "Dump…", "", true).clicked() {
                    push(ui, actions, Action::Dump(node.clone(), false));
                }
                if menu_item(ui, Some(IconId::Import), "Restore…", "", !read_only).clicked() {
                    push(ui, actions, Action::Dump(node.clone(), true));
                }
            }
            menu_separator(ui);
            if menu_item(ui, Some(IconId::Eye), "Hide Schema", "", true).clicked() {
                push(
                    ui,
                    actions,
                    Action::ToggleSchema(id.clone(), schema.clone()),
                );
            }
        }
        Node::Object(_, _, kind, _) => {
            if kind.has_data()
                && menu_item(ui, Some(IconId::Table), "Open Data", "F4", true).clicked()
            {
                push(ui, actions, Action::OpenData(node.clone()));
            }
            if menu_item(ui, Some(IconId::Code), "Generate DDL", "Ctrl+B", true).clicked() {
                push(ui, actions, Action::Ddl(node.clone()));
            }
            if *kind == ObjectKind::Table
                && modeled(db, node)
                && menu_item(
                    ui,
                    Some(IconId::Edit),
                    "Modify Table…",
                    "Ctrl+F6",
                    !read_only,
                )
                .clicked()
            {
                push(ui, actions, Action::ModifyTable(node.clone()));
            }
            if kind.has_data() {
                menu_separator(ui);
                if menu_item(ui, Some(IconId::Export), "Export Data…", "", true).clicked() {
                    push(ui, actions, Action::Export(node.clone()));
                }
                if *kind == ObjectKind::Table {
                    if menu_item(ui, Some(IconId::Import), "Import Data…", "", !read_only).clicked()
                    {
                        push(ui, actions, Action::Import(node.clone()));
                    }
                    if db
                        .source(node.source())
                        .is_some_and(|s| s.driver.is_network())
                        && menu_item(ui, Some(IconId::Export), "Dump…", "", true).clicked()
                    {
                        push(ui, actions, Action::Dump(node.clone(), false));
                    }
                }
            }
            menu_separator(ui);
            if menu_item(ui, Some(IconId::Copy), "Copy Name", "Ctrl+C", true).clicked() {
                push(ui, actions, Action::Copy(node.name(db)));
            }
            if menu_item(ui, None, "Copy Qualified Name", "Ctrl+Alt+Shift+C", true).clicked() {
                push(
                    ui,
                    actions,
                    Action::Copy(qualified_name(db, node).unwrap_or_default()),
                );
            }
            menu_separator(ui);
            if menu_item(ui, Some(IconId::Refresh), "Refresh", "F5", true).clicked() {
                push(ui, actions, Action::Refresh(node.clone()));
            }
            menu_separator(ui);
            let label = if read_only {
                "Drop… (read-only data source)"
            } else {
                "Drop…"
            };
            if menu_item(ui, Some(IconId::Trash), label, "Delete", !read_only).clicked() {
                push(ui, actions, Action::AskDrop(node.clone()));
            }
        }
        Node::Group(..) => {
            if menu_item(ui, Some(IconId::Refresh), "Refresh", "F5", true).clicked() {
                push(ui, actions, Action::Refresh(node.clone()));
            }
        }
        Node::Folder(..) | Node::Item(..) => {
            if menu_item(ui, Some(IconId::Copy), "Copy Name", "Ctrl+C", true).clicked() {
                push(ui, actions, Action::Copy(node.name(db)));
            }
        }
        Node::Message(..) => {}
        _ => super::nosql::context_menu(db, ui, node, actions),
    }
}

/// Keys of the focused tree: arrows, Enter, F4, F5, Delete, Ctrl+B, Ctrl+C,
/// Shift+Enter, typing filters, Escape clears.
fn keyboard(db: &DatabaseState, ctx: &egui::Context, rows: &[Row], actions: &mut Vec<Action>) {
    if !db.tree.active || ctx.egui_wants_keyboard_input() {
        return;
    }
    let position = db
        .tree
        .selected
        .as_ref()
        .and_then(|node| rows.iter().position(|row| &row.node == node));
    let events = ctx.input(|input| input.events.clone());
    for event in events {
        match event {
            egui::Event::Text(text) if !text.trim().is_empty() => {
                actions.push(Action::FilterPush(text));
            }
            egui::Event::Copy => {
                if let Some(node) = &db.tree.selected {
                    actions.push(Action::Copy(node.name(db)));
                }
            }
            egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } => {
                let row = position.and_then(|index| rows.get(index));
                let node = row.map(|row| row.node.clone());
                match key {
                    egui::Key::ArrowDown => {
                        let next = position
                            .map_or(0, |index| (index + 1).min(rows.len().saturating_sub(1)));
                        if let Some(row) = rows.get(next) {
                            actions.push(Action::Select(row.node.clone()));
                        }
                    }
                    egui::Key::ArrowUp => {
                        let previous = position.map_or(0, |index| index.saturating_sub(1));
                        if let Some(row) = rows.get(previous) {
                            actions.push(Action::Select(row.node.clone()));
                        }
                    }
                    egui::Key::ArrowRight => match row {
                        Some(row) if row.expanded == Some(false) => {
                            actions.push(Action::Toggle(row.node.clone()))
                        }
                        Some(_) => {
                            if let Some(next) = position.and_then(|index| rows.get(index + 1)) {
                                actions.push(Action::Select(next.node.clone()));
                            }
                        }
                        None => {}
                    },
                    egui::Key::ArrowLeft => match (row, position) {
                        (Some(row), _) if row.expanded == Some(true) => {
                            actions.push(Action::Toggle(row.node.clone()))
                        }
                        (Some(row), Some(index)) if row.depth > 0 => {
                            if let Some(parent) = rows[..index]
                                .iter()
                                .rev()
                                .find(|other| other.depth < row.depth)
                            {
                                actions.push(Action::Select(parent.node.clone()));
                            }
                        }
                        _ => {}
                    },
                    egui::Key::Enter if modifiers.shift => {
                        if let Some(node) = node {
                            actions.push(Action::Edit(node.source().to_string()));
                        }
                    }
                    egui::Key::Enter => {
                        if let Some(node) = node {
                            actions.push(Action::Activate(node));
                        }
                    }
                    egui::Key::F4 => {
                        if let Some(node) = node {
                            actions.push(match &node {
                                Node::Object(_, _, kind, _) if kind.has_data() => {
                                    Action::OpenData(node)
                                }
                                Node::Key(..) | Node::Collection(..) => {
                                    Action::Nosql(super::nosql::NosqlAction::Open(node))
                                }
                                Node::Object(..) => Action::Ddl(node),
                                _ => Action::Activate(node),
                            });
                        }
                    }
                    egui::Key::B if modifiers.command => {
                        if let Some(node) = node.filter(|node| matches!(node, Node::Object(..))) {
                            actions.push(Action::Ddl(node));
                        }
                    }
                    egui::Key::F6 if modifiers.command => {
                        if let Some(node @ Node::Object(_, _, ObjectKind::Table, _)) = node {
                            actions.push(Action::ModifyTable(node));
                        }
                    }
                    egui::Key::D if modifiers.command => {
                        if let Some(Node::Source(id)) = node {
                            actions.push(Action::Duplicate(id));
                        }
                    }
                    egui::Key::F5 => {
                        if let Some(node) = node {
                            actions.push(Action::Refresh(node));
                        }
                    }
                    egui::Key::Delete => match node {
                        Some(Node::Source(id)) => actions.push(Action::AskRemove(id)),
                        Some(node @ Node::Object(..)) => actions.push(Action::AskDrop(node)),
                        Some(node @ (Node::Key(..) | Node::Collection(..))) => {
                            actions.push(Action::Nosql(super::nosql::NosqlAction::AskDelete(node)))
                        }
                        _ => {}
                    },
                    egui::Key::Backspace => actions.push(Action::FilterPop),
                    egui::Key::Escape => actions.push(Action::FilterClear),
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

pub(crate) fn show(app: &mut PhpIdeApp, ui: &mut egui::Ui) {
    let ctx = ui.ctx().clone();
    let theme = crate::design::current(&ctx);
    let p = theme.palette;
    let mut actions = Vec::new();
    toolbar(&app.db, ui, &mut actions);
    notices(&app.db, ui, &mut actions);
    if !app.db.store.list.is_empty() {
        ui.horizontal(|ui| {
            ui.add_space(space::S3);
            let width = ui.available_width() - space::S3;
            TextInput::search(&mut app.db.tree.filter)
                .label("Filter")
                .hint("Filter (type in the tree)")
                .id_salt("db-filter")
                .width(width)
                .show(ui);
        });
        ui.add_space(space::S2);
    }
    let rows = rows(&app.db);
    let filter = app.db.tree.filter.trim().to_lowercase();
    // The last message, under the tree.
    if !app.db.status.is_empty() {
        egui::Panel::bottom("db-status")
            .frame(
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(space::S4 as i8, space::S2 as i8)),
            )
            .show_separator_line(false)
            .resizable(false)
            .show(ui, |ui| {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(&app.db.status)
                            .size(typography::SMALL)
                            .color(p.text_muted),
                    )
                    .truncate(),
                );
            });
    }
    if app.db.store.list.is_empty() {
        if EmptyState::new(IconId::Database, "No data sources")
            .description(
                "Add a PostgreSQL, MySQL, SQLite, Redis or MongoDB data source to browse it.",
            )
            .action("New Data Source…")
            .show(ui)
        {
            actions.push(Action::New(DriverKind::PostgreSql));
        }
    } else {
        let tree = egui::ScrollArea::vertical()
            .id_salt("db-tree")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for row in &rows {
                    let selected = app.db.tree.selected.as_ref() == Some(&row.node);
                    let mut shown = TreeRow::new(&row.label)
                        .depth(row.depth)
                        .expanded(row.expanded)
                        .icon(row.icon, tint_color(&theme, row.tint))
                        .selected(selected)
                        .focused(selected && app.db.tree.active)
                        .highlight(match_range(&row.label, &filter));
                    if !row.detail.is_empty() {
                        shown = shown.detail(&row.detail);
                    }
                    if matches!(row.tint, Tint::Muted | Tint::Error) {
                        shown = shown.label_color(tint_color(&theme, row.tint));
                    }
                    let shown = shown.show(ui);
                    if selected && app.db.tree.reveal {
                        shown.response.scroll_to_me(Some(egui::Align::Center));
                    }
                    if shown.toggled {
                        actions.push(Action::Toggle(row.node.clone()));
                    } else if shown.response.double_clicked() {
                        actions.push(Action::Activate(row.node.clone()));
                    } else if shown.response.clicked() || shown.response.secondary_clicked() {
                        actions.push(Action::Select(row.node.clone()));
                    }
                    shown
                        .response
                        .context_menu(|ui| context_menu(&app.db, ui, &row.node, &mut actions));
                }
            });
        app.db.tree.reveal = false;
        // A click elsewhere takes the keyboard away from the tree.
        let pressed_outside = ctx.input(|input| {
            input.pointer.any_pressed()
                && input
                    .pointer
                    .interact_pos()
                    .is_some_and(|pos| !tree.inner_rect.contains(pos))
        });
        if pressed_outside && !actions.iter().any(|a| matches!(a, Action::Select(_))) {
            app.db.tree.active = false;
        }
    }
    keyboard(&app.db, &ctx, &rows, &mut actions);
    super::dialog::show(app, &ctx);
    confirmations(app, &ctx, &mut actions);
    for action in actions {
        apply(app, &ctx, action);
    }
}

fn confirmations(app: &mut PhpIdeApp, ctx: &egui::Context, actions: &mut Vec<Action>) {
    use crate::design::components::{Confirm, ConfirmKind};
    if let Some(request) = app.db.confirm_drop.clone() {
        let shown = Confirm::new("db-confirm-drop", format!("Drop {}?", request.label))
            .kind(ConfirmKind::Danger)
            .icon(IconId::Trash)
            .message("This cannot be undone. PHP IDE will run:")
            .code(&request.sql)
            .width(520.0)
            .button("Drop", ButtonKind::Danger)
            .button("Cancel", ButtonKind::Secondary)
            .show(ctx);
        if shown.chosen == Some(0) {
            actions.push(Action::Drop(request.clone()));
        }
        if shown.chosen.is_some() || shown.dismissed {
            app.db.confirm_drop = None;
        }
    }
    if let Some(id) = app.db.confirm_remove.clone() {
        let name = app
            .db
            .source(&id)
            .map(|s| s.name.clone())
            .unwrap_or_default();
        let shown = Confirm::new("db-confirm-remove", "Remove Data Source")
            .kind(ConfirmKind::Danger)
            .icon(IconId::Trash)
            .message(format!("Remove data source \"{name}\"?"))
            .detail(
                "The data source and its saved password are removed from this project. \
                 The database itself is not changed.",
            )
            .button("Remove", ButtonKind::Danger)
            .button("Cancel", ButtonKind::Secondary)
            .show(ctx);
        if shown.chosen == Some(0) {
            actions.push(Action::Remove(id.clone()));
        }
        if shown.chosen.is_some() || shown.dismissed {
            app.db.confirm_remove = None;
        }
    }
}

fn toggle(db: &mut DatabaseState, node: Node) {
    if db.tree.expanded.remove(&node) {
        return;
    }
    db.tree.expanded.insert(node.clone());
    match &node {
        Node::Source(id) => {
            if !matches!(db.link(id), Some(Link::Connecting | Link::Connected(_))) {
                db.connect(id);
            }
        }
        Node::Schema(id, schema) => {
            let loaded = db
                .catalogs
                .get(id)
                .is_some_and(|catalog| catalog.schemas.contains_key(schema));
            if !loaded {
                db.load_schema(id, schema);
            }
        }
        node if node.is_nosql() => super::nosql::expanded(db, node),
        _ => {}
    }
}

pub(crate) fn apply(app: &mut PhpIdeApp, ctx: &egui::Context, action: Action) {
    let active_buffer = app.ws.active_buffer().map(|buffer| buffer.id);
    let db = &mut app.db;
    match action {
        Action::New(driver) => db.dialog = Some(SourceDialog::new_source(driver)),
        Action::AddDetected(index) => db.add_detected(index),
        Action::DismissDetected => db.detected.clear(),
        Action::DismissNotice => db.notice = None,
        Action::Edit(id) => {
            if let Some(source) = db.source(&id).cloned() {
                db.dialog = Some(SourceDialog::edit(source));
            }
        }
        Action::Duplicate(id) => {
            if let Some(source) = db.source(&id).cloned() {
                db.dialog = Some(SourceDialog::duplicate(source));
            }
        }
        Action::AskRemove(id) => db.confirm_remove = Some(id),
        Action::Remove(id) => db.remove_source(&id),
        Action::Connect(id) => {
            db.connect(&id);
            db.tree.expanded.insert(Node::Source(id));
        }
        Action::Disconnect(id) => db.disconnect(&id),
        Action::Toggle(node) => toggle(db, node),
        Action::Select(node) => {
            db.tree.selected = Some(node);
            db.tree.active = true;
        }
        Action::Activate(node) => match &node {
            Node::Source(_) | Node::Schema(..) | Node::Group(..) | Node::Folder(..) => {
                toggle(db, node)
            }
            Node::Object(_, _, kind, _) if kind.has_data() => {
                apply(app, ctx, Action::OpenData(node));
            }
            Node::Object(..) => apply(app, ctx, Action::Ddl(node)),
            Node::NosqlDb(..) | Node::KeyFolder(..) => toggle(db, node),
            Node::Collection(..) | Node::Key(..) | Node::MoreKeys(..) => {
                super::nosql::activate(app, &node);
            }
            _ => {}
        },
        Action::Refresh(node) => match &node {
            Node::Source(id) => db.refresh_source(id),
            other if other.is_nosql() => db.refresh_nosql(other),
            other => {
                if let Some(schema) = other.schema() {
                    let (id, schema) = (other.source().to_string(), schema.to_string());
                    db.load_schema(&id, &schema);
                }
            }
        },
        Action::OpenData(node) => {
            if let Node::Object(id, schema, kind, table) = &node {
                if kind.has_data() {
                    app.diffs.active = None;
                    app.db.open_data(id, schema, table, active_buffer);
                }
            }
        }
        Action::OpenConsole(id, schema) => {
            if super::nosql::is_nosql(db, &id) {
                app.diffs.active = None;
                app.db
                    .open_nosql_console(&id, schema.as_deref(), active_buffer);
            } else {
                db.open_console(&id, schema.as_deref());
            }
        }
        Action::Ddl(node) => {
            if let Some((id, schema, object)) = object_ref(db, &node) {
                db.generate_ddl(&id, &schema, object);
            }
        }
        Action::Copy(text) => {
            if !text.is_empty() {
                ctx.copy_text(text.clone());
                db.status = format!("Copied {text}");
            }
        }
        Action::AskDrop(node) => {
            if db.source(node.source()).is_some_and(|s| s.read_only) {
                db.status = "The data source is read-only".into();
            } else if let Some(request) = drop_request(db, &node) {
                db.confirm_drop = Some(request);
            }
        }
        Action::Drop(request) => db.drop_object(request),
        Action::ToggleSchema(id, schema) => db.toggle_schema(&id, &schema),
        Action::FilterPush(text) => db.tree.filter.push_str(&text),
        Action::FilterPop => {
            db.tree.filter.pop();
        }
        Action::FilterClear => db.tree.filter.clear(),
        Action::Export(node) => {
            if let Node::Object(id, schema, _, table) = &node {
                db.open_export(id, schema, table);
            }
        }
        Action::Import(node) => match &node {
            Node::Schema(id, schema) => db.open_import(id, schema, None),
            Node::Object(id, schema, _, table) => db.open_import(id, schema, Some(table)),
            _ => {}
        },
        Action::Nosql(action) => super::nosql::apply(app, action),
        Action::NewTable(id, schema) => crate::modeler::service::open_new(db, &id, &schema),
        Action::Diagram(id, schema) => {
            crate::modeler::model_editor::live_service::open(app, &id, &schema)
        }
        Action::Compare(id, schema) => crate::modeler::compare::service::open(app, &id, &schema),
        Action::ModifyTable(node) => {
            if let Node::Object(id, schema, ObjectKind::Table, table) = &node {
                if db.source(id).is_some_and(|s| s.read_only) {
                    db.status = "The data source is read-only".into();
                } else {
                    crate::modeler::service::open_modify(db, id, schema, table);
                }
            }
        }
        Action::Dump(node, restore) => match &node {
            Node::Source(id) => db.open_dump(id, None, None, restore),
            Node::Schema(id, schema) => db.open_dump(id, Some(schema), None, restore),
            Node::Object(id, schema, _, table) => {
                db.open_dump(id, Some(schema), Some(table), restore)
            }
            _ => {}
        },
    }
}
