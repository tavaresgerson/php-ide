//! The MongoDB console's JavaScript (L-14): mongosh's language in an
//! embedded QuickJS — `db.users.find({…}).sort(…)`, `insertOne`,
//! `updateMany`, `aggregate`, `use`, `show dbs`, `it`, variables kept from
//! one command to the next, printing as mongosh prints. The shell
//! ([`mongosh_prelude.js`]) turns every call into a database command and
//! runs it through `__command`; a read-only data source runs only the
//! commands that read.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mongodb::bson::{Bson, Document};
use phpide_core::{Component, ErrorKind, IdeError};
use rquickjs::{CatchResultExt, Context, Function, Runtime};

const PRELUDE: &str = include_str!("mongosh_prelude.js");
/// The longest a console command runs its JavaScript (the server's own
/// time not counted against it is bounded by `maxTimeMS` elsewhere).
const SCRIPT_TIME: Duration = Duration::from_secs(120);
const MEMORY_LIMIT: usize = 512 << 20;

/// Runs a database command: the database's name and the command; the reply
/// or the server's message (and code).
pub type Runner = Box<dyn Fn(&str, Document) -> Result<Document, (String, Option<i32>)>>;

fn shell_error(message: impl Into<String>) -> IdeError {
    IdeError::new(
        Component::Db,
        "mongo.shell",
        ErrorKind::Other,
        message.into(),
        "report this",
    )
}

/// A mongosh session: its variables and the database in use stay between
/// commands.
pub struct Shell {
    // The context goes before its runtime.
    context: Context,
    _runtime: Runtime,
    deadline: Arc<Mutex<Option<Instant>>>,
    expired: Arc<AtomicBool>,
    read_only: Rc<Cell<bool>>,
}

impl Shell {
    pub fn new(db: &str, run: Runner) -> Result<Shell, IdeError> {
        let runtime = Runtime::new().map_err(|e| shell_error(e.to_string()))?;
        runtime.set_memory_limit(MEMORY_LIMIT);
        let deadline: Arc<Mutex<Option<Instant>>> = Arc::new(Mutex::new(None));
        let expired = Arc::new(AtomicBool::new(false));
        {
            let (deadline, expired) = (deadline.clone(), expired.clone());
            runtime.set_interrupt_handler(Some(Box::new(move || {
                let stop = deadline
                    .lock()
                    .ok()
                    .and_then(|deadline| *deadline)
                    .is_some_and(|deadline| Instant::now() >= deadline);
                if stop {
                    expired.store(true, Ordering::Relaxed);
                }
                stop
            })));
        }
        let context = Context::full(&runtime).map_err(|e| shell_error(e.to_string()))?;
        let read_only = Rc::new(Cell::new(false));
        let only_reads = read_only.clone();
        context.with(|ctx| -> Result<(), IdeError> {
            let fail = |e: rquickjs::Error| shell_error(e.to_string());
            let command = Function::new(ctx.clone(), move |db: String, json: String| -> String {
                answer(&run, only_reads.get(), &db, &json)
            })
            .map_err(fail)?;
            ctx.globals().set("__command", command).map_err(fail)?;
            ctx.eval::<(), _>(PRELUDE)
                .catch(&ctx)
                .map_err(|e| shell_error(format!("the shell did not start: {e}")))?;
            ctx.globals()
                .set("__dbName", db.to_string())
                .map_err(fail)?;
            ctx.eval::<(), _>("db = __database(__dbName);")
                .catch(&ctx)
                .map_err(|e| shell_error(e.to_string()))?;
            Ok(())
        })?;
        Ok(Shell {
            context,
            _runtime: runtime,
            deadline,
            expired,
            read_only,
        })
    }

    /// Runs `code`; what it printed (an error as `error: …`) and the
    /// database in use after it.
    pub fn run(&mut self, code: &str, read_only: bool) -> Result<(String, String), IdeError> {
        self.read_only.set(read_only);
        self.expired.store(false, Ordering::Relaxed);
        if let Ok(mut deadline) = self.deadline.lock() {
            *deadline = Some(Instant::now() + SCRIPT_TIME);
        }
        let result = self
            .context
            .with(|ctx| -> Result<(String, String), IdeError> {
                let fail = |e: rquickjs::Error| shell_error(e.to_string());
                let eval: Function = ctx.globals().get("__eval").map_err(fail)?;
                let output = match eval.call::<_, String>((code, read_only)).catch(&ctx) {
                    Ok(output) => output,
                    Err(error) if self.expired.load(Ordering::Relaxed) => {
                        let _ = error;
                        // The output so far, then why it stopped.
                        let finish: Function = ctx.globals().get("__finish").map_err(fail)?;
                        let before = finish
                            .call::<_, String>((rquickjs::Undefined,))
                            .unwrap_or_default();
                        let stopped = format!(
                            "error: stopped after {} s: the script ran too long",
                            SCRIPT_TIME.as_secs()
                        );
                        if before.is_empty() {
                            stopped
                        } else {
                            format!("{before}\n{stopped}")
                        }
                    }
                    Err(error) => format!("error: {error}"),
                };
                let db: String = ctx.globals().get("__dbName").map_err(fail)?;
                Ok((output, db))
            });
        if let Ok(mut deadline) = self.deadline.lock() {
            *deadline = None;
        }
        result
    }
}

/// Whether a command only reads (a read-only data source runs only these).
pub fn reads(command: &Document) -> bool {
    let Some(name) = command.keys().next() else {
        return false;
    };
    let pipeline_writes = command
        .get_array("pipeline")
        .map(|stages| {
            stages.iter().any(|stage| {
                stage
                    .as_document()
                    .is_some_and(|stage| stage.contains_key("$out") || stage.contains_key("$merge"))
            })
        })
        .unwrap_or(false);
    let read = super::mongo::READ_COMMANDS.contains(&name.as_str())
        || matches!(
            name.as_str(),
            "killCursors" | "usersInfo" | "rolesInfo" | "listCommands" | "getCmdLineOpts"
        );
    let explained_write = name == "explain"
        && command
            .get_document("explain")
            .is_ok_and(|inner| !reads(inner));
    read && !pipeline_writes && !explained_write
}

/// The answer to `__command`: the reply in canonical extended JSON, or
/// `{"$error": …, "$code": …}`.
fn answer(run: &Runner, read_only: bool, db: &str, json: &str) -> String {
    let refuse = |message: String, code: Option<i32>| {
        serde_json::json!({ "$error": message, "$code": code }).to_string()
    };
    let value: serde_json::Value = match serde_json::from_str(json) {
        Ok(value) => value,
        Err(error) => return refuse(format!("the shell sent bad JSON: {error}"), None),
    };
    let command = match Bson::try_from(value) {
        Ok(Bson::Document(command)) => command,
        Ok(_) => return refuse("a command must be a document".into(), None),
        Err(error) => return refuse(format!("not a command: {error}"), None),
    };
    if read_only && !reads(&command) {
        let name = command.keys().next().cloned().unwrap_or_default();
        return refuse(
            format!("the data source is read-only: {name} is not allowed"),
            None,
        );
    }
    match run(db, command) {
        Ok(reply) => Bson::Document(reply).into_canonical_extjson().to_string(),
        Err((message, code)) => refuse(message, code),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mongodb::bson::doc;
    use std::cell::RefCell;

    type Seen = Rc<RefCell<Vec<(String, Document)>>>;

    /// A stand-in server: records the commands, answers from `reply`.
    fn shell(
        reply: impl Fn(&str, &Document) -> Result<Document, (String, Option<i32>)> + 'static,
    ) -> (Shell, Seen) {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let log = seen.clone();
        let shell = Shell::new(
            "app",
            Box::new(move |db, command| {
                log.borrow_mut().push((db.to_string(), command.clone()));
                reply(db, &command)
            }),
        )
        .unwrap();
        (shell, seen)
    }

    #[test]
    fn commands_carry_the_shells_types() {
        let (mut sh, seen) = shell(|_, _| Ok(doc! { "ok": 1, "n": 1 }));
        let (out, db) = sh
            .run(
                "db.people.insertOne({ _id: ObjectId('64b7f0c2a1b2c3d4e5f60718'), at: ISODate('2024-01-02T03:04:05Z'), \
                 n: 5, big: NumberLong('9007199254740993'), price: NumberDecimal('10.50'), ratio: 0.5, \
                 re: /a.c/i, id: UUID('0123456789abcdef0123456789abcdef'), nothing: null })",
                false,
            )
            .unwrap();
        assert_eq!(db, "app");
        assert_eq!(
            out,
            "{ acknowledged: true, insertedId: ObjectId('64b7f0c2a1b2c3d4e5f60718') }"
        );
        let seen = seen.borrow();
        let (db, command) = &seen[0];
        assert_eq!(db, "app");
        assert_eq!(command.get_str("insert"), Ok("people"));
        let doc = command.get_array("documents").unwrap()[0]
            .as_document()
            .unwrap();
        assert_eq!(
            doc.get_object_id("_id").unwrap().to_hex(),
            "64b7f0c2a1b2c3d4e5f60718"
        );
        assert_eq!(
            doc.get_datetime("at").unwrap().timestamp_millis(),
            1704164645000
        );
        assert_eq!(doc.get("n"), Some(&Bson::Int32(5)));
        assert_eq!(doc.get("big"), Some(&Bson::Int64(9007199254740993)));
        assert!(matches!(doc.get("price"), Some(Bson::Decimal128(_))));
        assert_eq!(doc.get("ratio"), Some(&Bson::Double(0.5)));
        assert!(
            matches!(doc.get("re"), Some(Bson::RegularExpression(re)) if re.pattern == "a.c" && re.options == "i")
        );
        assert!(matches!(doc.get("id"), Some(Bson::Binary(b)) if b.bytes.len() == 16));
        assert_eq!(doc.get("nothing"), Some(&Bson::Null));
    }

    #[test]
    fn cursors_page_like_mongosh_and_it_goes_on() {
        let (mut sh, seen) = shell(|_, command| {
            let batch: Vec<Document> = if command.contains_key("find") {
                (0..15)
                    .map(|i| doc! { "_id": i, "name": format!("n{i}") })
                    .collect()
            } else {
                (15..30)
                    .map(|i| doc! { "_id": i, "name": format!("n{i}") })
                    .collect()
            };
            let id: i64 = if command.contains_key("find") { 77 } else { 0 };
            let key = if command.contains_key("find") {
                "firstBatch"
            } else {
                "nextBatch"
            };
            Ok(doc! { "cursor": { key: batch, "id": id, "ns": "app.people" }, "ok": 1 })
        });
        let (out, _) = sh
            .run(
                "db.people.find({ age: { $gt: 18 } }).sort({ name: 1 }).limit(100)",
                false,
            )
            .unwrap();
        assert!(out.starts_with("[\n  { _id: 0, name: 'n0' },"), "{out}");
        assert!(out.contains("{ _id: 19, name: 'n19' }\n]"), "{out}");
        assert!(out.ends_with("Type \"it\" for more"), "{out}");
        let (more, _) = sh.run("it", false).unwrap();
        assert!(more.starts_with("[\n  { _id: 20, name: 'n20' },"), "{more}");
        assert!(!more.contains("Type \"it\""), "{more}");
        let seen = seen.borrow();
        let find = &seen[0].1;
        assert_eq!(find.get_document("sort").unwrap(), &doc! { "name": 1 });
        assert_eq!(find.get("limit"), Some(&Bson::Int32(100)));
        assert_eq!(seen[1].1.get("getMore"), Some(&Bson::Int64(77)));
        assert_eq!(seen[1].1.get_str("collection"), Ok("people"));
    }

    #[test]
    fn variables_use_and_errors() {
        let (mut sh, seen) = shell(|_, command| {
            if command.contains_key("drop") {
                Err(("ns not found".into(), Some(26)))
            } else if command.contains_key("bogus") {
                Err(("no such command: 'bogus'".into(), Some(59)))
            } else {
                Ok(doc! { "ok": 1, "n": 3 })
            }
        });
        assert_eq!(sh.run("const n = 2 + 3", false).unwrap().0, "");
        // Kept, and declared again as mongosh lets it be.
        assert_eq!(sh.run("const n = n * 2\nn", false).unwrap().0, "10");
        assert_eq!(
            sh.run("use reports", false).unwrap(),
            ("switched to db reports".into(), "reports".into())
        );
        assert_eq!(sh.run("db.getName()", false).unwrap().0, "'reports'");
        assert_eq!(sh.run("db.old.drop()", false).unwrap().0, "false");
        let (out, _) = sh
            .run(
                "print('a', 1, {b: [1, 'x']}); db.runCommand({bogus: 1})",
                false,
            )
            .unwrap();
        assert_eq!(
            out,
            "a 1 { b: [ 1, 'x' ] }\nerror: MongoServerError: no such command: 'bogus'"
        );
        assert!(sh
            .run("db.x.countDocuments({})", false)
            .unwrap()
            .0
            .starts_with("error: "));
        assert_eq!(seen.borrow().last().unwrap().0, "reports");
        assert_eq!(
            sh.run("throw new Error('mine')", false).unwrap().0,
            "error: mine"
        );
    }

    #[test]
    fn a_read_only_source_runs_only_reads() {
        let (mut sh, seen) = shell(|_, _| {
            Ok(doc! { "ok": 1, "n": 0, "cursor": { "firstBatch": [], "id": 0i64, "ns": "app.t" } })
        });
        let (out, _) = sh.run("db.t.deleteMany({})", true).unwrap();
        assert_eq!(
            out,
            "error: MongoServerError: the data source is read-only: delete is not allowed"
        );
        let (out, _) = sh
            .run("db.t.aggregate([{ $out: 'copy' }]).toArray()", true)
            .unwrap();
        assert!(out.contains("read-only: aggregate"), "{out}");
        assert_eq!(sh.run("db.t.find().toArray()", true).unwrap().0, "[]");
        assert!(seen.borrow().iter().all(|(_, c)| c.contains_key("find")));
    }

    #[test]
    fn a_runaway_script_stops() {
        let (mut sh, _) = shell(|_, _| Ok(doc! { "ok": 1 }));
        // A short deadline for the test.
        if let Ok(mut deadline) = sh.deadline.lock() {
            *deadline = Some(Instant::now());
        }
        sh.expired.store(false, Ordering::Relaxed);
        let start = Instant::now();
        let read_only = false;
        sh.read_only.set(read_only);
        let output = sh.context.with(|ctx| {
            let eval: Function = ctx.globals().get("__eval").unwrap();
            eval.call::<_, String>(("print('before'); while (true) {}", false))
                .catch(&ctx)
                .is_err()
        });
        assert!(output, "interrupted");
        assert!(start.elapsed() < Duration::from_secs(5));
        // And the shell still works afterwards.
        assert_eq!(sh.run("1 + 1", false).unwrap().0, "2");
    }
}
