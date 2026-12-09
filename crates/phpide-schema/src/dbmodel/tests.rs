use super::forward::create_script;
use super::import::{detect_dialect, from_sql};
use super::layout::{layout_path, ModelLayout};
use super::types::translate_type;
use crate::dbml;
use crate::model::Dialect;

const MODEL: &str = r#"Project app {
  database_type: 'PostgreSQL'
}

enum mood {
  happy
  sad
}

Table people {
  id integer [pk, increment]
  mood mood [not null]
  best_friend integer [ref: > people.id]
  team_id integer
}

Table teams {
  id integer [pk]
  captain_id integer
}

Ref: people.team_id > teams.id
Ref: teams.captain_id > people.id

Table tags {
  id integer [pk]
}

Ref: people.id <> tags.id
"#;

fn model() -> super::Model {
    dbml::parse(MODEL).unwrap().model
}

#[test]
fn postgres_gets_enum_types_and_the_cycle_after_the_tables() {
    let script = create_script(&model(), Dialect::PostgreSql);
    let text = script.text();
    assert!(
        text.contains("CREATE TYPE mood AS ENUM ('happy', 'sad');"),
        "{text}"
    );
    let people = text.find("CREATE TABLE \"people\"").unwrap();
    let teams = text.find("CREATE TABLE \"teams\"").unwrap();
    let junction = text.find("CREATE TABLE \"people_tags\"").unwrap();
    assert!(people < junction && teams < junction, "{text}");
    // One of the two keys of the people ↔ teams cycle is added later.
    assert!(text.contains("ALTER TABLE"), "{text}");
    assert!(script.notes.iter().any(|n| n.contains("people_tags")));
}

#[test]
fn mysql_and_sqlite_write_enums_their_own_way() {
    let mysql = create_script(&model(), Dialect::MySql).text();
    assert!(mysql.contains("ENUM('happy', 'sad')"), "{mysql}");
    assert!(!mysql.contains("CREATE TYPE"));
    let sqlite = create_script(&model(), Dialect::Sqlite).text();
    assert!(sqlite.contains("IN ('happy', 'sad')"), "{sqlite}");
    assert!(!sqlite.contains("ALTER TABLE"), "{sqlite}");
}

#[test]
fn types_change_dialect_with_a_note_when_inexact() {
    assert_eq!(
        translate_type(Dialect::PostgreSql, Dialect::MySql, "jsonb").0,
        "JSON"
    );
    assert!(translate_type(Dialect::PostgreSql, Dialect::MySql, "uuid")
        .1
        .is_some());
    assert_eq!(
        translate_type(Dialect::MySql, Dialect::PostgreSql, "tinyint(1)").0,
        "boolean"
    );
    assert_eq!(
        translate_type(Dialect::MySql, Dialect::PostgreSql, "datetime").0,
        "timestamp"
    );
    assert_eq!(
        translate_type(Dialect::PostgreSql, Dialect::Sqlite, "bigint").0,
        "INTEGER"
    );
    assert_eq!(
        translate_type(Dialect::PostgreSql, Dialect::PostgreSql, "whatever(3)").0,
        "whatever(3)"
    );
}

const PG_DUMP: &str = r#"--
-- PostgreSQL database dump
--
SET statement_timeout = 0;
SELECT pg_catalog.set_config('search_path', '', false);

CREATE TYPE public.mood AS ENUM (
    'happy',
    'sad'
);

CREATE TABLE public.people (
    id integer NOT NULL,
    name text NOT NULL,
    mood public.mood,
    team_id integer
);

CREATE SEQUENCE public.people_id_seq AS integer START WITH 1;
ALTER SEQUENCE public.people_id_seq OWNED BY public.people.id;

CREATE TABLE public.teams (
    id integer NOT NULL,
    title character varying(80)
);

ALTER TABLE ONLY public.people ALTER COLUMN id SET DEFAULT nextval('public.people_id_seq'::regclass);
ALTER TABLE ONLY public.people ADD CONSTRAINT people_pkey PRIMARY KEY (id);
ALTER TABLE ONLY public.teams ADD CONSTRAINT teams_pkey PRIMARY KEY (id);
ALTER TABLE ONLY public.people
    ADD CONSTRAINT people_team_id_fkey FOREIGN KEY (team_id) REFERENCES public.teams(id);
CREATE VIEW public.names AS SELECT name FROM public.people;
"#;

const MYSQL_DUMP: &str = r#"-- MySQL dump 10.13  Distrib 8.4.0, for Linux (x86_64)
/*!40101 SET @OLD_CHARACTER_SET_CLIENT=@@CHARACTER_SET_CLIENT */;
DROP TABLE IF EXISTS `teams`;
CREATE TABLE `teams` (
  `id` int NOT NULL AUTO_INCREMENT,
  `title` varchar(80) DEFAULT NULL,
  PRIMARY KEY (`id`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COMMENT='Teams';
CREATE TABLE `people` (
  `id` int NOT NULL AUTO_INCREMENT,
  `mood` enum('happy','sad') NOT NULL,
  `team_id` int DEFAULT NULL,
  PRIMARY KEY (`id`),
  KEY `team_id` (`team_id`),
  CONSTRAINT `people_ibfk_1` FOREIGN KEY (`team_id`) REFERENCES `teams` (`id`)
) ENGINE=InnoDB;
INSERT INTO `teams` VALUES (1,'a');
"#;

#[test]
fn a_pg_dump_becomes_a_model() {
    assert_eq!(detect_dialect(PG_DUMP), Some(Dialect::PostgreSql));
    let (model, report) = from_sql(PG_DUMP, None);
    assert!(report.detected);
    assert_eq!(report.tables, 2);
    assert_eq!(report.enums, 1);
    assert!(report.skipped >= 4, "{report:?}");
    let people = model.table("people").unwrap();
    assert_eq!(people.table.column("mood").unwrap().data_type, "mood");
    assert!(people.table.column("id").unwrap().identity.is_some());
    assert_eq!(people.table.foreign_keys[0].referenced_table, "teams");
    let text = dbml::render_model(&model);
    assert!(text.contains("enum mood {"), "{text}");
    assert!(
        text.contains("Ref people_team_id_fkey: people.team_id > teams.id"),
        "{text}"
    );
    assert!(dbml::parse(&text).unwrap().warnings.is_empty());
}

#[test]
fn a_mysqldump_becomes_a_model_with_named_enums() {
    assert_eq!(detect_dialect(MYSQL_DUMP), Some(Dialect::MySql));
    let (model, report) = from_sql(MYSQL_DUMP, None);
    assert_eq!(report.dialect, Dialect::MySql);
    assert_eq!(report.tables, 2);
    let people = model.table("people").unwrap();
    assert_eq!(
        people.table.column("mood").unwrap().data_type,
        "people_mood"
    );
    assert_eq!(model.enums[0].values.len(), 2);
    assert_eq!(
        model.table("teams").unwrap().table.comment.as_deref(),
        Some("Teams")
    );
    let script = create_script(&model, Dialect::MySql).text();
    assert!(script.contains("ENUM('happy', 'sad')"), "{script}");
}

#[test]
fn sqlite_and_unknown_text_are_told_apart() {
    assert_eq!(
        detect_dialect("CREATE TABLE t (id INTEGER PRIMARY KEY AUTOINCREMENT);"),
        Some(Dialect::Sqlite)
    );
    assert_eq!(detect_dialect("CREATE TABLE t (id int);"), None);
    let (model, report) = from_sql("CREATE TABLE t (id int);", Some(Dialect::Sqlite));
    assert!(!report.detected);
    assert_eq!(model.dialect, Dialect::Sqlite);
}

#[test]
fn the_layout_places_new_tables_and_forgets_removed_ones() {
    let mut model = model();
    let mut layout = ModelLayout::default();
    let placed = layout.reconcile(&model);
    assert_eq!(placed.len(), 3);
    let id = model.table("tags").unwrap().id;
    model.remove_table(id);
    model.add_table(None, crate::model::Table::named("extra"));
    let placed = layout.reconcile(&model);
    assert_eq!(placed, ["extra"]);
    assert!(!layout.positions.contains_key("tags"));
    let json = layout.to_json();
    let back: ModelLayout = serde_json::from_str(&json).unwrap();
    assert_eq!(back.positions.len(), 3);
    assert_eq!(
        layout_path(std::path::Path::new("/p/db/shop.dbml")),
        std::path::Path::new("/p/db/shop.dbml.layout.json")
    );
}

#[test]
fn removing_a_table_takes_the_keys_that_point_at_it() {
    let mut model = model();
    let id = model.table("teams").unwrap().id;
    model.remove_table(id);
    let people = model.table("people").unwrap();
    assert!(people
        .table
        .foreign_keys
        .iter()
        .all(|k| k.referenced_table != "teams"));
    assert_eq!(people.table.foreign_keys.len(), 1);
    assert!(model.refs.iter().all(|r| r.table != "teams"));
}

#[test]
fn free_names_count_up() {
    let model = model();
    assert_eq!(model.free_table_name(None, "people"), "people_2");
    assert_eq!(model.free_table_name(None, "table_1"), "table_1");
}
