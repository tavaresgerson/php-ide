# Code guide

How the code of PHP IDE is written: the shape of an interface component,
the patterns and where they are, the size limits, the comments and the
folders. It is short on purpose; the code it points to is the longer
example. The rules are the stabilization's decisions D33 to D35
([ROADMAP](ROADMAP.md#stabilization--phases-29-to-36-after-the-modeler)),
and the CI keeps them (see [The ratchets](#the-ratchets)).

## Model–View–Update

The interface is egui, in immediate mode: every frame draws everything
again, and no widget keeps state or binds to data. MVC and MVVM assume
both; Model–View–Update (the Elm architecture, also in iced and relm4)
fits the frame loop instead. Each component has four parts:

| Part | Does | Never |
|---|---|---|
| **Model** (`state.rs`) | the component's data | egui types, I/O |
| **View** (`view.rs`) | draws the state, returns the user's `Action`s | I/O, services, another component's state |
| **Update** (`update.rs`) | applies an `Action` or a service `Event` to the state, returns `Effect`s | egui, I/O |
| **Service** (`service.rs`) | runs the effects (files, processes, network, clipboard) and sends events back | — |

The common types are in `crates/phpide-ui/src/mvu/` — `Msg` (an action
or an event), `Component` (the update) and `Router` (the loop). The state
type implements `Component` itself: `update` is a method of the state.

### A component end to end: Help › Report a Problem…

`crates/phpide-ui/src/report/` is small and complete. The **model** holds
what the dialog shows and nothing of egui:

```rust
pub(crate) struct ReportDialog {
    pub kind: Kind,
    pub title: String,
    pub what: String,
    pub details: String,
    pub facts: Facts,
    pub note: Option<String>,
}
```

The **view** draws it and says what the user did; it changes nothing:

```rust
pub(crate) fn show(dialog: &ReportDialog, ctx: &egui::Context) -> Vec<Action> {
    // … a text field edited this frame:
    if title != dialog.title {
        actions.push(Action::SetTitle(title));
    }
    // …
}
```

The **update** is the only place the state changes, and it asks for the
world outside with effects:

```rust
impl Component for ReportDialog {
    type Action = Action;
    type Event = Infallible; // no service answers this dialog
    type Effect = Effect;

    fn update(&mut self, msg: Msg<Action, Infallible>) -> Vec<Effect> {
        let Msg::Action(action) = msg;
        match action {
            Action::SetTitle(title) => self.title = title,
            Action::OpenIssue => return open_issue(self), // [OpenUrl, Close]
            Action::Cancel => return vec![Effect::Close],
            // …
        }
        Vec::new()
    }
}
```

The **service** connects the three in the frame and runs the effects:

```rust
pub(crate) fn show(app: &mut PhpIdeApp, ctx: &egui::Context) {
    let Some(mut dialog) = app.recovery.report.take() else { return };
    let mut router = Router::default();
    router.actions(&mut dialog, view::show(&dialog, ctx));
    for effect in router.take() {
        match effect {
            Effect::OpenUrl(url) => { /* the browser */ }
            Effect::Copy(text) => ctx.copy_text(text),
            Effect::Close => { /* the dialog is not put back */ }
        }
    }
}
```

A component whose service works in the background (a query, a file
read) gets the answer back as an `Event` in a later frame:
`router.event(&mut state, event)`. The table dialog of the modeler
(`modeler/table_dialog/`) is the example with events.

### Testing an update without egui

Because the update takes messages and returns effects, its test is plain
Rust: build a state, send actions, look at the state and the effects.
Shortened from `report/tests.rs` (`act` sends one action, `opened` finds
the URL among the effects):

```rust
#[test]
fn a_bug_report_opens_the_bug_form_filled_in_and_closes() {
    let mut dialog = ReportDialog::new(Kind::Bug, facts());
    act(&mut dialog, Action::SetTitle("Save drops the exec bit".into()));
    let effects = act(&mut dialog, Action::OpenIssue);
    assert_eq!(effects.last(), Some(&Effect::Close));
    let url = opened(&effects);
    assert!(url.contains("title=Save%20drops%20the%20exec%20bit"));
}
```

What only the interface can show — that a click reaches the action, that
the dialog looks right — goes to an interaction test (`egui_kittest`) and
review screenshots in the three themes, as before (`gate_report.rs`).

## Patterns and where they are

| Pattern | Where |
|---|---|
| Command | the command registry: `phpide-ui/src/commands.rs` (`Command`, `CommandSpec`) for menus, Find Action and shortcuts |
| Strategy | database drivers behind `Driver` and `DbSession` (`phpide-db/src/contracts.rs`); the PHP language server chosen in `lsp_engine.rs`, the frontend ones in `fe_servers.rs` |
| Ports and Adapters | `FileSystem` (`phpide-core/src/file_io.rs`, the disk and a slow one for tests), `SecretStore` (`phpide-db/src/secrets.rs`), `DocStore` (`phpide-ui/src/workspace_edit.rs`), the scripts' `Host` (`phpide-http/src/script.rs`) |
| Observer | background work answers through channels: `JobSystem` (`phpide-core/src/jobs.rs`), the database worker's events, the file watcher |

Name the pattern in the module's `//!` where it applies, so the reader
knows what to expect.

## Size limits

For production code (tests apart):

- **Files: up to 500 lines.** Tests go to a file of their own —
  `foo/tests.rs`, declared `#[cfg(test)] mod tests;` — never at the end of
  the production file.
- **Functions: up to 60 lines of code** (Clippy's count: no blank or
  comment lines; `clippy.toml`).
- **Up to 7 parameters.** More usually means a struct waiting to exist.
- **One folder per area in `phpide-ui`** (next section); at the root of
  `crates/phpide-ui/src`, only `main.rs`.

When something is over: split a file by responsibility (a dialog's
sections, a protocol's parts), not into `part1.rs`/`part2.rs`; split a
function into the steps it already has, named for what they do.

## Comments

In English, and only where they help:

- every module starts with `//!` saying what it is responsible for (and,
  where it applies, which part of Model–View–Update or which pattern it
  is);
- every public item has `///` saying what it does and, when it is not
  obvious, why;
- a comment in a function body explains a why the code cannot show.

Left out: what repeats the code, history ("it used to…", "fixed in
Phase 12" — that is the commit's), commented-out code, and plan codes
(D13, L-29) unless the reason depends on them.

```rust
// No: says what the next line says.
// Increment the counter.
count += 1;

// Yes: says why.
// The server counts in UTF-16 units: an emoji is two of them.
column += c.len_utf16();
```

## Folders

`crates/phpide-ui/src` moves, area by area in Phase 35, to one folder per
area: `shell/`, `editor/`, `project/`, `intelligence/`, `run/`, `vcs/`,
`settings/`, `database/`, `http_client/`, `frontend/`, `design/`,
`modeler/`, `report/` and `services/` — and `mvu/`, the types every
component shares. An area's interaction tests and gates go to its own
tests folder. A new file goes to the folder of its area, even before its
neighbours have moved.

## The ratchets

The CI's `lint` job holds the line on what is measured, with baselines
that only go down:

- `scripts/unwrap-ratchet.py` — `.unwrap()` and `.expect(` outside the
  tests, per crate;
- `scripts/code_limits.py` — files over 500 lines, functions over 60 lines
  or 7 parameters (also under an `#[allow]`), public items of the library
  crates without docs, modules without `//!`, test modules inside
  production files, comment lines in Portuguese and loose files in
  `phpide-ui`; its own tests are `scripts/test_code_limits.py`;
- `cargo doc` with `-D warnings` — no broken links in the docs.

```bash
python3 scripts/code_limits.py            # what is over the limits, in numbers
python3 scripts/code_limits.py --check    # as the CI: fails on a new or bigger case
python3 scripts/code_limits.py --update   # after an improvement: the baseline follows
python3 scripts/code_limits.py --no-clippy --check   # without Clippy, in seconds
```

A case that appears or grows fails the check, and so does one that got
better while the baseline did not follow: run `--update` in the same
change, which refuses anything new or bigger. A fix in a file already
over the limit has to make room for itself — move a piece out to a file
of its own — instead of growing it.

## Exceptions

Generated code and data tables only, each with the reason; the size
limits do not apply to them. `scripts/code_limits.py` reads this list:
one line per file, `` - `crates/<crate>/src/<file>.rs` — why ``.

None yet. (The command table of `commands.rs` is a candidate once it is a
file of its own.)
