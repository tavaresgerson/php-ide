//! Execution plans (Phase 16.4): EXPLAIN and EXPLAIN ANALYZE as a tree of
//! nodes with cost, rows and time, from each server's own format:
//! PostgreSQL `EXPLAIN (FORMAT JSON)`, MySQL 8.3+ `EXPLAIN FORMAT=JSON`
//! (format 2, a tree), older MySQL `FORMAT=TREE` text, MariaDB `EXPLAIN` /
//! `ANALYZE FORMAT=JSON`, any MySQL-like server's table form, and SQLite
//! `EXPLAIN QUERY PLAN`.
//!
//! EXPLAIN ANALYZE runs the statement: it runs in a transaction (or a
//! savepoint of the session's own) that is rolled back afterwards, so a
//! plan never changes data.

use phpide_core::{Component, ErrorKind, IdeError};
use serde_json::Value as Json;

use crate::contracts::{DbSession, DriverKind, ExecResult, QueryOptions};
use crate::value::Value;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlanNode {
    /// `Seq Scan on orders o`, `Nested loop inner join`…
    pub operation: String,
    /// Conditions, keys, sort keys… as the server writes them.
    pub details: Vec<(String, String)>,
    /// Estimated cost, this node and the ones under it.
    pub cost: Option<f64>,
    /// Estimated rows.
    pub rows: Option<f64>,
    pub actual_rows: Option<f64>,
    /// Time of this node and the ones under it, every loop (ms).
    pub time_ms: Option<f64>,
    pub loops: Option<f64>,
    pub children: Vec<PlanNode>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Plan {
    pub root: PlanNode,
    /// Has actual rows and times (EXPLAIN ANALYZE).
    pub analyzed: bool,
    pub planning_ms: Option<f64>,
    pub execution_ms: Option<f64>,
    /// The server's own answer.
    pub raw: String,
    /// Said above the plan (a server that could not analyze the statement).
    pub note: Option<String>,
}

impl PlanNode {
    /// What this node takes by itself: its time (or cost) minus its
    /// children's.
    pub fn own(&self, by_time: bool) -> Option<f64> {
        let pick = |node: &PlanNode| if by_time { node.time_ms } else { node.cost };
        let total = pick(self)?;
        let children: f64 = self.children.iter().filter_map(pick).sum();
        Some((total - children).max(0.0))
    }

    /// The nodes in display order, with their depth.
    pub fn walk(&self) -> Vec<(usize, &PlanNode)> {
        fn go<'a>(node: &'a PlanNode, depth: usize, out: &mut Vec<(usize, &'a PlanNode)>) {
            out.push((depth, node));
            for child in &node.children {
                go(child, depth + 1, out);
            }
        }
        let mut out = Vec::new();
        go(self, 0, &mut out);
        out
    }
}

/// MySQL leaves the cost out on some nodes (sorts, temporary tables): they
/// cost what their inputs do.
fn fill_costs(node: &mut PlanNode) {
    for child in &mut node.children {
        fill_costs(child);
    }
    if node.cost.is_none() && node.children.iter().any(|c| c.cost.is_some()) {
        node.cost = Some(node.children.iter().filter_map(|c| c.cost).sum());
    }
}

impl Plan {
    /// Whether nodes are weighed by time (analyzed) or estimated cost.
    pub fn by_time(&self) -> bool {
        self.analyzed && self.root.time_ms.is_some()
    }

    /// The share (0..1) of each node, in [`PlanNode::walk`] order, of the
    /// whole plan's time or cost.
    pub fn shares(&self) -> Vec<f64> {
        let by_time = self.by_time();
        let nodes = self.root.walk();
        let own: Vec<f64> = nodes
            .iter()
            .map(|(_, node)| node.own(by_time).unwrap_or(0.0))
            .collect();
        let total: f64 = own.iter().sum();
        own.into_iter()
            .map(|value| if total > 0.0 { value / total } else { 0.0 })
            .collect()
    }

    /// Indices (walk order) of the `count` heaviest nodes, heaviest first;
    /// nodes that take nothing are left out.
    pub fn hot_spots(&self, count: usize) -> Vec<usize> {
        let shares = self.shares();
        let mut order: Vec<usize> = (0..shares.len()).filter(|i| shares[*i] > 0.0).collect();
        order.sort_by(|a, b| shares[*b].total_cmp(&shares[*a]));
        order.truncate(count);
        order
    }
}

fn plan_error(message: impl Into<String>) -> IdeError {
    IdeError::new(
        Component::Db,
        "plan",
        ErrorKind::Other,
        message,
        "check the statement and run Explain again",
    )
}

fn number(value: &Json) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()))
}

fn text(value: &Json) -> Option<String> {
    match value {
        Json::String(text) => Some(text.clone()),
        Json::Array(items) => Some(
            items
                .iter()
                .map(|item| {
                    item.as_str()
                        .map_or_else(|| item.to_string(), str::to_string)
                })
                .collect::<Vec<_>>()
                .join(", "),
        ),
        Json::Number(n) => Some(n.to_string()),
        Json::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// PostgreSQL

const POSTGRES_DETAILS: &[&str] = &[
    "Filter",
    "Index Cond",
    "Recheck Cond",
    "Hash Cond",
    "Merge Cond",
    "Join Filter",
    "Sort Key",
    "Group Key",
    "Sort Method",
    "Rows Removed by Filter",
    "Rows Removed by Join Filter",
    "Rows Removed by Index Recheck",
    "Heap Fetches",
    "Subplan Name",
    "Workers Planned",
];

fn postgres_node(node: &Json) -> PlanNode {
    let kind = node["Node Type"].as_str().unwrap_or("?");
    let mut operation = match (kind, node["Strategy"].as_str()) {
        ("Aggregate", Some("Hashed")) => "HashAggregate".to_string(),
        ("Aggregate", Some("Sorted")) => "GroupAggregate".to_string(),
        _ => kind.to_string(),
    };
    if let Some(join) = node["Join Type"].as_str().filter(|j| *j != "Inner") {
        operation.push_str(&format!(" ({join})"));
    }
    if let Some(index) = node["Index Name"].as_str() {
        operation.push_str(&format!(" using {index}"));
    }
    let relation = node["Relation Name"]
        .as_str()
        .or_else(|| node["CTE Name"].as_str())
        .or_else(|| node["Function Name"].as_str());
    if let Some(relation) = relation {
        operation.push_str(&format!(" on {relation}"));
        if let Some(alias) = node["Alias"].as_str().filter(|a| *a != relation) {
            operation.push_str(&format!(" {alias}"));
        }
    }
    let mut details: Vec<(String, String)> = POSTGRES_DETAILS
        .iter()
        .filter_map(|key| Some((key.to_string(), text(&node[*key])?)))
        .collect();
    let hit = node["Shared Hit Blocks"].as_u64();
    let read = node["Shared Read Blocks"].as_u64();
    if hit.is_some_and(|h| h > 0) || read.is_some_and(|r| r > 0) {
        details.push((
            "Buffers".into(),
            format!("hit={} read={}", hit.unwrap_or(0), read.unwrap_or(0)),
        ));
    }
    let loops = number(&node["Actual Loops"]);
    PlanNode {
        operation,
        details,
        cost: number(&node["Total Cost"]),
        rows: number(&node["Plan Rows"]),
        actual_rows: number(&node["Actual Rows"]),
        time_ms: number(&node["Actual Total Time"]).map(|t| t * loops.unwrap_or(1.0)),
        loops,
        children: node["Plans"]
            .as_array()
            .map(|plans| plans.iter().map(postgres_node).collect())
            .unwrap_or_default(),
    }
}

/// PostgreSQL's `EXPLAIN (FORMAT JSON)` answer.
pub fn parse_postgres(raw: &str) -> Result<Plan, String> {
    let json: Json = serde_json::from_str(raw).map_err(|e| e.to_string())?;
    let top = json.get(0).unwrap_or(&json);
    let plan = top.get("Plan").ok_or("no plan in the answer")?;
    let root = postgres_node(plan);
    Ok(Plan {
        analyzed: root.time_ms.is_some(),
        root,
        planning_ms: number(&top["Planning Time"]),
        execution_ms: number(&top["Execution Time"]),
        raw: raw.to_string(),
        note: None,
    })
}

// ---------------------------------------------------------------------------
// MySQL

const MYSQL_DETAILS: &[(&str, &str)] = &[
    ("table_name", "Table"),
    ("index_name", "Index"),
    ("condition", "Condition"),
    ("lookup_condition", "Lookup"),
    ("join_type", "Join"),
    ("join_algorithm", "Algorithm"),
    ("sort_fields", "Sort"),
    ("group_items", "Group"),
];

fn mysql_node(node: &Json) -> PlanNode {
    let loops = number(&node["actual_loops"]);
    PlanNode {
        operation: node["operation"].as_str().unwrap_or("?").to_string(),
        details: MYSQL_DETAILS
            .iter()
            .filter_map(|(key, label)| Some((label.to_string(), text(&node[*key])?)))
            .collect(),
        cost: number(&node["estimated_total_cost"]),
        rows: number(&node["estimated_rows"]),
        actual_rows: number(&node["actual_rows"]),
        time_ms: number(&node["actual_last_row_ms"]).map(|t| t * loops.unwrap_or(1.0)),
        loops,
        children: node["inputs"]
            .as_array()
            .map(|inputs| inputs.iter().map(mysql_node).collect())
            .unwrap_or_default(),
    }
}

/// MySQL 8.3+ `EXPLAIN [ANALYZE] FORMAT=JSON` with format version 2.
pub fn parse_mysql_json(raw: &str) -> Result<Plan, String> {
    let json: Json = serde_json::from_str(raw).map_err(|e| e.to_string())?;
    match json["operation"].as_str() {
        None => return Err("not a format 2 plan".into()),
        // Single-table UPDATE and DELETE have no tree plan.
        Some(operation) if operation.starts_with("<not executable") => {
            return Err(operation.to_string())
        }
        Some(_) => {}
    }
    let mut root = mysql_node(&json);
    fill_costs(&mut root);
    Ok(Plan {
        analyzed: root.time_ms.is_some(),
        execution_ms: root.time_ms,
        root,
        planning_ms: None,
        raw: raw.to_string(),
        note: None,
    })
}

/// `key=value` in a `(cost=… rows=…)` group; `a..b` gives `b`.
fn tree_field(group: &str, key: &str) -> Option<f64> {
    let start = group.find(&format!("{key}="))? + key.len() + 1;
    let value: String = group[start..]
        .chars()
        .take_while(|c| !c.is_whitespace() && *c != ')')
        .collect();
    let value = value.rsplit("..").next().unwrap_or(&value);
    value.parse().ok()
}

/// MySQL's `FORMAT=TREE` text (and `EXPLAIN ANALYZE` before 8.3).
pub fn parse_mysql_tree(raw: &str) -> Option<Plan> {
    let mut stack: Vec<(usize, PlanNode)> = Vec::new();
    let mut roots: Vec<PlanNode> = Vec::new();
    let attach =
        |node: PlanNode, stack: &mut Vec<(usize, PlanNode)>, roots: &mut Vec<PlanNode>| match stack
            .last_mut()
        {
            Some((_, parent)) => parent.children.push(node),
            None => roots.push(node),
        };
    for line in raw.lines() {
        let trimmed = line.trim_start();
        let Some(body) = trimmed.strip_prefix("-> ") else {
            continue;
        };
        let depth = (line.len() - trimmed.len()) / 4;
        while stack.last().is_some_and(|(d, _)| *d >= depth) {
            let (_, done) = stack.pop().unwrap();
            attach(done, &mut stack, &mut roots);
        }
        let cut = [
            body.find("  (cost="),
            body.find("  (actual"),
            body.find(" (cost="),
        ]
        .into_iter()
        .flatten()
        .min()
        .unwrap_or(body.len());
        let estimate = body.find("(cost=").map(|at| &body[at..]);
        let actual = body.find("(actual").map(|at| &body[at..]);
        let loops = actual.and_then(|group| tree_field(group, "loops"));
        let node = PlanNode {
            operation: body[..cut].trim().to_string(),
            details: Vec::new(),
            cost: estimate.and_then(|group| tree_field(group, "cost")),
            rows: estimate.and_then(|group| tree_field(group, "rows")),
            actual_rows: actual.and_then(|group| tree_field(group, "rows")),
            time_ms: actual
                .and_then(|group| tree_field(group, "time"))
                .map(|t| t * loops.unwrap_or(1.0)),
            loops,
            children: Vec::new(),
        };
        stack.push((depth, node));
    }
    while let Some((_, done)) = stack.pop() {
        attach(done, &mut stack, &mut roots);
    }
    let mut root = match roots.len() {
        0 => return None,
        1 => roots.remove(0),
        _ => PlanNode {
            operation: "Query".into(),
            children: roots,
            ..PlanNode::default()
        },
    };
    fill_costs(&mut root);
    if root.operation.starts_with("<not executable") {
        return None;
    }
    Some(Plan {
        analyzed: root.time_ms.is_some(),
        execution_ms: root.time_ms,
        root,
        planning_ms: None,
        raw: raw.to_string(),
        note: None,
    })
}

/// What a MySQL-family access type does, in words.
fn access_label(access: &str) -> &str {
    match access {
        "ALL" => "Full scan",
        "index" => "Full index scan",
        "range" => "Range scan",
        "ref" | "ref_or_null" => "Index lookup",
        "eq_ref" => "Unique index lookup",
        "const" | "system" => "Single row",
        "index_merge" => "Index merge",
        "fulltext" => "Full-text search",
        other => other,
    }
}

// ---------------------------------------------------------------------------
// MariaDB

/// A node of MariaDB's `EXPLAIN FORMAT=JSON` (or `ANALYZE FORMAT=JSON`)
/// under `key`. MariaDB gives each operation its own time (a query block
/// its total): times are summed up the tree, as the other servers give
/// them.
fn mariadb_node(key: &str, value: &Json) -> Option<PlanNode> {
    let detail = |details: &mut Vec<(String, String)>, label: &str, field: &str| {
        if let Some(text) = text(&value[field]) {
            details.push((label.to_string(), text));
        }
    };
    let mut details = Vec::new();
    let mut children = mariadb_children(value);
    let operation = match key {
        "query_block" => {
            detail(&mut details, "Having", "having_condition");
            match (value["operation"].as_str(), value["select_id"].as_u64()) {
                (Some(operation), Some(id)) => format!("{operation} #{id}"),
                (None, Some(id)) => format!("Select #{id}"),
                (_, None) => "Query".to_string(),
            }
        }
        "table" => {
            let table = value["table_name"].as_str().unwrap_or("?");
            if let Some(message) = value["message"].as_str() {
                message.to_string()
            } else {
                let access = value["access_type"].as_str().unwrap_or("");
                let mut operation = format!("{} on {table}", access_label(access));
                if let Some(index) = value["key"].as_str() {
                    operation.push_str(&format!(" using {index}"));
                }
                if value["delete"].as_u64() == Some(1) {
                    operation = format!("Delete: {operation}");
                } else if value["update"].as_u64() == Some(1) {
                    operation = format!("Update: {operation}");
                }
                detail(&mut details, "Ref", "ref");
                detail(&mut details, "Condition", "attached_condition");
                if let Some(filtered) = number(&value["filtered"]) {
                    let actual = number(&value["r_filtered"])
                        .map(|actual| format!(" (actual {actual}%)"))
                        .unwrap_or_default();
                    details.push(("Filtered".into(), format!("{filtered}%{actual}")));
                }
                if value["using_index"].as_bool() == Some(true) {
                    details.push(("Covering index".into(), "yes".into()));
                }
                operation
            }
        }
        "filesort" => {
            detail(&mut details, "Sort", "sort_key");
            "Sort".to_string()
        }
        "temporary_table" => "Temporary table".to_string(),
        "nested_loop" => {
            children = value
                .as_array()
                .into_iter()
                .flatten()
                .flat_map(mariadb_children)
                .collect();
            if children.len() == 1 {
                return children.pop();
            }
            "Nested loop".to_string()
        }
        "block-nl-join" => {
            detail(&mut details, "Join", "join_type");
            detail(&mut details, "Buffer", "buffer_type");
            detail(&mut details, "Condition", "attached_condition");
            "Block nested loop".to_string()
        }
        "union_result" => {
            let table = value["table_name"].as_str().unwrap_or("");
            format!("Union {table}").trim_end().to_string()
        }
        "expression_cache" => "Expression cache".to_string(),
        "materialized" => "Materialize".to_string(),
        "read_sorted_file" => "Read sorted file".to_string(),
        "duplicates_removal" => {
            if let Some(items) = value.as_array() {
                children = items.iter().flat_map(mariadb_children).collect();
            }
            "Remove duplicates".to_string()
        }
        "window_functions_computation" => "Window functions".to_string(),
        "range-checked-for-each-record" => "Range checked for each record".to_string(),
        _ => return None,
    };
    let own = match key {
        "table" => {
            let table = number(&value["r_table_time_ms"]);
            let other = number(&value["r_other_time_ms"]);
            (table.is_some() || other.is_some())
                .then(|| table.unwrap_or(0.0) + other.unwrap_or(0.0))
        }
        _ => number(&value["r_total_time_ms"]),
    };
    let below: Vec<f64> = children.iter().filter_map(|child| child.time_ms).collect();
    let time_ms = if key == "query_block" {
        own
    } else if own.is_some() || !below.is_empty() {
        Some(own.unwrap_or(0.0) + below.iter().sum::<f64>())
    } else {
        None
    };
    Some(PlanNode {
        operation,
        details,
        cost: number(&value["cost"]),
        rows: number(&value["rows"]),
        actual_rows: number(&value["r_rows"]),
        time_ms,
        loops: number(&value["r_loops"]).or_else(|| number(&value["loops"])),
        children,
    })
}

/// The operations under a MariaDB plan object (a query block's tables,
/// sorts, subqueries; a union's selects).
fn mariadb_children(value: &Json) -> Vec<PlanNode> {
    let mut out = Vec::new();
    let Some(object) = value.as_object() else {
        return out;
    };
    for (key, child) in object {
        match key.as_str() {
            "subqueries" | "query_specifications" => {
                for item in child.as_array().into_iter().flatten() {
                    out.extend(mariadb_children(item));
                }
            }
            _ => out.extend(mariadb_node(key, child)),
        }
    }
    out
}

/// MariaDB's `EXPLAIN FORMAT=JSON` and `ANALYZE FORMAT=JSON` answers.
pub fn parse_mariadb_json(raw: &str) -> Result<Plan, String> {
    let json: Json = serde_json::from_str(raw).map_err(|e| e.to_string())?;
    let block = json
        .get("query_block")
        .ok_or("no query block in the answer")?;
    let mut root = mariadb_node("query_block", block).ok_or("no plan in the answer")?;
    fill_costs(&mut root);
    let planning_ms = number(&json["query_optimization"]["r_total_time_ms"]);
    Ok(Plan {
        analyzed: root.time_ms.is_some() || planning_ms.is_some(),
        execution_ms: root.time_ms,
        root,
        planning_ms,
        raw: raw.to_string(),
        note: None,
    })
}

/// The classic table form of EXPLAIN (older servers): one node per table,
/// in join order.
fn table_plan(columns: &[String], rows: &[Vec<Value>]) -> Plan {
    let at = |name: &str| columns.iter().position(|c| c.eq_ignore_ascii_case(name));
    let get = |row: &Vec<Value>, name: &str| -> Option<String> {
        let value = row.get(at(name)?)?;
        (!value.is_null()).then(|| value.display())
    };
    let children = rows
        .iter()
        .map(|row| {
            let table = get(row, "table").unwrap_or_default();
            let access = get(row, "type").unwrap_or_default();
            let mut details = Vec::new();
            for (column, label) in [("key", "Index"), ("ref", "Ref"), ("Extra", "Extra")] {
                if let Some(value) = get(row, column) {
                    details.push((label.to_string(), value));
                }
            }
            PlanNode {
                operation: format!("{} on {table}", access_label(&access)),
                details,
                rows: get(row, "rows").and_then(|r| r.parse().ok()),
                ..PlanNode::default()
            }
        })
        .collect();
    Plan {
        root: PlanNode {
            operation: "Query".into(),
            children,
            ..PlanNode::default()
        },
        ..Plan::default()
    }
}

// ---------------------------------------------------------------------------
// SQLite

/// `EXPLAIN QUERY PLAN` rows: `id, parent, notused, detail`.
fn sqlite_plan(rows: &[Vec<Value>]) -> Plan {
    let int = |value: Option<&Value>| match value {
        Some(Value::Int(n)) => *n,
        Some(other) => other.display().parse().unwrap_or(0),
        None => 0,
    };
    let entries: Vec<(i64, i64, String)> = rows
        .iter()
        .map(|row| {
            (
                int(row.first()),
                int(row.get(1)),
                row.get(3).map(Value::display).unwrap_or_default(),
            )
        })
        .collect();
    fn children_of(entries: &[(i64, i64, String)], parent: i64) -> Vec<PlanNode> {
        entries
            .iter()
            .filter(|(_, p, _)| *p == parent)
            .map(|(id, _, detail)| PlanNode {
                operation: detail.clone(),
                children: children_of(entries, *id),
                ..PlanNode::default()
            })
            .collect()
    }
    let mut children = children_of(&entries, 0);
    let root = if children.len() == 1 {
        children.remove(0)
    } else {
        PlanNode {
            operation: "Query plan".into(),
            children,
            ..PlanNode::default()
        }
    };
    Plan {
        root,
        ..Plan::default()
    }
}

// ---------------------------------------------------------------------------

fn rows_of(
    session: &mut dyn DbSession,
    sql: &str,
) -> Result<(Vec<String>, Vec<Vec<Value>>), IdeError> {
    match session.execute(sql, &QueryOptions::default())? {
        ExecResult::Rows { columns, rows, .. } => Ok((columns, rows)),
        ExecResult::Affected { .. } => Err(plan_error("the server answered without rows")),
    }
}

fn first_text(session: &mut dyn DbSession, sql: &str) -> Result<String, IdeError> {
    let (_, rows) = rows_of(session, sql)?;
    rows.first()
        .and_then(|row| row.first())
        .map(Value::display)
        .ok_or_else(|| plan_error("the server answered without a plan"))
}

fn plan_for(session: &mut dyn DbSession, body: &str, analyze: bool) -> Result<Plan, IdeError> {
    match session.kind() {
        DriverKind::PostgreSql => {
            let options = if analyze { ", ANALYZE, BUFFERS" } else { "" };
            let raw = first_text(session, &format!("EXPLAIN (FORMAT JSON{options}) {body}"))?;
            parse_postgres(&raw).map_err(plan_error)
        }
        DriverKind::MySql => {
            let analyze_word = if analyze { "ANALYZE " } else { "" };
            let mariadb = first_text(session, "SELECT VERSION()")
                .is_ok_and(|version| version.contains("MariaDB"));
            if mariadb {
                // ANALYZE runs the statement and reports what it did.
                let verb = if analyze { "ANALYZE" } else { "EXPLAIN" };
                let raw = first_text(session, &format!("{verb} FORMAT=JSON {body}"))?;
                return parse_mariadb_json(&raw).map_err(plan_error);
            }
            if session
                .execute(
                    "SET explain_json_format_version = 2",
                    &QueryOptions::default(),
                )
                .is_ok()
            {
                let raw = first_text(
                    session,
                    &format!("EXPLAIN {analyze_word}FORMAT=JSON {body}"),
                )?;
                if let Ok(plan) = parse_mysql_json(&raw) {
                    return Ok(plan);
                }
            }
            let tree = if analyze {
                format!("EXPLAIN ANALYZE {body}")
            } else {
                format!("EXPLAIN FORMAT=TREE {body}")
            };
            if let Ok(raw) = first_text(session, &tree) {
                if let Some(plan) = parse_mysql_tree(&raw) {
                    return Ok(plan);
                }
            }
            if analyze {
                if let Some(found) =
                    phpide_sql::analysis::rows_select(body, phpide_sql::Dialect::MySql)
                {
                    return mysql_write_plan(session, body, &found);
                }
            }
            let (columns, rows) = rows_of(session, &format!("EXPLAIN {body}"))?;
            let mut plan = table_plan(&columns, &rows);
            if analyze {
                plan.note = Some(
                    "The server cannot analyze this statement: estimated plan, nothing ran".into(),
                );
            }
            Ok(plan)
        }
        DriverKind::SqlServer => sqlserver_plan(session, body, analyze),
        DriverKind::ClickHouse => clickhouse_plan(session, body, analyze),
        DriverKind::Oracle => oracle_plan(session, body, analyze),
        DriverKind::Redis | DriverKind::MongoDb => {
            Err(plan_error("this database has no SQL plans".to_string()))
        }
        DriverKind::Sqlite | DriverKind::Fake => {
            let (_, rows) = rows_of(session, &format!("EXPLAIN QUERY PLAN {body}"))?;
            let mut plan = sqlite_plan(&rows);
            if analyze {
                // SQLite has no EXPLAIN ANALYZE: the statement's own time.
                let started = std::time::Instant::now();
                let result = session.execute(body, &QueryOptions::default())?;
                let elapsed = started.elapsed().as_secs_f64() * 1000.0;
                plan.analyzed = true;
                plan.execution_ms = Some(elapsed);
                plan.root.actual_rows = Some(match result {
                    ExecResult::Rows { rows, .. } => rows.len() as f64,
                    ExecResult::Affected { count, .. } => count as f64,
                });
            }
            Ok(plan)
        }
    }
}

/// MySQL analyzes no single-table `UPDATE` or `DELETE` (L-09): the
/// `SELECT` that finds its rows is analyzed, and the statement itself runs
/// (the caller rolls it back) for its rows and time, when its table can
/// undo it.
fn mysql_write_plan(
    session: &mut dyn DbSession,
    body: &str,
    found: &phpide_sql::analysis::RowsSelect,
) -> Result<Plan, IdeError> {
    let select = &found.select;
    let json = first_text(session, &format!("EXPLAIN ANALYZE FORMAT=JSON {select}"))
        .ok()
        .and_then(|raw| parse_mysql_json(&raw).ok());
    let rows = match json {
        Some(plan) => plan,
        None => parse_mysql_tree(&first_text(session, &format!("EXPLAIN ANALYZE {select}"))?)
            .ok_or_else(|| plan_error("the server answered without a plan"))?,
    };
    let literal = |text: &str| format!("'{}'", text.replace('\\', "\\\\").replace('\'', "''"));
    let schema = found
        .schema
        .as_deref()
        .map(literal)
        .unwrap_or_else(|| "DATABASE()".into());
    let engine = first_text(
        session,
        &format!(
            "SELECT ENGINE FROM information_schema.TABLES \
             WHERE TABLE_SCHEMA = {schema} AND TABLE_NAME = {}",
            literal(&found.table)
        ),
    )
    .unwrap_or_default();
    let mut root = PlanNode {
        operation: format!(
            "{} {}",
            if found.verb == "UPDATE" {
                "Update"
            } else {
                "Delete from"
            },
            found.table
        ),
        cost: rows.root.cost,
        rows: rows.root.rows,
        children: vec![rows.root],
        ..PlanNode::default()
    };
    let note = if engine.eq_ignore_ascii_case("InnoDB") {
        let started = std::time::Instant::now();
        let result = session.execute(body, &QueryOptions::default())?;
        root.time_ms = Some(started.elapsed().as_secs_f64() * 1000.0);
        root.loops = Some(1.0);
        root.actual_rows = Some(match result {
            ExecResult::Affected { count, .. } => count as f64,
            ExecResult::Rows { rows, .. } => rows.len() as f64,
        });
        "MySQL does not analyze a single-table UPDATE or DELETE: below, the SELECT \
                that finds its rows; on top, the statement's own rows and time (it ran and \
                was rolled back)"
            .to_string()
    } else {
        format!(
            "MySQL does not analyze a single-table UPDATE or DELETE: the SELECT that finds \
             its rows ran; the statement did not, since its table ({}) cannot undo it",
            if engine.is_empty() {
                "engine unknown"
            } else {
                &engine
            }
        )
    };
    Ok(Plan {
        analyzed: true,
        execution_ms: root.time_ms.or(rows.execution_ms),
        root,
        planning_ms: None,
        raw: rows.raw,
        note: Some(note),
    })
}

// ---------------------------------------------------------------------------
// SQL Server: the XML showplan.

/// The result set SQL Server sends a showplan in.
pub const SQLSERVER_SHOWPLAN_COLUMN: &str = "Microsoft SQL Server 2005 XML Showplan";

/// SQL Server: `SHOWPLAN_XML` (estimated, nothing runs) or `STATISTICS XML`
/// (the statement runs; actual rows, executions and times). Each `SET` must
/// be a batch of its own.
fn sqlserver_plan(
    session: &mut dyn DbSession,
    body: &str,
    analyze: bool,
) -> Result<Plan, IdeError> {
    let option = if analyze {
        "STATISTICS XML"
    } else {
        "SHOWPLAN_XML"
    };
    session.execute(&format!("SET {option} ON"), &QueryOptions::default())?;
    let result = rows_of(session, body);
    let off = session.execute(&format!("SET {option} OFF"), &QueryOptions::default());
    let (columns, rows) = result?;
    off?;
    if columns.first().map(String::as_str) != Some(SQLSERVER_SHOWPLAN_COLUMN) {
        return Err(plan_error("the server answered without a plan"));
    }
    let raw = rows
        .first()
        .and_then(|row| row.first())
        .map(Value::display)
        .ok_or_else(|| plan_error("the server answered without a plan"))?;
    parse_sqlserver(&raw).map_err(plan_error)
}

fn attribute(node: roxmltree::Node<'_, '_>, name: &str) -> Option<f64> {
    node.attribute(name)
        .and_then(|value| value.trim().parse().ok())
}

/// The `RelOp`s right under `node` (inside its operator element).
fn child_operators<'a, 'input>(
    node: roxmltree::Node<'a, 'input>,
    out: &mut Vec<roxmltree::Node<'a, 'input>>,
) {
    for child in node.children().filter(roxmltree::Node::is_element) {
        if child.tag_name().name() == "RelOp" {
            out.push(child);
        } else {
            child_operators(child, out);
        }
    }
}

/// The first element called `name` under `node`, not inside another `RelOp`.
fn own_element<'a, 'input>(
    node: roxmltree::Node<'a, 'input>,
    name: &str,
) -> Option<roxmltree::Node<'a, 'input>> {
    for child in node.children().filter(roxmltree::Node::is_element) {
        if child.tag_name().name() == "RelOp" {
            continue;
        }
        if child.tag_name().name() == name {
            return Some(child);
        }
        if let Some(found) = own_element(child, name) {
            return Some(found);
        }
    }
    None
}

fn sqlserver_node(op: roxmltree::Node<'_, '_>) -> PlanNode {
    let physical = op.attribute("PhysicalOp").unwrap_or("Operator");
    let logical = op.attribute("LogicalOp").unwrap_or(physical);
    let mut operation = if logical != physical {
        format!("{physical} ({logical})")
    } else {
        physical.to_string()
    };
    let mut details = Vec::new();
    if let Some(object) = own_element(op, "Object") {
        let name: Vec<&str> = ["Schema", "Table", "Index"]
            .iter()
            .filter_map(|part| object.attribute(*part))
            .collect();
        if !name.is_empty() {
            operation.push_str(&format!(" on {}", name.join(".")));
        }
    }
    for (label, element) in [
        ("Seek", "SeekPredicates"),
        ("Predicate", "Predicate"),
        ("Order by", "OrderBy"),
        ("Group by", "GroupBy"),
    ] {
        if let Some(scalar) = own_element(op, element).and_then(|found| {
            found
                .descendants()
                .find(|node| node.attribute("ScalarString").is_some())
        }) {
            details.push((
                label.to_string(),
                scalar
                    .attribute("ScalarString")
                    .unwrap_or_default()
                    .to_string(),
            ));
        }
    }
    if let Some(warnings) = own_element(op, "Warnings") {
        let kinds: Vec<&str> = warnings
            .children()
            .filter(roxmltree::Node::is_element)
            .map(|node| node.tag_name().name())
            .collect();
        if !kinds.is_empty() {
            details.push(("Warnings".into(), kinds.join(", ")));
        }
    }
    let mut node = PlanNode {
        operation,
        details,
        cost: attribute(op, "EstimatedTotalSubtreeCost"),
        rows: attribute(op, "EstimateRows"),
        ..PlanNode::default()
    };
    if let Some(runtime) = own_element(op, "RunTimeInformation") {
        let threads: Vec<roxmltree::Node> = runtime
            .children()
            .filter(|child| child.tag_name().name() == "RunTimeCountersPerThread")
            .collect();
        node.actual_rows = Some(
            threads
                .iter()
                .filter_map(|t| attribute(*t, "ActualRows"))
                .sum(),
        );
        node.loops = Some(
            threads
                .iter()
                .filter_map(|t| attribute(*t, "ActualExecutions"))
                .sum(),
        );
        node.time_ms = threads
            .iter()
            .filter_map(|t| attribute(*t, "ActualElapsedms"))
            .reduce(f64::max);
    }
    let mut children = Vec::new();
    child_operators(op, &mut children);
    node.children = children.into_iter().map(sqlserver_node).collect();
    node
}

/// A SQL Server XML showplan as a tree: the statement, then its operators.
pub fn parse_sqlserver(raw: &str) -> Result<Plan, String> {
    let document = roxmltree::Document::parse(raw).map_err(|error| error.to_string())?;
    let statement = document
        .descendants()
        .find(|node| {
            node.tag_name().name().starts_with("Stmt")
                && node
                    .children()
                    .any(|child| child.tag_name().name() == "QueryPlan")
        })
        .ok_or("the plan has no statement with a query plan")?;
    let query = statement
        .children()
        .find(|child| child.tag_name().name() == "QueryPlan")
        .ok_or("the plan has no query plan")?;
    let mut operators = Vec::new();
    child_operators(query, &mut operators);
    let children: Vec<PlanNode> = operators.into_iter().map(sqlserver_node).collect();
    let analyzed = statement
        .descendants()
        .any(|node| node.tag_name().name() == "RunTimeInformation");
    let times = query
        .children()
        .find(|child| child.tag_name().name() == "QueryTimeStats");
    let root = PlanNode {
        operation: statement
            .attribute("StatementType")
            .unwrap_or("Statement")
            .to_string(),
        cost: attribute(statement, "StatementSubTreeCost"),
        rows: attribute(statement, "StatementEstRows"),
        actual_rows: children.first().and_then(|child| child.actual_rows),
        time_ms: times
            .and_then(|times| attribute(times, "ElapsedTime"))
            .or_else(|| children.first().and_then(|child| child.time_ms)),
        children,
        ..PlanNode::default()
    };
    Ok(Plan {
        root,
        analyzed,
        planning_ms: attribute(query, "CompileTime"),
        execution_ms: times.and_then(|times| attribute(times, "ElapsedTime")),
        raw: raw.to_string(),
        note: None,
    })
}

// ---------------------------------------------------------------------------
// ClickHouse: `EXPLAIN json = 1` gives the steps of the plan with the
// indexes each read uses; no costs, and no times per step.

fn clickhouse_node(node: &Json) -> PlanNode {
    let mut operation = node["Node Type"].as_str().unwrap_or("?").to_string();
    if let Some(description) = node["Description"].as_str().filter(|text| !text.is_empty()) {
        operation.push_str(&format!(" ({description})"));
    }
    let details = node["Indexes"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|index| {
            let mut parts = Vec::new();
            if let Some(name) = index["Name"].as_str() {
                parts.push(name.to_string());
            }
            if let Some(keys) = text(&index["Keys"]) {
                parts.push(format!("keys {keys}"));
            }
            if let Some(condition) = index["Condition"].as_str() {
                parts.push(format!("condition {condition}"));
            }
            for (label, selected, initial) in [
                ("parts", "Selected Parts", "Initial Parts"),
                ("granules", "Selected Granules", "Initial Granules"),
            ] {
                if let (Some(selected), Some(initial)) =
                    (number(&index[selected]), number(&index[initial]))
                {
                    parts.push(format!("{label} {selected}/{initial}"));
                }
            }
            (
                index["Type"].as_str().unwrap_or("Index").to_string(),
                parts.join("; "),
            )
        })
        .collect();
    PlanNode {
        operation,
        details,
        children: node["Plans"]
            .as_array()
            .map(|plans| plans.iter().map(clickhouse_node).collect())
            .unwrap_or_default(),
        ..PlanNode::default()
    }
}

/// ClickHouse's `EXPLAIN json = 1` answer.
pub fn parse_clickhouse(raw: &str) -> Result<Plan, String> {
    let json: Json = serde_json::from_str(raw).map_err(|e| e.to_string())?;
    let top = json.get(0).unwrap_or(&json);
    let plan = top.get("Plan").ok_or("no plan in the answer")?;
    Ok(Plan {
        root: clickhouse_node(plan),
        raw: raw.to_string(),
        ..Plan::default()
    })
}

/// One step of a ClickHouse query as `system.processors_profile_log`
/// tells it: its name and description (the plan node's), its own time
/// (µs, every processor) and the rows it gave on.
#[derive(Debug, Clone, PartialEq)]
pub struct ClickHouseStep {
    pub step: u64,
    pub name: String,
    pub description: String,
    pub own_us: f64,
    pub rows: f64,
}

/// The steps from the processors' rows: `plan_step`, `plan_step_name`,
/// `plan_step_description`, `id`, `parent_ids` (`[1,2]`), `elapsed_us`,
/// `output_rows`. A step's rows are those of its processors that hand them
/// to another step's.
pub fn clickhouse_steps(rows: &[Vec<Value>]) -> Vec<ClickHouseStep> {
    let number = |value: Option<&Value>| value_number(value).unwrap_or(0.0);
    let ids = |value: Option<&Value>| -> Vec<String> {
        value
            .map(Value::display)
            .unwrap_or_default()
            .trim_matches(['[', ']'])
            .split(',')
            .map(|id| id.trim().to_string())
            .filter(|id| !id.is_empty())
            .collect()
    };
    let step_of: std::collections::HashMap<String, u64> = rows
        .iter()
        .map(|row| {
            (
                row.get(3).map(Value::display).unwrap_or_default(),
                number(row.first()) as u64,
            )
        })
        .collect();
    let mut steps: Vec<ClickHouseStep> = Vec::new();
    for row in rows {
        let step = number(row.first()) as u64;
        if step == 0 {
            continue;
        }
        let leaves_the_step = ids(row.get(4))
            .iter()
            .all(|parent| step_of.get(parent) != Some(&step));
        let index = match steps.iter().position(|known| known.step == step) {
            Some(index) => index,
            None => {
                steps.push(ClickHouseStep {
                    step,
                    name: row.get(1).map(Value::display).unwrap_or_default(),
                    description: row.get(2).map(Value::display).unwrap_or_default(),
                    own_us: 0.0,
                    rows: 0.0,
                });
                steps.len() - 1
            }
        };
        steps[index].own_us += number(row.get(5));
        if leaves_the_step {
            steps[index].rows += number(row.get(6));
        }
    }
    steps
}

/// Puts the steps' times and rows on the plan's nodes (by name and
/// description, in order); each node's time is its own and its children's.
/// Whether every node found its step.
pub fn apply_clickhouse_steps(root: &mut PlanNode, steps: &[ClickHouseStep]) -> bool {
    let mut used = vec![false; steps.len()];
    fn walk(node: &mut PlanNode, steps: &[ClickHouseStep], used: &mut [bool]) -> bool {
        let mut all = true;
        for child in &mut node.children {
            all &= walk(child, steps, used);
        }
        let found = steps.iter().enumerate().position(|(index, step)| {
            !used[index] && {
                let operation = if step.description.is_empty() {
                    step.name.clone()
                } else {
                    format!("{} ({})", step.name, step.description)
                };
                operation == node.operation
            }
        });
        let own = match found {
            Some(index) => {
                used[index] = true;
                node.actual_rows = Some(steps[index].rows);
                node.loops = Some(1.0);
                steps[index].own_us / 1000.0
            }
            None => {
                all = false;
                0.0
            }
        };
        let below: f64 = node.children.iter().filter_map(|child| child.time_ms).sum();
        node.time_ms = Some(own + below);
        all
    }
    walk(root, steps, &mut used)
}

/// With `analyze` a statement that only reads runs; the time and rows of
/// each step come from `system.processors_profile_log` (needs
/// `SYSTEM FLUSH LOGS` and the system logs; without them, the whole
/// query's time). Anything else is not run, as there is no transaction to
/// undo it.
fn clickhouse_plan(
    session: &mut dyn DbSession,
    body: &str,
    analyze: bool,
) -> Result<Plan, IdeError> {
    let raw = first_text(
        session,
        &format!("EXPLAIN json = 1, description = 1, indexes = 1 {body}"),
    )?;
    let mut plan = parse_clickhouse(&raw).map_err(plan_error)?;
    if !analyze {
        return Ok(plan);
    }
    if !phpide_sql::analysis::is_read_only(body, phpide_sql::Dialect::ClickHouse) {
        plan.note = Some(
            "ClickHouse has no transaction to undo this statement: estimated plan, nothing ran"
                .into(),
        );
        return Ok(plan);
    }
    let marker = format!(
        "phpide-analyze-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|time| time.as_nanos())
            .unwrap_or_default()
    );
    let plain = QueryOptions::default();
    let profiled = session
        .execute("SET log_processors_profiles = 1", &plain)
        .is_ok();
    let started = std::time::Instant::now();
    let result = session.execute(&format!("/* {marker} */ {body}"), &plain);
    let elapsed = started.elapsed().as_secs_f64() * 1000.0;
    if profiled {
        let _ = session.execute("SET log_processors_profiles = 0", &plain);
    }
    let result = result?;
    plan.analyzed = true;
    plan.execution_ms = Some(elapsed);
    let whole_rows = match result {
        ExecResult::Rows { rows, .. } => rows.len() as f64,
        ExecResult::Affected { count, .. } => count as f64,
    };
    let steps = profiled
        .then(|| -> Result<Vec<ClickHouseStep>, IdeError> {
            session.execute("SYSTEM FLUSH LOGS", &plain)?;
            let id = first_text(
                session,
                &format!(
                    "SELECT query_id FROM system.query_log WHERE type = 'QueryFinish' \
                     AND query LIKE '%{marker}%' AND query NOT LIKE '%system.query_log%' \
                     ORDER BY event_time_microseconds DESC LIMIT 1"
                ),
            )?;
            let (_, rows) = rows_of(
                session,
                &format!(
                    "SELECT plan_step, plan_step_name, plan_step_description, id, parent_ids, \
                     elapsed_us, output_rows FROM system.processors_profile_log \
                     WHERE query_id = '{}'",
                    id.replace('\'', "")
                ),
            )?;
            Ok(clickhouse_steps(&rows))
        })
        .and_then(Result::ok)
        .filter(|steps| !steps.is_empty());
    match steps {
        Some(steps) => {
            if !apply_clickhouse_steps(&mut plan.root, &steps) {
                plan.note =
                    Some("Some steps have no times: the server ran them under another name".into());
            }
        }
        None => {
            plan.root.actual_rows = Some(whole_rows);
            plan.note = Some(
                "No times per step: they come from system.processors_profile_log, which needs \
                 SYSTEM FLUSH LOGS and the system logs; the time is the whole query's"
                    .into(),
            );
        }
    }
    Ok(plan)
}

// ---------------------------------------------------------------------------
// Oracle: EXPLAIN PLAN into PLAN_TABLE gives the estimated plan. Analyzed,
// the statement runs with STATISTICS_LEVEL = ALL and the actual rows and
// times of each step come from V$SQL_PLAN_STATISTICS_ALL, which needs read
// access to the V$ views (SELECT_CATALOG_ROLE); without it, the whole
// statement's time.

/// The columns of a step, in PLAN_TABLE and V$SQL_PLAN_STATISTICS_ALL.
const ORACLE_STEP: &str = "id, parent_id, operation, options, object_name, cost, cardinality, \
                           bytes, access_predicates, filter_predicates";

fn value_number(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Int(number) => Some(*number as f64),
        Value::Float(number) => Some(*number),
        Value::Decimal(text) | Value::Text(text) => text.trim().parse().ok(),
        _ => None,
    }
}

fn value_text(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::Null => None,
        value => Some(value.display()).filter(|text| !text.trim().is_empty()),
    }
}

/// The steps as a tree: `ORACLE_STEP`, then (analyzed) last_starts,
/// last_output_rows and last_elapsed_time (µs).
fn oracle_tree(rows: &[Vec<Value>], analyzed: bool) -> Option<PlanNode> {
    let steps: Vec<(i64, Option<i64>, PlanNode)> = rows
        .iter()
        .map(|row| {
            let text = |index: usize| value_text(row.get(index));
            let mut operation = [text(2), text(3)]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" ");
            if let Some(object) = text(4) {
                operation.push_str(&format!(" on {object}"));
            }
            let mut details: Vec<(String, String)> = [("Access", 8), ("Filter", 9)]
                .into_iter()
                .filter_map(|(label, index)| Some((label.to_string(), text(index)?)))
                .collect();
            if let Some(bytes) = value_number(row.get(7)) {
                details.push(("Bytes".into(), bytes.to_string()));
            }
            let mut node = PlanNode {
                operation,
                details,
                cost: value_number(row.get(5)),
                rows: value_number(row.get(6)),
                ..PlanNode::default()
            };
            if analyzed {
                node.loops = value_number(row.get(10));
                node.actual_rows = value_number(row.get(11));
                node.time_ms = value_number(row.get(12)).map(|micros| micros / 1000.0);
            }
            let id = value_number(row.first()).unwrap_or(0.0) as i64;
            (
                id,
                value_number(row.get(1)).map(|parent| parent as i64),
                node,
            )
        })
        .collect();
    fn build(steps: &[(i64, Option<i64>, PlanNode)], at: usize) -> PlanNode {
        let (id, _, node) = &steps[at];
        let mut node = node.clone();
        node.children = steps
            .iter()
            .enumerate()
            .filter(|(_, (_, parent, _))| *parent == Some(*id))
            .map(|(index, _)| build(steps, index))
            .collect();
        node
    }
    let root = steps.iter().position(|(_, parent, _)| parent.is_none())?;
    Some(build(&steps, root))
}

/// The lines of a `DBMS_XPLAN` table function.
fn xplan(session: &mut dyn DbSession, call: &str) -> Option<String> {
    let (_, rows) = rows_of(
        session,
        &format!("SELECT plan_table_output FROM TABLE({call})"),
    )
    .ok()?;
    Some(
        rows.iter()
            .filter_map(|row| row.first().map(Value::display))
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

fn oracle_plan(session: &mut dyn DbSession, body: &str, analyze: bool) -> Result<Plan, IdeError> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let id = format!(
        "phpide-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    session.execute(
        &format!("EXPLAIN PLAN SET STATEMENT_ID = '{id}' FOR {body}"),
        &QueryOptions::default(),
    )?;
    let steps = rows_of(
        session,
        &format!("SELECT {ORACLE_STEP} FROM plan_table WHERE statement_id = '{id}' ORDER BY id"),
    );
    let raw = xplan(
        session,
        &format!("DBMS_XPLAN.DISPLAY('PLAN_TABLE', '{id}', 'TYPICAL')"),
    );
    let _ = session.execute(
        &format!("DELETE FROM plan_table WHERE statement_id = '{id}'"),
        &QueryOptions::default(),
    );
    let (_, steps) = steps?;
    let mut plan = Plan {
        root: oracle_tree(&steps, false)
            .ok_or_else(|| plan_error("the server answered without a plan"))?,
        raw: raw.unwrap_or_default(),
        ..Plan::default()
    };
    if !analyze {
        return Ok(plan);
    }
    let _ = session.execute(
        "ALTER SESSION SET STATISTICS_LEVEL = ALL",
        &QueryOptions::default(),
    );
    let started = std::time::Instant::now();
    let result = session.execute(body, &QueryOptions::default());
    let elapsed = started.elapsed().as_secs_f64() * 1000.0;
    // The statement just run is the session's previous one.
    let cursor = rows_of(
        session,
        "SELECT prev_sql_id, prev_child_number FROM v$session \
         WHERE sid = SYS_CONTEXT('USERENV', 'SID')",
    );
    let _ = session.execute(
        "ALTER SESSION SET STATISTICS_LEVEL = TYPICAL",
        &QueryOptions::default(),
    );
    let result = result?;
    plan.analyzed = true;
    plan.execution_ms = Some(elapsed);
    let actual = cursor
        .ok()
        .and_then(|(_, rows)| {
            let row = rows.first()?;
            Some((value_text(row.first())?, value_number(row.get(1))? as i64))
        })
        .and_then(|(sql_id, child)| {
            let sql_id = sql_id.replace('\'', "");
            let (_, steps) = rows_of(
                session,
                &format!(
                    "SELECT {ORACLE_STEP}, last_starts, last_output_rows, last_elapsed_time \
                     FROM v$sql_plan_statistics_all \
                     WHERE sql_id = '{sql_id}' AND child_number = {child} ORDER BY id"
                ),
            )
            .ok()?;
            let root = oracle_tree(&steps, true)?;
            let raw = xplan(
                session,
                &format!("DBMS_XPLAN.DISPLAY_CURSOR('{sql_id}', {child}, 'ALLSTATS LAST')"),
            );
            Some((root, raw))
        });
    match actual {
        Some((root, raw)) => {
            plan.root = root;
            if let Some(raw) = raw {
                plan.raw = raw;
            }
        }
        None => {
            plan.root.actual_rows = Some(match result {
                ExecResult::Rows { rows, .. } => rows.len() as f64,
                ExecResult::Affected { count, .. } => count as f64,
            });
            plan.note = Some(
                "The rows and times of each step need read access to V$SESSION and \
                 V$SQL_PLAN_STATISTICS_ALL (SELECT_CATALOG_ROLE): the time is the whole \
                 statement's"
                    .into(),
            );
        }
    }
    Ok(plan)
}

/// The plan of `sql`. With `analyze` the statement runs, inside a
/// transaction (or a savepoint) that is rolled back.
pub fn explain(session: &mut dyn DbSession, sql: &str, analyze: bool) -> Result<Plan, IdeError> {
    let body = sql.trim().trim_end_matches(';').trim_end();
    // ClickHouse has no transactions: it analyzes only what reads
    // (clickhouse_plan).
    if !analyze || session.kind() == DriverKind::ClickHouse {
        return plan_for(session, body, analyze);
    }
    let own = !session.in_transaction();
    let Some(savepoint) = session.kind().savepoint("phpide_explain") else {
        return plan_for(session, body, analyze);
    };
    let (save, back, release) = (
        savepoint.set.as_str(),
        savepoint.back.as_str(),
        savepoint.release.as_deref(),
    );
    if own {
        session.begin()?;
    } else {
        session.execute(save, &QueryOptions::default())?;
    }
    let result = plan_for(session, body, true);
    let undone = if own {
        session.rollback()
    } else {
        session
            .execute(back, &QueryOptions::default())
            .and_then(|_| match release {
                Some(release) => session.execute(release, &QueryOptions::default()),
                None => Ok(ExecResult::Affected {
                    count: 0,
                    message: String::new(),
                }),
            })
            .map(|_| ())
    };
    let plan = result?;
    undone?;
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;

    const POSTGRES: &str = r#"[{"Plan": {"Node Type": "Sort", "Startup Cost": 17.26, "Total Cost": 17.38,
        "Plan Rows": 50, "Actual Total Time": 0.591, "Actual Rows": 50, "Actual Loops": 1,
        "Sort Key": ["(sum(o.total)) DESC"], "Sort Method": "quicksort",
        "Plans": [{"Node Type": "Hash Join", "Join Type": "Inner", "Total Cost": 12.77, "Plan Rows": 490,
          "Actual Total Time": 0.304, "Actual Rows": 490, "Actual Loops": 1, "Hash Cond": "(o.cid = c.id)",
          "Plans": [
            {"Node Type": "Seq Scan", "Relation Name": "px_o", "Alias": "o", "Total Cost": 9.25,
             "Plan Rows": 490, "Actual Total Time": 0.153, "Actual Rows": 490, "Actual Loops": 1,
             "Filter": "(total > '10'::numeric)", "Rows Removed by Filter": 10},
            {"Node Type": "Index Scan", "Index Name": "px_c_pkey", "Relation Name": "px_c", "Alias": "c",
             "Total Cost": 0.3, "Plan Rows": 1, "Actual Total Time": 0.001, "Actual Rows": 1, "Actual Loops": 490}]}]},
        "Planning Time": 1.012, "Execution Time": 0.7}]"#;

    #[test]
    fn oracle_steps_become_trees() {
        let int = |n: i64| Value::Int(n);
        let text = |t: &str| Value::Text(t.into());
        let step = |id: i64, parent: Option<i64>, operation: &str, options: &str, object: &str| {
            vec![
                int(id),
                parent.map_or(Value::Null, int),
                text(operation),
                if options.is_empty() {
                    Value::Null
                } else {
                    text(options)
                },
                if object.is_empty() {
                    Value::Null
                } else {
                    text(object)
                },
                int(10 - id),
                int(100),
                int(4000),
                if id == 2 {
                    text("\"I\".\"ORDER_ID\"=\"O\".\"ID\"")
                } else {
                    Value::Null
                },
                Value::Null,
                int(1),
                int(50),
                Value::Decimal(format!("{}", 1000 * (4 - id))),
            ]
        };
        let rows = vec![
            step(0, None, "SELECT STATEMENT", "", ""),
            step(1, Some(0), "HASH", "GROUP BY", ""),
            step(2, Some(1), "HASH JOIN", "", ""),
            step(3, Some(2), "TABLE ACCESS", "FULL", "PX_ORDERS"),
        ];
        let root = oracle_tree(&rows, true).unwrap();
        let nodes: Vec<(usize, &str)> = root
            .walk()
            .into_iter()
            .map(|(depth, node)| (depth, node.operation.as_str()))
            .collect();
        assert_eq!(
            nodes,
            [
                (0, "SELECT STATEMENT"),
                (1, "HASH GROUP BY"),
                (2, "HASH JOIN"),
                (3, "TABLE ACCESS FULL on PX_ORDERS"),
            ]
        );
        let join = &root.children[0].children[0];
        assert_eq!(join.details[0].0, "Access");
        assert_eq!((join.cost, join.rows), (Some(8.0), Some(100.0)));
        assert_eq!(join.time_ms, Some(2.0));
        assert_eq!(join.actual_rows, Some(50.0));
    }

    #[test]
    fn clickhouse_steps_put_times_on_the_plan() {
        let raw = r#"[{"Plan": {"Node Type": "Expression", "Description": "Project names",
          "Plans": [{"Node Type": "Aggregating", "Plans": [{"Node Type": "ReadFromMergeTree",
            "Description": "default.pp"}]}]}}]"#;
        let mut plan = parse_clickhouse(raw).unwrap();
        let row = |step: i64,
                   name: &str,
                   description: &str,
                   id: &str,
                   parents: &str,
                   us: i64,
                   rows: i64| {
            vec![
                Value::Int(step),
                Value::Text(name.into()),
                Value::Text(description.into()),
                Value::Text(id.into()),
                Value::Text(parents.into()),
                Value::Int(us),
                Value::Int(rows),
            ]
        };
        let steps = clickhouse_steps(&[
            row(0, "", "", "1", "[]", 5, 7),
            row(30, "Expression", "Project names", "2", "[1]", 2000, 7),
            row(20, "Aggregating", "", "3", "[4]", 3000, 99),
            row(20, "Aggregating", "", "4", "[2]", 1000, 7),
            row(
                10,
                "ReadFromMergeTree",
                "default.pp",
                "5",
                "[3]",
                4000,
                100000,
            ),
        ]);
        assert_eq!(steps.len(), 3);
        assert!(apply_clickhouse_steps(&mut plan.root, &steps));
        let read = &plan.root.children[0].children[0];
        assert_eq!(
            (read.time_ms, read.actual_rows),
            (Some(4.0), Some(100000.0))
        );
        let aggregate = &plan.root.children[0];
        // Its own 4 ms and the read's; its rows are those leaving the step.
        assert_eq!(
            (aggregate.time_ms, aggregate.actual_rows),
            (Some(8.0), Some(7.0))
        );
        assert_eq!(plan.root.time_ms, Some(10.0));
    }

    #[test]
    fn clickhouse_plans_become_trees() {
        let raw = r#"[{"Plan": {"Node Type": "Expression", "Description": "(Project names + Projection)",
          "Plans": [{"Node Type": "Aggregating", "Plans": [{"Node Type": "ReadFromMergeTree",
            "Description": "phpide.events", "Indexes": [
              {"Type": "PrimaryKey", "Keys": ["toDate(at)", "id"], "Condition": "true",
               "Initial Parts": 2, "Selected Parts": 2, "Initial Granules": 9, "Selected Granules": 4},
              {"Type": "Skip", "Name": "kind_idx", "Description": "set GRANULARITY 4",
               "Initial Parts": 2, "Selected Parts": 1, "Initial Granules": 4, "Selected Granules": 1}]}]}]}}]"#;
        let plan = parse_clickhouse(raw).unwrap();
        assert!(!plan.analyzed);
        let nodes: Vec<(usize, &str)> = plan
            .root
            .walk()
            .into_iter()
            .map(|(depth, node)| (depth, node.operation.as_str()))
            .collect();
        assert_eq!(
            nodes,
            [
                (0, "Expression ((Project names + Projection))"),
                (1, "Aggregating"),
                (2, "ReadFromMergeTree (phpide.events)"),
            ]
        );
        let read = &plan.root.children[0].children[0];
        assert_eq!(
            read.details,
            [
                (
                    "PrimaryKey".to_string(),
                    "keys toDate(at), id; condition true; parts 2/2; granules 4/9".to_string()
                ),
                (
                    "Skip".to_string(),
                    "kind_idx; parts 1/2; granules 1/4".to_string()
                ),
            ]
        );
    }

    #[test]
    fn postgres_plans_become_trees() {
        let plan = parse_postgres(POSTGRES).unwrap();
        assert!(plan.analyzed);
        assert_eq!(
            (plan.planning_ms, plan.execution_ms),
            (Some(1.012), Some(0.7))
        );
        let nodes: Vec<(usize, &str)> = plan
            .root
            .walk()
            .into_iter()
            .map(|(depth, node)| (depth, node.operation.as_str()))
            .collect();
        assert_eq!(
            nodes,
            [
                (0, "Sort"),
                (1, "Hash Join"),
                (2, "Seq Scan on px_o o"),
                (2, "Index Scan using px_c_pkey on px_c c"),
            ]
        );
        let scan = &plan.root.children[0].children[0];
        assert!(scan
            .details
            .contains(&("Filter".into(), "(total > '10'::numeric)".into())));
        // Loops multiply the time: 0.001 ms × 490.
        let lookup = &plan.root.children[0].children[1];
        assert!((lookup.time_ms.unwrap() - 0.49).abs() < 1e-9);
        // The Sort itself took 0.591 - 0.304 ms.
        assert!((plan.root.own(true).unwrap() - 0.287).abs() < 1e-9);
        assert_eq!(plan.hot_spots(1), [3], "the 490 index lookups weigh most");
        let shares: f64 = plan.shares().iter().sum();
        assert!((shares - 1.0).abs() < 1e-9);
    }

    #[test]
    fn mysql_tree_text_and_json() {
        let text = "-> Sort: `sum(o.total)` DESC  (actual time=2.13..2.14 rows=50 loops=1)\n    \
                    -> Nested loop inner join  (cost=109 rows=167) (actual time=0.0897..1.31 rows=490 loops=1)\n        \
                    -> Table scan on o  (cost=50.8 rows=500) (actual time=0.0658..0.191 rows=500 loops=1)\n        \
                    -> Single-row index lookup on c using PRIMARY (id=o.cid)  (cost=0.251 rows=1) (actual time=0.00153..0.00158 rows=1 loops=490)\n";
        let plan = parse_mysql_tree(text).unwrap();
        let nodes: Vec<(usize, &str, Option<f64>)> = plan
            .root
            .walk()
            .into_iter()
            .map(|(depth, node)| (depth, node.operation.as_str(), node.rows))
            .collect();
        assert_eq!(
            nodes,
            [
                (0, "Sort: `sum(o.total)` DESC", None),
                (1, "Nested loop inner join", Some(167.0)),
                (2, "Table scan on o", Some(500.0)),
                (
                    2,
                    "Single-row index lookup on c using PRIMARY (id=o.cid)",
                    Some(1.0)
                ),
            ]
        );
        assert_eq!(plan.root.children[0].cost, Some(109.0));
        assert!(
            (plan.root.children[0].children[1].time_ms.unwrap() - 0.00158 * 490.0).abs() < 1e-9
        );

        let json = r#"{"query": "select 1", "operation": "Nested loop inner join", "estimated_total_cost": 109.07,
            "estimated_rows": 166.6, "inputs": [
              {"operation": "Table scan on o", "table_name": "px_o", "estimated_total_cost": 50.75, "estimated_rows": 500.0},
              {"operation": "Single-row index lookup on c using PRIMARY (id=o.cid)", "index_name": "PRIMARY",
               "estimated_total_cost": 0.25, "estimated_rows": 1.0}]}"#;
        let plan = parse_mysql_json(json).unwrap();
        assert!(!plan.analyzed);
        assert_eq!(plan.root.children.len(), 2);
        assert_eq!(
            plan.root.children[0].details,
            [("Table".to_string(), "px_o".to_string())]
        );
        assert_eq!(
            plan.hot_spots(2),
            [0, 1],
            "the join's own cost, then the scan"
        );
    }

    /// MariaDB 11.4 `EXPLAIN`/`ANALYZE FORMAT=JSON` of a sorted, grouped
    /// join, a union with a materialized subquery, and a DELETE.
    const MARIADB_ANALYZE: &str = r#"{"query_optimization": {"r_total_time_ms": 0.134},
      "query_block": {"select_id": 1, "cost": 0.5421036, "r_loops": 1, "r_total_time_ms": 0.888,
        "filesort": {"sort_key": "sum(o.total) desc", "r_loops": 1, "r_total_time_ms": 0.019,
          "temporary_table": {"nested_loop": [
            {"table": {"table_name": "o", "access_type": "ALL", "possible_keys": ["cid"], "loops": 1,
              "r_loops": 1, "rows": 500, "r_rows": 500, "cost": 0.0940644, "r_table_time_ms": 0.103,
              "r_other_time_ms": 0.061, "filtered": 100, "r_filtered": 89,
              "attached_condition": "o.total > 10 and o.cid is not null"}},
            {"table": {"table_name": "c", "access_type": "eq_ref", "possible_keys": ["PRIMARY"],
              "key": "PRIMARY", "ref": ["phpide.o.cid"], "loops": 500, "r_loops": 445, "rows": 1,
              "r_rows": 1, "cost": 0.4480392, "r_table_time_ms": 0.321, "r_other_time_ms": 0.367,
              "filtered": 100, "r_filtered": 100}}]}}}}"#;

    const MARIADB_UNION: &str = r#"{"query_block":{"union_result":{"table_name":"<union1,2>",
      "access_type":"ALL","query_specifications":[
        {"query_block":{"select_id":1,"cost":0.0028,"nested_loop":[{"table":{"table_name":"px_c",
          "access_type":"range","key":"PRIMARY","rows":2,"cost":0.0028,"filtered":100,
          "attached_condition":"px_c.`id` < 3"}}]}},
        {"query_block":{"select_id":2,"operation":"UNION","cost":0.378,"nested_loop":[
          {"table":{"table_name":"px_o","access_type":"index","key":"cid","rows":500,"cost":0.08,
            "filtered":100,"using_index":true}},
          {"table":{"table_name":"<subquery3>","access_type":"eq_ref","key":"distinct_key",
            "ref":["func"],"rows":1,"filtered":100,"materialized":{"unique":1,"query_block":{
              "select_id":3,"nested_loop":[{"table":{"table_name":"px_o","access_type":"ALL",
              "rows":500,"cost":0.094,"filtered":100,"attached_condition":"px_o.total = 7"}}]}}}}]}}]}}}"#;

    #[test]
    fn mariadb_json_plans_become_trees() {
        let plan = parse_mariadb_json(MARIADB_ANALYZE).unwrap();
        assert!(plan.analyzed);
        assert_eq!(plan.planning_ms, Some(0.134));
        let nodes: Vec<(usize, &str)> = plan
            .root
            .walk()
            .into_iter()
            .map(|(depth, node)| (depth, node.operation.as_str()))
            .collect();
        assert_eq!(
            nodes,
            [
                (0, "Select #1"),
                (1, "Sort"),
                (2, "Temporary table"),
                (3, "Nested loop"),
                (4, "Full scan on o"),
                (4, "Unique index lookup on c using PRIMARY"),
            ]
        );
        let scan = &plan.root.walk()[4].1;
        assert_eq!((scan.rows, scan.actual_rows), (Some(500.0), Some(500.0)));
        assert!(
            (scan.time_ms.unwrap() - 0.164).abs() < 1e-9,
            "table + other"
        );
        assert!(scan
            .details
            .contains(&("Filtered".to_string(), "100% (actual 89%)".to_string())));
        // The sort's own time plus what it read; the block's total as given.
        let sort = &plan.root.children[0];
        assert!((sort.time_ms.unwrap() - (0.019 + 0.164 + 0.688)).abs() < 1e-9);
        assert_eq!(plan.root.time_ms, Some(0.888));
        assert_eq!(plan.execution_ms, Some(0.888));
        assert_eq!(plan.root.cost, Some(0.5421036));
        assert_eq!(
            plan.hot_spots(1),
            [5],
            "the lookups into c took the most time"
        );

        let plan = parse_mariadb_json(MARIADB_UNION).unwrap();
        assert!(!plan.analyzed);
        let nodes: Vec<(usize, &str)> = plan
            .root
            .walk()
            .into_iter()
            .map(|(depth, node)| (depth, node.operation.as_str()))
            .collect();
        assert_eq!(
            nodes,
            [
                (0, "Query"),
                (1, "Union <union1,2>"),
                (2, "Select #1"),
                (3, "Range scan on px_c using PRIMARY"),
                (2, "UNION #2"),
                (3, "Nested loop"),
                (4, "Full index scan on px_o using cid"),
                (4, "Unique index lookup on <subquery3> using distinct_key"),
                (5, "Materialize"),
                (6, "Select #3"),
                (7, "Full scan on px_o"),
            ]
        );

        let delete = parse_mariadb_json(
            r#"{"query_block":{"select_id":1,"table":{"delete":1,"table_name":"px_o",
            "access_type":"ALL","rows":500,"attached_condition":"px_o.total = 3"}}}"#,
        )
        .unwrap();
        assert_eq!(
            delete.root.children[0].operation,
            "Delete: Full scan on px_o"
        );
        let none = parse_mariadb_json(
            r#"{"query_block":{"select_id":1,"table":{"message":"No tables used"}}}"#,
        )
        .unwrap();
        assert_eq!(none.root.children[0].operation, "No tables used");
    }

    /// Real servers: plans of a join, and EXPLAIN ANALYZE of a DELETE that
    /// leaves the rows where they were.
    #[test]
    fn real_servers_explain_and_analyze_without_changing_data() {
        let mut urls = vec!["sqlite://:memory:".to_string()];
        for variable in [
            "PHPIDE_TEST_POSTGRES_URL",
            "PHPIDE_TEST_MYSQL_URL",
            "PHPIDE_TEST_MARIADB_URL",
        ] {
            match std::env::var(variable) {
                Ok(url) => urls.push(url),
                Err(_) => eprintln!("BLOCKED: {variable} missing; plans not checked there"),
            }
        }
        for url in urls {
            let mut s = crate::drivers::remote::connect(&url).unwrap();
            let kind = s.kind();
            let run = |s: &mut Box<dyn DbSession>, sql: &str| {
                s.execute(sql, &QueryOptions::default())
                    .unwrap_or_else(|e| panic!("{url}: {sql}: {e:?}"));
            };
            run(&mut s, "DROP TABLE IF EXISTS plan_o");
            run(&mut s, "DROP TABLE IF EXISTS plan_c");
            run(
                &mut s,
                "CREATE TABLE plan_c (id INTEGER PRIMARY KEY, city VARCHAR(20))",
            );
            run(
                &mut s,
                "CREATE TABLE plan_o (id INTEGER PRIMARY KEY, cid INTEGER, total INTEGER, \
                 FOREIGN KEY (cid) REFERENCES plan_c(id))",
            );
            run(&mut s, "INSERT INTO plan_c VALUES (1, 'a'), (2, 'b')");
            run(
                &mut s,
                "INSERT INTO plan_o VALUES (1, 1, 10), (2, 2, 20), (3, 1, 30)",
            );
            let query = "SELECT c.city, sum(o.total) FROM plan_o o JOIN plan_c c ON c.id = o.cid GROUP BY c.city;";
            let plan = explain(&mut *s, query, false).unwrap_or_else(|e| panic!("{url}: {e:?}"));
            assert!(!plan.analyzed);
            assert!(plan.root.walk().len() >= 2, "{url}: {plan:#?}");
            assert!(
                plan.root
                    .walk()
                    .iter()
                    .any(|(_, n)| n.operation.contains("plan_o") || n.operation.contains(" o")),
                "{url}: {plan:#?}"
            );
            if kind != DriverKind::Sqlite {
                assert!(plan.root.cost.is_some(), "{url}: costs");
            }
            let analyzed = explain(&mut *s, query, true).unwrap_or_else(|e| panic!("{url}: {e:?}"));
            assert!(analyzed.analyzed, "{url}");
            // EXPLAIN ANALYZE of a write is rolled back.
            let delete = explain(&mut *s, "DELETE FROM plan_o WHERE total > 0", true)
                .unwrap_or_else(|e| panic!("{url}: {e:?}"));
            // MySQL: the SELECT that finds the rows, and the DELETE's own
            // rows on top (L-09).
            assert!(delete.analyzed, "{url}: {delete:#?}");
            let mysql = kind == DriverKind::MySql
                && !first_text(&mut *s, "SELECT VERSION()")
                    .unwrap()
                    .contains("MariaDB");
            if mysql {
                assert!(
                    delete
                        .note
                        .as_deref()
                        .is_some_and(|note| note.contains("single-table")),
                    "{url}: {delete:#?}"
                );
                assert_eq!(delete.root.actual_rows, Some(3.0), "{url}: {delete:#?}");
                assert!(delete.root.children[0].actual_rows.is_some(), "{url}");
            }
            let ExecResult::Rows { rows, .. } = s
                .execute("SELECT count(*) FROM plan_o", &QueryOptions::default())
                .unwrap()
            else {
                panic!("count")
            };
            assert_eq!(rows[0][0].display(), "3", "{url}: the rows are still there");
            assert!(!s.in_transaction(), "{url}");
            run(&mut s, "DROP TABLE plan_o");
            run(&mut s, "DROP TABLE plan_c");
        }
    }
}
