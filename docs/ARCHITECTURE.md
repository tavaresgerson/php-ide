# Architecture

What the parts are and how they talk. How code is written — the
Model–View–Update shape of a component, the patterns, the size limits and
the comments — is in [CODE-GUIDE.md](CODE-GUIDE.md).

## Workspace

| Crate | Responsibility |
|---|---|
| `phpide-core` | `Document` (rope, change sets, change log), `Buffer` (tab + grouped undo history), `Workspace`, file tree, diagnostics, byte/char/UTF-16 offsets, revisions, `JobSystem`, versioned settings, `IdeError`, logger with secret redaction, atomic save |
| `phpide-php` | PHP metadata, Composer discovery (language level, PSR-4/PSR-0 roots), file types (`filetype`: name patterns, first-line detection, built-in line languages), syntect highlighting by semantic role (`SyntaxRole`), per line for non-PHP files (`LineHighlighter`) |
| `phpide-syntax` | tree-sitter-php: structural blocks, folding ranges, offline syntax errors |
| `phpide-lsp` | LSP client: JSON-RPC over stdio or any stream pair on threads (no async runtime), capabilities, ranged document sync (`sync`), completion model and ranking, snippets (`snippet`), workspace edits, server discovery (`engine`: bundled PHPantom, Settings choice, `PHPIDE_LSP`, PATH); `fixture` is a small PHP language server used by the tests |
| `phpide-dbgp` | DBGp (Xdebug): listener, breakpoints, stepping, stack, variables (children fetched on demand), path mappings |
| `phpide-term` | Terminal: PTY on Unix (`openpty`, fork, own session and controlling terminal, resize, foreground working directory) and an xterm-compatible emulator (`Terminal`: screen grid, scrollback, SGR colors, alternate screen, modes, replies); key and paste encoding; `path:line` link detection |
| `phpide-exec` | External processes: executable discovery, spawn, timeout, Stop with process-group kill, streamed stdout/stderr |
| `phpide-run` | Run configurations, sessions, PHPUnit (scopes + TeamCity tree), Clover coverage |
| `phpide-vcs` | Git through the `git` CLI: repo detection, porcelain `-z` status (conflicts, renames, ignored), diff and comparison of any two sides (`compare`: HEAD, index, working tree, revision; one-hunk patches through `git apply`), stage/unstage/rollback, branches and the operation in progress, log with graph data, commands with streamed output that never prompt (`commands`), line markers, blame |
| `phpide-icons` | Tabler Icons 3.2 (outline) under semantic names, SVG → polyline parser (all path commands), file-type mapping |
| `phpide-db` | Database Tools (frozen until v1.0): SQLite/PostgreSQL/MariaDB drivers, secrets, console, grid, optimistic edits |
| `phpide-schema` | Database modeler core (PLANO-3X, no UI, no connection): the editable table model, the model read from `phpide-db`'s introspection (`catalog`), the table diff (`diff`) and DDL per dialect behind `DdlDialect` (`ddl`: SQLite with its table rebuild, PostgreSQL, MySQL/MariaDB), diagrams (`diagram`: relations with cardinality, box sizes, layered layout, line routes and crow's feet, SVG export), DDL files read into tables (`ddl_file`), schema comparison with the migration script of the picked changes (`compare`), the DBML reader and writer that keeps unchanged blocks byte for byte (`dbml`), and the project's model (`dbmodel`: enums, areas, notes and N:M relations; the layout file; the model to SQL per dialect (`forward`) and back from a schema or an SQL dump (`import`); merging an import (`merge`); the diagram as SVG with areas and notes (`picture`); HTML and Markdown documentation (`docs`); a model beside a schema, both ways (`sync`)) |
| `phpide-editor` | The code editor: multi-cursor selections, motions and edit commands, incremental tree-sitter highlighting, folds, find/replace, the minimap (`view/minimap.rs`: blocks drawn on a worker thread from a `HighlightSource` snapshot), and the egui widget (virtualized painting, input, gutter layers) |
| `phpide-ui` | egui/eframe application (binary `phpide-ui`) |

Dependency direction: `phpide-ui` depends on every crate; domain crates
depend only on `phpide-core` (and `phpide-exec` where they spawn processes).
`phpide-editor` depends on `phpide-core`, `phpide-php`, `phpide-syntax` and
egui; it knows nothing about the app (themes, LSP, debugger): the app passes
an `EditorStyle` built from its theme and a `Decorations` value per frame.

## Threading model

- egui runs the UI on the main thread and repaints on input or on request.
- Language servers: one process per server, a writer and a reader thread;
  responses arrive on `mpsc` channels the UI polls every frame. Requests are
  tagged by origin, operation, document and revision (`routing.rs`) so stale
  answers are dropped.
- `phpide-core::jobs::JobSystem` runs cancellable background jobs; project
  switch and exit shut it down.
- `phpide-exec` streams process output through channels; Stop kills the
  whole process group.
- DBGp listens on port 9003 in its own thread.
- Git (`services/vcs.rs`): a repository snapshot refreshed in a job after
  every change, quick operations one at a time in jobs, and commands with
  streamed output (`phpide-exec`), one at a time, stoppable.
- Terminal sessions: one PTY per tab; a reader thread forwards output on a
  channel and requests a repaint, and the UI feeds it to the emulator each
  frame (`TerminalState::poll`).

- `phpide-ui/src/services/` owns UI-side I/O: `git.rs` (branch, line
  markers, blame), `files.rs` (search index, lazily loaded tree),
  `file_ops.rs` (create, rename, copy, move, delete to Trash), `vcs.rs` (Git for the Commit, log and diff views) and
  `desktop.rs` (file manager, terminal, native folder chooser). Each
  runs its work as jobs and exposes cached state; a test fails if render
  code calls Git or scans folders directly.

- Opening, reloading and saving the files of the tabs
  (`phpide-core::file_io`, step 32.3): a worker thread per workspace runs
  the reads and writes in the order asked, through the `FileSystem` port
  (the disk, or a slow one in a test). The UI thread waits a few
  milliseconds at most (`file_io::PATIENCE`): a local disk answers in that
  time and the tab opens in the same frame; a slower one leaves the work in
  the background — the status line says "Opening…", the tab "Saving…" —
  and `Workspace::poll_io` finishes it in a later frame. A buffer being
  saved stays modified until the write ends; closing the IDE waits for the
  writes. The Composer discovery and the lines of a usages list are read
  in jobs the same way.
- A panic in a thread of the IDE's own is caught (`phpide_core::diag::recover`)
  and becomes an error where something waits for it: a failed job, a
  console that says "Disconnected", a debug session that ends with the
  reason, a task that ends with its message. No crash report is written for
  it; the next Help › Report a Problem carries it.

## `phpide-ui` layout

Today's layout, mostly flat; Phase 35 moves it to one folder per area
([CODE-GUIDE.md](CODE-GUIDE.md#folders)).

| Module | Role |
|---|---|
| `main.rs` | `PhpIdeApp` state, `eframe::App` frame loop, startup |
| `commands.rs` | Command registry: menu, Find Action and shortcuts |
| `app_project.rs` | Open/switch project, settings, theme, watcher, services polling |
| `app_lsp.rs` | Language server lifecycle, document sync, diagnostics, navigation requests, symbols |
| `lsp_engine.rs` | Engine choice (global and per project), PHPantom's file filters, restart after crashes |
| `lsp_features.rs` | Go to Super Method, code lenses, Extend/Shrink Selection, document links |
| `hierarchy.rs` | Type and call hierarchies (Hierarchy tool window) |
| `settings_lsp.rs` | Settings › PHP › Language Server |
| `app_completion.rs`, `completion.rs` | Completion popup (filtering in the editor, documentation, snippet tab stops) |
| `app_intel.rs`, `markdown.rs` | Quick Documentation, Parameter Info, Rename, context actions, Reformat Code, File Structure, server log; Markdown for documentation popups |
| `app_actions.rs` | Command dispatcher, shortcuts, close/save, run/debug actions |
| `app_panels.rs` | Tool window panels and modal dialogs |
| `run_configs.rs` | Run configurations: load/save `.phpide/run-configurations.json`, Run/Debug Configurations dialog, run the selected or the at-caret configuration, temporary configurations |
| `run_debug.rs`, `run_panels.rs` | Run and debug state (sessions, test trees, coverage, DBGp engine, variables and watches); the Run and Debug tool windows, Evaluate and breakpoints dialogs |
| `terminal_panel.rs` | Terminal tool window: sessions as tabs, grid painting, selection, keys, links |
| `app_vcs.rs` | Git actions of the window (commit, push, update, branches, rollback, diffs) and what happens when they finish |
| `commit_panel.rs`, `diff_view.rs`, `vcs_panel.rs` | Commit tool window; side-by-side diff tabs; Version Control tool window (log, graph, console) and the branch popup |
| `app_editor.rs` | Editor panes: decorations from app state, the structure trail of the navigation bar, split layout, editor output (breakpoints, Ctrl+click, completion triggers) |
| `editor_area.rs` | Per-buffer `Syntax` and `EditorView`, the split pane, focus |
| `services/` | Background I/O and OS owners: `git` (status, branch, remote URL), `files` (tree, index, attached roots), `file_ops`, `desktop` (file manager, terminal), `windows` (registry of project windows and the session to reopen), `system_fonts` (monospaced families from fontconfig) |
| `color_scheme.rs`, `settings_editor.rs` | Color scheme overrides (theme → Language Defaults → language) and the Color Scheme / Font settings pages |
| `notifications.rs` | Event Log fed by `ws.message`; errors and warnings become toasts |
| `toolwindows.rs` | Tool window registry, stripes and `dock()` (left/right/bottom panel or floating window per tool window) |
| `design/` | Design system: `tokens.rs` (the only place with color literals), `theme.rs` (Dark/Light/High Contrast, density, applied to `egui::Style`; `design::current(ctx)` returns the active theme), `fonts.rs`, `components/`, `gallery.rs`, `snapshot.rs` (CPU renderer for snapshot tests) |
| `modeler/` | Database modeler UI (PLANO-3X) in Model–View–Update form: `mvu.rs` (the common `Msg`, `Component` and `Router`), `table_dialog/` (New Table… / Modify Table…, also in model mode: `state`, `update` and its tests without egui, `view` and `grids` that only draw and return actions), `script_runner.rs` (runs a `phpide-schema` script on the data source's worker, D23), `service.rs` (opens the table dialog and routes the worker's answers), `compare/` (schema comparison, a schema, a DDL file or a model against a schema: `state`/`update` without egui, `view`, `pickers` and `rows` draw, `service` reads both sides and runs the script), `model_editor/` (the Modeler: `panel` is the tool window, `new_model` New Model… and Import…; a model tab's `state`, `update` and the edits — `edits`, `arrange`, `links`, `inspect`, `clipboard`, `history`, `text` — without egui; `live` the same tab on a connected schema (D39); `view/` draws the toolbar, Outline, canvas, Inspector and DBML panel; `service`, `live_service` and `export` read and write files and run effects; `sync/` Create in Database… and Synchronize…), `tabs.rs` (the comparison and model tabs of the strip) |
| `markdown_view.rs`, `markdown_doc.rs` | Markdown editor: toolbar, layouts and the live preview; the Markdown parser it renders (CommonMark blocks, GFM tables and tasks). Text actions and list continuation live in `phpide-editor/src/markdown.rs` |
| `file_templates.rs` | File templates of New in the Project view |
| `project_tree.rs`, `header.rs`, `tabs.rs`, `statusbar.rs`, `welcome.rs`, … | Individual shell surfaces |
| `ui_tests.rs`, `gate_*.rs` | Interaction tests (`egui_kittest`) and gates |

## Editor

- **Text model** (`phpide-core`): every edit is a `ChangeSet` (sorted,
  non-overlapping `Change`s in char offsets) applied by `Document::apply`,
  which bumps the revision and keeps the last 512 applied changes, with
  tree-sitter byte edits, in a log. `Buffer::edit` records the change and its
  inverse in `History`; typing and deleting merge into one undo group while
  they continue within 1.5 s from where the last edit left the carets.
- **View** (`phpide-editor::view::EditorView`): selection, scroll, folds and
  find state of one pane. Before each frame it replays
  `Document::changes_since` to map its carets and folds through edits made
  elsewhere (other pane, LSP workspace edit, reload). Two panes of one buffer
  are two views.
- **Commands** (`edit.rs`, `movement.rs`) are pure functions from rope +
  selection to an `Edit` (change set + new selection + kind), so they are
  tested without egui.
- **Syntax** (`syntax.rs`): one per buffer. PHP uses tree-sitter: the first
  parse of files over 128 KB runs on a worker thread, later edits reparse
  incrementally on the UI thread (~3 ms at 54k lines), and highlight queries
  run only over the visible lines. Folds and blocks are computed in the
  background. Other languages use syntect with a per-line state checkpoint.
- **Widget** (`view/widget.rs`): lays out only visible rows, caches each
  line's galley until its text or style changes, and paints text, current
  line, selections, find matches, indent guides, fold placeholders,
  squiggles, inlay hints, carets and IME preedit, then the gutter (numbers,
  breakpoints, bookmarks, Git, folding, coverage, blame), sticky lines and
  scrollbars with markers. `benches/editor_pipeline.rs` measures it.

## Scope flag

`phpide-ui/src/scope.rs` exposes `EXPERIMENTAL`, set by the `experimental`
Cargo feature. Only the Plugins and Learn tabs of the Welcome screen are
frozen behind it now; the frontend language servers and the Services tool
window left it in December 2026, and Remote Host, Deployment and the Remote
Development tab were removed. Frozen code stays compiled and is checked in
CI with `--features phpide-ui/experimental`.

## Frontend language servers

`fe_servers.rs` detects what the project uses (`detect`): the TypeScript of
its `node_modules` (7 and later run `tsc --lsp --stdio`, the native
executable when it is there; older versions run typescript-language-server
with the project's `tsserver.js`), the vscode HTML and CSS servers, and the
linters and formatters it configures and installs (ESLint, Biome, Oxlint,
Oxfmt, dprint). Each server has a role per file: one language server, any
number of linters, one formatter (Biome, Oxfmt or dprint when configured,
else Prettier when configured, else the language server). Prettier has no
language server: `prettier.rs` runs a Node helper (`prettier_helper.mjs`,
written to the IDE's data folder) that loads the project's Prettier 2 or 3
and answers JSON lines; `fe_format.rs` turns any formatter's answer into
small edits, carries the caret through them and picks the range a typed
`;`, `}` or Enter formats. `fe_install.rs` says where tools come from (the
project, the IDE's folder `~/.local/share/phpide/frontend`, the PATH),
installs what is missing (npm into the IDE's folder, the project's package
manager into its `devDependencies`, Node.js from nodejs.org checked against
SHASUMS256) on a thread with Cancel.
Each server's diagnostics are kept apart and merged per file, so a linter
does not erase TypeScript's errors. The frontend clients are started with
`InitOptions::frontend`: they also get pulled diagnostics
(`textDocument/diagnostic`, which TypeScript 7 and ESLint use), file
watchers registered at run time (fed by the project watcher), file
operations (`workspace/willRenameFiles`) and dynamic formatting
registration (Biome). Moves (`fe_moves.rs`) are asked after the files
moved, never waited for: the moves the Project view makes and the ones
the watcher reports (`MoveDetector` gathers renames, deletions and
creations on the UI thread; `services/moves.rs` pairs them in the
background — the system's renames, the same content, the same name,
similar content against Git's index — and reads the moved files). The
moved files' text is opened in the servers at the old paths for the
request (TypeScript 7 drops a file the watcher reported deleted), the
edits to old paths go to the new ones, and the answers become one
workspace edit, applied when it arrives (offered first for outside
moves). What no server updates — paths in styles, markup and
components, and imports of non-code files — `fe_refs.rs` rewrites itself,
in the same workspace edit. Moves made while the IDE was closed are found
when the project opens: the signatures (length + FNV hash) of the files
the last session followed are kept in the state folder with the moves
already dealt with (`services::moves::MoveState`), and compared with this
session's scan; in a Git repository `git status` adds its staged renames
and deleted/untracked pairs (also when the window gets the focus back).
Linked editing (`phpide_editor::linked`) lives in the editor
view: the server's ranges and word pattern, and the copy made in the
same undo step as the edit (`Buffer::amend`). The features
route by file (`app_lsp::running_client`, `ServerRef`); follow-ups
(resolve, commands) go back to the server that answered. Actions on save
live in `save_actions.rs`: a queue of files, each written when its steps
end, and what follows the save (a run, a Git command, closing) waits for
the queue (`save_files_then`); the settings page in `settings_frontend.rs`;
the Services tool window in `services_panel.rs`.

## Settings and data

- User settings: `$XDG_CONFIG_HOME/phpide/settings.json` (versioned, atomic
  write with `.bak`, invalid JSON kept as `.invalid`).
- Project data: `.phpide/` inside the project (plugins, data sources).
- Logs go to stderr with session/job/document correlation and secrets
  redacted.
