# Changelog

All notable changes to PHP IDE. Dates are UTC.

## [Unreleased]

### Fixed

- Paging through a large file with the language server on no longer
  stutters. While the answer with a file's semantic tokens was on its way,
  the IDE asked for them again on every frame and dropped each answer;
  code lenses were resolved for the whole file at once, each answer
  carrying every reference; and the inlay hints and semantic colors of the
  whole file were rebuilt on every frame. Lenses are now resolved near the
  view once it stops, and language servers run at a lower priority than
  the window. Found by the nightly runs on real projects (WordPress's
  `formatting.php`).

## [0.32.0] — steady through long sessions (2026-12-14)

The third release of the stabilization. The IDE's memory now stays level
through a long session: the weekly two-hour run in the CI found it growing
a little with every run, and a probe that kept the call stack of every
allocation showed where. For contributors, the code now has written rules
and a CI ratchet that only lets the cases outside them become fewer. 1.0
comes when the stabilization ends.

### Fixed

- The IDE's memory no longer grows a little with every run in a long
  session: the run log kept a thousand lines, and the scroll position and
  scroll-bar animations of each run's output and test tree stayed behind
  after the run was gone. Found by the weekly two-hour session in the CI.

### Changed (for contributors)

- `docs/CODE-GUIDE.md` sets the code rules (MVU, patterns, size limits,
  comments in English, folders), and the CI holds a ratchet on them: files
  over 500 lines, functions over 60 lines or 7 parameters, public items
  without docs, comments in Portuguese and loose files may only become
  fewer (`scripts/code_limits.py`). `cargo doc` runs without warnings.

## [0.31.0] — sturdier under load (2026-12-10)

The second release of the stabilization. Files are opened and saved off
the window's thread, so a slow disk no longer holds it; work that fails in
the background says so instead of leaving something waiting for ever; and
the CI now runs the IDE on real projects (Laravel, Symfony, WordPress and
Magento every night), works in it for two hours every week and feeds it
generated input every night — which found most of the fixes below. 1.0
still follows once the release checklist on a real project passes.

### Changed

- Opening and saving files no longer hold the window on a slow disk (a
  network mount, a drive waking up): the file is read and written in the
  background. A tab opens when its file has been read, with "Opening…" in
  the status line meanwhile; a tab being saved says "Saving…" and typing
  goes on (what is typed meanwhile keeps the file modified); what waits for
  a save — a run, a Git command, closing tabs — starts when the write has
  ended, and closing the IDE waits for it. Files reloaded after a change on
  disk, the Composer discovery and the lines of a usages list are read in
  the background too. On a local disk nothing looks different: the IDE
  waits a few milliseconds for the disk before leaving the work to the
  background.

### Fixed

- A garbled message header from a language server no longer closes the
  IDE: it asked for any length, and the IDE tried to set that much memory
  aside at once. Found by the new fuzz tests, which feed files, language
  server and Xdebug messages and SQL scripts with generated input every
  night.
- A connection to the Xdebug listener that never ends its message no
  longer grows the IDE's memory without end.
- A background task that fails unexpectedly says so, instead of leaving
  whoever waits for it waiting: Find in Files no longer searches for ever,
  and the recovery autosave no longer stops for the rest of the session.
  Such a failure no longer leaves a crash report saying, at the next
  start, that the IDE closed.
- A failure in one part of the IDE no longer takes down every other part
  that shares data with it (the log, the jobs, the language server's
  state, the debug session).
- The Xdebug listener no longer stops for good when something else
  connects to its port (a port scanner, a browser tab on 9003, a client
  that never sends its first message): debugging used to need a restart
  of the IDE after that.
- When the IDE cannot listen for Xdebug (the port is taken), the debug run
  stops and the status bar says why, instead of waiting for a connection
  that cannot come.
- A failure in a database connection's thread (a driver that meets a
  value it does not expect) ends the console's run with "Disconnected" in
  its log, and the next run connects again: the console used to stay
  "Running…". A Redis or MongoDB command that fails that way says what
  failed and leaves no crash report.
- A message from a language server that the IDE fails to handle is
  skipped, with a line in the server's log, instead of silencing
  everything the server says afterwards.
- Paging through a PHP file that is one big array (Symfony's emoji
  tables, Magento's lists) took 50 ms a page; it takes about 6 ms. Each
  visible line asked the highlighter alone, which walked the whole array
  every time.
- The Find tool window lays out only the rows in view: thousands of
  usages (5,075 of a Magento class) made every frame slow while it was
  open.
- A terminal tab closed while its shell ran left a defunct process for the
  rest of the session; the shell's exit is collected now, and a program
  that ignores the hangup is stopped after 2 s.
- A failure in a highlighter or minimap thread, a task run by the IDE (a
  collection run of the HTTP Client, say), an HTTP request, a data export
  or import, or the file watcher ends that piece of work with its message,
  instead of leaving something waiting for ever or a crash report saying
  that the IDE closed.
- A rename or move in the Project tool window no longer holds the window
  for seconds while the disk is busy with other writes: the list of moves
  already dealt with is written in the background.
- Closing a project right after a file changed in it (saving and closing,
  a Git checkout and closing) no longer reads the whole home folder in the
  background on the Home screen — indexing it and searching it for HTTP
  collections, which held tens of megabytes until the next project.
- Runs that ended no longer stay in memory after their project closes,
  and the run log keeps its last 1,000 lines: both grew with every run
  for the rest of the session. This, the home folder and the terminal's
  defunct process were found by a new long session that works in the IDE
  for two hours every week.
- Text that still showed in Portuguese is in English: the Find tool
  window's status, the Problems list marks (W for warnings, H for hints),
  the SQL console history, the data grid's NULL filter and a console
  timeout.

## [0.30.0] — stabilization begins (2026-12-10)

The feature freeze for 1.0 is in effect: until 1.0 is stable, only fixes,
tests and refactoring that keeps behavior go in (see the Stabilization
section of `docs/ROADMAP.md`). This release brings the first of them:
files keep what they were when saved (mode, links, encoding), files that
are not UTF-8 open, and the status bar behaves; plus a way to report a
problem from the IDE. 1.0 follows once a release checklist on a real
project passes.

### Added

- **Help › Report a Problem…** opens a dialog with the text of a GitHub
  issue: a title, what happened, and the details that go with it — the
  version, how PHP IDE was installed, the distribution and desktop, the PHP
  language server and the last log lines (or the crash report). Everything
  is editable. **Open Issue on GitHub** opens the repository's issue form
  in the browser, filled in; when the text is too long for a link, the
  details go to the clipboard and the form says to paste them. **Copy
  Text** copies it all. Nothing is sent from the IDE.
- The crash notice shown after a crash has a **Report a Problem…** button
  that starts the same dialog with the crash report.
- **Beta** badges on what is new and less tested: the SQL Server, Oracle
  and ClickHouse data sources (data source dialog and the New menu of the
  Database tool window), Settings › JavaScript and TypeScript and the
  frontend servers' menu in the status bar.
- GitHub issue forms (bug report, crash or frozen window, feature
  request) and the repository's labels kept in `.github/labels.json`.
- The status bar shows the file's encoding. Its menu **reopens** the file
  in another encoding (the bytes stay, only how they are read changes) or
  **converts** it (the next save writes the new encoding): UTF-8, with or
  without BOM, UTF-16, and eleven legacy encodings (Western, Central
  European, Cyrillic, Japanese, Chinese, Korean).

### Fixed

- Files that are not UTF-8 open. A file with a byte order mark opens in
  its encoding; one that is neither UTF-8 nor binary opens as
  windows-1252 (ISO-8859-1), which keeps every byte, so it saves back
  unchanged. Files save in the encoding they were in; a character that
  encoding cannot store fails the save and leaves the file as it was.
  Find in Files searches these files, and Replace in Files and refactoring
  edits keep their encoding. A binary file says so instead of failing.
- Saving keeps what the file was: an executable such as `artisan` stays
  executable, its owner stays, a symbolic link stays a link (its target
  gets the text), and a file with hard links keeps them.
- Unsaved work kept for recovery can no longer come back in the wrong
  file. Killed while it wrote that folder, the IDE could pair one file
  with another file's text, and recovering would have put it there. A
  test now kills the IDE at random moments while it types and saves:
  every file on disk stays whole, and recovery brings back what was typed
  until the last autosave (every 2 s).
- The debug item of the status bar listens for Xdebug without a debug run,
  as its tooltip said (a click changed nothing): a page opened with the
  Xdebug browser extension, or a `php` started in a terminal, connects and
  stops at the breakpoints, one request after another, until it is
  stopped. Any IDE key is accepted; a taken port is said plainly. The
  Services tool window starts and stops the listener too, and a debug run
  started meanwhile uses it.
- A status bar menu no longer closes by itself, and a click on an item is
  no longer lost, when another item appears or goes before it
  ("Indexing…", progress of save actions, the Git branch).
- Notifications appear in the editor's bottom-right corner: they no longer
  cover the status bar, the tool window bar or an open tool window (an
  error stayed over the very item its message asked to use).
- The Inspections item of the status bar shows the active file's errors
  and warnings again (it never appeared), and opens Problems on the file.

## [0.29.0] — the Modeler meets the database (2026-12-09)

The modeler plan (PLANO-3X) is complete: a model now goes in and out
(Phase 40) and meets the database it describes (Phase 41).

### Added — import and export (Phase 40)

- **Import…** on a model (toolbar, and the Modeler tool window): tables
  from an SQL file or pasted SQL of any of the four databases, from a
  DBML file, or from a data source's schema with the tables to bring
  picked one by one. A table the model already has is imported under
  another name, replaces the model's or is left as it is; the preview
  names those tables first. What comes in is one undo step, laid out to
  the right of the model's tables and selected.
- **Export ▸** on a model and in the Modeler tool window: the model's
  SQL for its own database or another (with the notes on what that
  database lacks at the top of the file), Copy SQL and Copy as DBML; the
  diagram as PNG (opaque or transparent) or SVG, areas and notes
  included; the documentation as one HTML page with the diagram inside,
  or as Markdown with the diagram beside it — tables with columns, keys,
  references in both directions, indexes, enums and notes. Files go next
  to the model, named after it.

### Added — the model and the database (Phase 41)

- **Database ▸ Create in Database…** writes the model into a schema of a
  connected data source: the script is shown before it runs (D23), tables
  the schema already has are left alone unless chosen.
- **Database ▸ Synchronize with Database…** (as MySQL Workbench's
  Synchronize Model): the model beside a schema, compared by the engine
  of the schema comparison; for each table, update the database, update
  the model or leave it, and for a table on both sides each change can
  be left out. The database's side is one script, shown first (Open in
  Console runs it elsewhere); the model's side is one undo step. A
  read-only data source lets only the model change.
- **Diagram…** on a schema now opens the schema in the model editor (one
  editor, two sources, D39): the same canvas, Outline, Inspector, DBML
  panel, Arrange, Align, detail and exports. The tables change only
  through the table dialog, which runs DDL — New Table…, Modify Table…
  (double click), a relationship drawn with the Relationship tool, Open
  Data; the places are saved as they change in
  `.phpide/diagrams/<source>.<schema>.json` (the diagrams' file of
  Phase 26, still read). **Save as Model…** writes the schema and its
  layout to `database/<schema>.dbml` and opens it as a model.
- **Compare With…** takes a model of the project as its source, as the
  target's database would create it.

### Changed

- The schema diagram tab of Phase 26 is replaced by the model editor on a
  connected schema; Link Tables is the Relationship tool, the search is
  the Outline's filter.

### Fixed

- The table dialog opened from a model or a diagram showed only while
  the Database tool window was open; it now shows whatever is open.
- SQLite's rowid keys are compared as SQLite reports them, so a model and
  the SQLite schema created from it compare the same.
- Primary key columns of a model imported from SQLite are `NOT NULL` when
  written for the other databases (MySQL refused them).

## [0.28.0] — the Modeler (2026-12-09)

The database modeler becomes a tool of its own, like the HTTP Client
(PLANO-3X, Phases 37 to 39): models kept in the project as DBML, drawn
on a canvas from scratch, from an SQL dump of SQLite, PostgreSQL, MySQL
or MariaDB, or from a connected schema, with the DBML text beside the
canvas — no database needed.

### Added — the Modeler, a tool of its own (Phases 37 and 38)

- A model is a `<name>.dbml` file — the open format of dbdiagram.io, also
  read and written by ChartDB — with the places, sizes and view in
  `<name>.dbml.layout.json` beside it (sorted keys, whole units, so moving
  a table changes two lines in Git). Saving rewrites only what changed:
  untouched blocks stay byte for byte, blocks the IDE does not know are
  kept as they are.
- DBML reader and writer for the full syntax: refs in every form
  (inline, short, long, composite, with actions), enums, `TableGroup`
  areas with colors, sticky notes, partial tables, composite and
  expression indexes, checks, multi-line notes and comments; errors with
  line and column.
- The model to SQL for SQLite, PostgreSQL, MySQL and MariaDB, translating
  types and defaults from the model's dialect (enums as types, inline
  `ENUM` or a check; junction tables for N:M; MySQL's indexes on foreign
  keys; SQLite's rowid keys), and back: a model from a data source's
  schema or from **an SQL dump of any of the four databases** (pg_dump,
  mysqldump, mariadb-dump, `.dump`), the dialect detected. Checked by
  round trips on the four servers, real dumps included.
- **Modeler** tool window (right side): the project's models found by a
  background scan (again when the project changes on disk), grouped by
  folder, with New Model…, Import SQL…, rename, duplicate, Reveal in
  Project and delete. New Model… starts empty, from an SQL file,
  from pasted SQL, from a data source's schema or from an example, with a
  preview of what the SQL holds.
- The model opens in a tab of its own: Outline (tables, relationships,
  enums, areas, notes, with a filter), canvas and Inspector. Tools Select
  (V), Hand (H), Table (T), Relationship (R; 1:1, 1:N, N:M with a junction
  table), Area (A) and Note (N); drag from a column's handle to another
  table to create the foreign key (the column is added when needed, a
  warning when types differ); tables and columns renamed in place (F2, a
  double click on the header or on the column); a grid of 12 that drags
  and new items land on (the arrow keys move in finer steps); the Phase
  25 table dialog in model mode (Enter); multi-select, marquee,
  align and distribute, colors, collapse, copy and paste as DBML (SQL is
  pasted as tables), Copy as SQL, undo and redo, Ctrl+S, reload when the
  file changes on disk. Works without a project and without a data
  source.
- Measured on a 500-table model (release, CPU renderer): DBML read in
  15 ms, laid out in 7 ms, frames at a median of 4.1 ms (worst 9.2 ms)
  while panning — a CI step records it.

### Added — DBML side by side (Phase 39)

- A DBML panel beside the canvas (the `</>` button of the toolbar), in
  the IDE's own editor: DBML highlighting, completion (block keywords,
  column types and the model's enums, settings inside `[…]`, tables after
  `Ref:` and in areas, a table's columns after `table.`; Ctrl+Space),
  undo and redo of the typing.
- Text and canvas follow each other: a pause in typing reads the text
  into the model as one undo step (elements keep their identity, so the
  selection and the undo steps still recognize them); a change on the
  canvas writes the text again with the smallest change, and undoing it
  gives back the text as it was typed. A text that does not read is
  underlined where the reader stopped, with the reason under the editor,
  and the canvas keeps the model it had.
- Ctrl+click on a table's name shows it on the canvas; selecting a table,
  enum, area or note on the canvas takes the caret to its block.
- `.dbml` files are highlighted wherever they open, and opening one from
  the Project or Search Everywhere opens the Modeler (Open as Text in the
  Project's context menu opens the text).

### Fixed

- Shift+click (adding to a selection) no longer counts as a Shift tap:
  two quick Shift+clicks opened Search Everywhere.
- Chords kept by a panel (the HTTP Client tree, the data grid, the model
  canvas) are matched against the keymap's Ctrl as well as Command, so
  the IDE's own command no longer takes them first.
- The model canvas takes keys only when it has the keyboard (or nothing
  has): keys meant for another widget with the keyboard (the Project
  tree, the DBML editor) no longer switch its tools or delete its
  selection.

### Removed from the plan

- Laravel and Doctrine migrations generated from the schema compare
  (Phase 28 of the modeler plan), dropped on 2026-12-09: the IDE does not
  need that level of integration with a framework. The modeler stops at
  SQL — the migration script, opened in a console or run on the target.

## [0.27.0] — database modeler (2026-12-09)

The database modeler (PLANO-3X, Phases 24 to 27): tables created and
changed through a dialog with the DDL in sight, schema diagrams, and
schema comparison with a migration script, on SQLite, PostgreSQL, MySQL
and MariaDB.

### Added — database modeler (Phase 24)

- New crate `phpide-schema`: an editable table model (columns with
  identity, defaults and comments; primary, foreign and unique keys;
  indexes by column or expression, partial where the server has them;
  checks) read from the introspection, with the servers' differences of
  form removed (MariaDB's `int(11)` and JSON stored as `LONGTEXT`,
  PostgreSQL's `serial` and casts, MySQL's unquoted defaults, escaped
  checks and RESTRICT/NO ACTION).
- `CREATE`, `ALTER` and `DROP TABLE` for SQLite, PostgreSQL, MySQL and
  MariaDB from the smallest diff between two versions of a table; foreign
  keys always as table clauses in MySQL/MariaDB; in SQLite, what `ALTER
  TABLE` cannot do rebuilds the table (create, copy, swap, indexes and
  triggers again), shown in full.
- The DDL is checked by a round trip on the four servers (create, and
  every kind of alter, read back to the same model), in the `database` CI
  job.
- SQLite's introspection keeps each index's `CREATE INDEX` text.

### Added — schema comparison and migration (Phase 27)

- Compare With… on a schema opens a comparison tab: the source (a schema
  of any data source, or a DDL file) against the target (a schema of any
  data source). Tables are sorted into those to create, to change and
  only in the target; each change can be picked or left out, and a column
  that only changed its name is offered as a rename (refused, it becomes a
  drop and an add). Dropping a table is never picked by default.
- The selected table's DDL on both sides, line by line; the migration
  script, written in an order every server accepts (changes to existing
  tables, new tables, new foreign keys, drops), editable, opened in a
  console or run on the target (D23). The target is read again and
  compared after the run.
- DDL files (`pg_dump --schema-only`, `mysqldump --no-data`, SQLite's
  `.schema`, the modeler's own) are read into tables: `CREATE TABLE`,
  `CREATE INDEX`, `ALTER TABLE … ADD CONSTRAINT`, identities and
  `COMMENT ON`.

### Added — schema diagrams (Phase 26)

- Diagram… on a schema in the Database tool window opens a tab with the
  tables as boxes (columns, types, key marks) and the foreign keys as
  lines with crow's foot cardinality, drawn by the IDE itself. Hovering or
  selecting a table lights its relations and fades the rest.
- Arrange lays the tables out in layers (referenced tables to the left);
  boxes are dragged by hand; the layout and the detail (all columns or
  keys only) are kept in `.phpide/diagrams/<source>.<schema>.json`, shared
  with the project. Tables new in the database get a place when the schema
  is read again; removed ones go, with a notice.
- Zoom (Ctrl+scroll or pinch), pan (scroll or drag the background), fit to
  window, a minimap when part of the diagram is out of sight, and Find a
  table. Double click opens Modify Table…; New Table and Link Tables (two
  clicks: the referencing table, then the referenced one) go through the
  table dialog with the foreign key filled in.
- Export as PNG (the snapshot renderer) or SVG, next to the diagram's file.
- A 500-table schema pans in 1.0 ms per frame (median, release build).

### Added — table editor (Phase 25)

- Database tool window: New › Table… on a schema and Modify Table…
  (Ctrl+F6) on a table, for SQLite, PostgreSQL, MySQL and MariaDB. Tabs
  for columns, keys, foreign keys, indexes and checks; the DDL preview is
  always in sight and follows every change (a renamed column is a rename,
  and its keys, indexes and checks follow it). Execute runs the script in
  one transaction on SQLite and PostgreSQL; MySQL and MariaDB ask first
  and run it statement by statement, stopping at the first error. The
  server's error stays in the dialog with the statement that failed;
  read-only data sources refuse; Open in Console opens the script instead.
- The dialog is the first component in Model–View–Update form; its
  common types (`modeler/mvu.rs`) are the ones the rest of the interface
  will adopt.

## [0.26.0] — limitations removed (2026-12-09)

The known limitations of the HTTP Client, the databases and the frontend
support were removed in code (the frontend section below ships in this
release too).

### Added — HTTP Client

- HTTP/2 (ALPN `h2`; `h2c` by prior knowledge or `Upgrade`) and HTTP/3
  (QUIC, chosen or announced by `Alt-Svc`, falling back to TCP), per
  request (`httpVersion`), collection (`http.version`) or IDE preference;
  the response shows the protocol (L-22).
- Custom CA certificates (added to or replacing the system's roots) and
  client certificates per domain — PEM (plain, encrypted PKCS#8 or
  OpenSSL's traditional encryption) and PKCS#12/PFX — read from Bruno's
  `clientCertificates` and edited in Collection Settings › Client
  Certificates or the HTTP Client Preferences (L-23).
- Proxies from the collection (both of Bruno's formats) and the IDE: HTTP
  (absolute form and CONNECT), HTTPS, SOCKS4/4a/5/5h with credentials, PAC
  files evaluated in the embedded QuickJS, WPAD auto-detection and the
  GNOME proxy settings; bypass lists with wildcards, ports and CIDR
  ranges (L-24).
- Every auth mode Bruno stores is now sent: NTLM (NTLMv2 with MIC,
  channel binding and SPN, wrapped in SPNEGO for `Negotiate`, also for
  proxies; NTLMv1 only behind an opt-in preference), AWS Signature v4
  (keys, `~/.aws` profiles, `credential_process`, AssumeRole with an MFA
  prompt, SSO with token refresh, ECS/EKS containers, IMDSv2 and the
  SDKs' default chain), OAuth 1.0a (HMAC, RSA with passphrase-protected
  keys, PLAINTEXT), WSSE and Akamai EdgeGrid; Digest gained `auth-int`,
  `userhash` and SHA-512-256. Copy as cURL uses curl's own `--ntlm`,
  `--proxy-ntlm`, `--digest` and `--aws-sigv4` (L-25).
- Large responses: no size cap — bodies above a configurable threshold
  (64 MiB by default) go to a temporary file and are shown, searched and
  pretty-printed a page at a time; large text and JSON stay fast
  (virtualized lines, background formatting, a lazy JSON tree); image
  preview for PNG, JPEG, animated GIF, WebP, BMP, ICO and SVG; binary
  examples are saved as Bruno saves them (L-26).
- The session survives restarts, per collection: cookies, OAuth 2 tokens,
  "Verify TLS", runtime variables and values set by scripts;
  `bru.setEnvVar(…, {persist: true})` writes the environment file as Bruno
  does. Collection › Session (Cookies, Tokens)… shows and clears them
  (L-27).
- Collections at any depth (honoring `.gitignore` and configurable
  excluded folders), nested collections listed on their own, Open
  Collection… for a folder outside the project, and drag and drop between
  collections, converting between `.bru` and YAML (L-28).
- Scripts load npm packages from the collection's `node_modules`
  (CommonJS and ESM) and the collection's own files, with Node built-ins
  in the embedded QuickJS: `path`, `url`, `util`, `buffer`, `events`,
  `stream`, `fs` (limited to the collection), `zlib` (gzip, deflate,
  Brotli) and `crypto` in pure Rust (hashes, HMAC, KDFs, RSA, ECDSA,
  EdDSA and DSA signatures, RSA encryption, AES and ChaCha20 ciphers,
  ECDH, X25519, X448 and Diffie-Hellman, X.509 certificates, WebCrypto),
  checked both ways against Node 26; `fetch`, `axios` and `node-fetch`
  through the IDE's transport; `bru.sendRequest`, `bru.runRequest`,
  `bru.cookies`, `bru.getSecretVar`, global environments, `chai.use` and
  `jsonSchema`; time and memory limits per collection (L-29).
- Collection runs as `bru run` 4.4 does them: the CLI's order for nested
  folders, iterations from CSV/JSON data files, JUnit/HTML/JSON reports,
  `--parallel`, tags, `--tests-only`, the reporter's skip options and a
  duration for every assertion and test; parity checked against the Bruno
  CLI in CI (L-30).
- GraphQL: completion of arguments, values, variables, directives and
  fragments; validation with graphql-js 16's rules and messages (also of
  the variables' JSON); the schema kept between sessions and loadable from
  SDL or introspection JSON (L-31).
- Key/value tables (headers, parameters, form fields, variables,
  environments, assertions, multipart) behave as a grid: row selection,
  copy and paste as TSV or `Name: Value` lines, keyboard editing, and
  Bruno's Bulk Edit (L-32).

### Added — databases

- TLS: `verify-full` for MySQL through SSH tunnels, passphrase-protected
  client keys, `verify-ca` for SQL Server; Microsoft Entra ID sign-in for
  SQL Server (interactive, password, service principal, Azure CLI, access
  token).
- Oracle: the IDE downloads and sets up the Instant Client itself.
- Dump and restore built into the IDE for SQL Server, Oracle and
  ClickHouse; ClickHouse rows edited and deleted in the data editor, and
  ClickHouse execution plans with the processors' profile.
- MariaDB JSON columns, Explain Analyze of UPDATE/DELETE on MySQL, whole
  Redis values and live streams (MONITOR, SUBSCRIBE), MongoDB system
  collections, and a MongoDB console that runs mongosh JavaScript.
- SQL consoles: Fetch More reads on from the result left open on the
  server instead of running the query again (L-17).

### Removed — Windows-only code

- PHP IDE runs on Linux and macOS only; there is no Windows version. Gone:
  the Windows CI job, SQL Server Windows logins (`authentication=windows`,
  `ntlm`, `integrated` now say they are not supported; tiberius without
  `winauth`), the `127.0.0.1` port end of the Redis/MongoDB TLS bridge
  (the Unix socket is the only one), the Windows Node.js and Oracle
  Instant Client downloads (`win-x64.zip`, `%LOCALAPPDATA%`, `.exe`/`.cmd`
  programs, `taskkill`), `cmd /C start` and `az.cmd` for Entra ID, the
  non-Unix fallbacks of the terminal, the LSP and the host checks, and the
  backslash-to-slash rewriting of the host's paths.

## [Unreleased] — frontend and Services (2026-12-01)

### Added

- Frontend language servers in the default build: the project's
  TypeScript (TypeScript 7's own server, `tsc --lsp --stdio`, run from its
  native executable; typescript-language-server for TypeScript 6 and
  older) and the vscode HTML and CSS servers. Every feature they offer,
  routed by file: completion, diagnostics (pulled from the servers that
  use `textDocument/diagnostic`), quick documentation, parameter info, go
  to declaration/implementation/type/source definition, find usages, call
  hierarchy, rename, quick fixes, refactorings and source actions in
  Alt+Enter, Optimize Imports (Ctrl+Alt+O), Reformat Code on the file or
  the selection, format on type, code lenses, inlay hints, semantic
  highlighting, folding, extend selection, the Structure tool window and
  File Structure, Go to Symbol across PHP and TypeScript, JSX tag names
  edited in pairs, and the imports of other files updated when a file or
  folder moves in the Project view.
- The project's linters and formatter beside the language server: ESLint,
  Biome, Oxlint, Oxfmt and dprint, started when the project configures and
  installs them. Each server keeps its own problems (a linter no longer
  erases TypeScript's errors) and offers its own fixes; one formatter per
  file (Biome, Oxfmt or dprint when configured, else the language server).
  A project formatted by Prettier is not reformatted.
- Actions on save for JavaScript and TypeScript (organize imports, fix what
  the linters can fix, reformat) and format while typing, off by default,
  in Settings › Languages & Frameworks › JavaScript and TypeScript, which
  also lists the servers in use with their logs.
- A status bar item for the frontend servers of the active file, with
  Restart, each server's log and the settings.
- Prettier runs from the project's `node_modules` (Prettier 2 and 3, its
  configuration, plugins, `.prettierignore`) through a Node helper: Reformat
  Code (file or selection), reformat on save and format on type, for every
  file type Prettier formats (L-41).
- Installing what is missing, from the status bar, Settings and Services:
  typescript-language-server and the vscode servers into the IDE's folder
  (pinned versions, Update for the newest), the project's tools into its
  `devDependencies` with its package manager after confirmation, and
  Node.js (official LTS, SHA-256 checked) when the system has none; with
  progress, Cancel and the servers restarted after (L-43).
- Format on type with whoever formats the file (Biome's own on-type
  formatting, else the statement, block or line as a range: TypeScript 6
  servers, dprint, Oxfmt, Prettier); actions on save on every save (Save
  All, before Run/Debug and Git commands, on close) in the background,
  with progress, Cancel and a configurable timeout (L-46).
- Imports updated when files move outside the IDE too (`git mv`, `mv`, a
  file manager, a copy and delete): the watcher pairs the moves (folders
  included), the TypeScript server is asked, and the update is offered in
  a notification — or applied at once, or never, in Settings ›
  JavaScript and TypeScript (L-44).
- Moves made while the IDE was closed are found when the project opens
  (the IDE keeps the signature of each file it follows between sessions;
  in a Git repository, Git's staged renames and deleted/untracked pairs,
  also when the window gets the focus back) and offered the same way, once
  (L-44).
- References no language server updates follow moves too, in the same
  offer and undo step: `@import`, `@use`, `@forward` and `url()` in CSS,
  SCSS, Sass and Less; `src`, `href` and `srcset` in HTML; imports, styles
  and markup of Vue, Svelte and Astro components; imports of styles and
  assets in JavaScript and TypeScript — in the files that point to what
  moved and inside what moved (L-44).
- Moving files no longer waits for the server (the window used to freeze
  up to 2 s): the files move at once and their imports follow when the
  answer comes, with progress and Cancel in the status bar and a
  configurable timeout; edits computed for a text typed on meanwhile are
  asked again (L-44).
- Linked editing of tag names follows the server's ranges and word
  pattern in JSX and HTML: several carets at once, pastes (the name is
  copied up to the space or `>` that ends it), fragments (`<>`/`</>`);
  the copy is in the same undo step as the typing (L-45).
- Toasts can carry buttons (the offer to update imports).
- Services tool window (Alt+8) out of the `experimental` feature: the
  language servers (restart, log), runs (show, stop, rerun), the Xdebug
  listener and debug session (stop), commands of the Run panel (stop),
  connected data sources (open, disconnect) and the file watcher.

### Removed

- The "Deploy" status bar item, Settings › Deployment, the Remote Host tool
  window and the Remote Development tab of the Welcome screen: none of them
  deployed or connected anything.

### Fixed

- typescript-language-server 6 refused the `--tsserver-path` option the IDE
  passed, so the TypeScript server never started; the project's
  `tsserver.js` now goes in `initializationOptions`.
- Every document was opened in the language servers as PHP (`languageId`).
- Frontend servers never heard that a file was closed, and kept running for
  the previous project after switching or closing it.
- A JavaScript, TypeScript, HTML or CSS file changed outside the IDE was not
  reloaded in its tab.
- `workspace/configuration` answered `null` to every server; the ESLint
  server needs its settings there and linted nothing.

## [Unreleased] — 2.x

Phases 17 to 22, and the Flatpak terminal (2026-11-29 and 30).

### Added

- SQL Server, Oracle and ClickHouse (Phase 21): data sources in the
  dialog (SQL Server's named instance, Oracle's service name and role such
  as SYSDBA), with TLS and SSH tunnels like the others; the explorer with
  their schemas, tables, views, columns, keys, indexes, triggers, routines
  (Oracle packages too) and sequences, and each object's DDL as the server
  writes it (SQL Server's module text, Oracle's `DBMS_METADATA`,
  ClickHouse's `SHOW CREATE`); consoles in their dialects (T-SQL batches
  split at `GO`, PL/SQL blocks ended by `/`), with completion, Cancel and
  execution plans (SQL Server's XML showplan, Oracle's `EXPLAIN PLAN` with
  the actual rows and times when the session may read the V$ views,
  ClickHouse's `EXPLAIN` with the indexes used); the data editor and
  import on SQL Server and Oracle. SQL Server speaks TDS in Rust (SQL
  logins); Oracle loads the Oracle Client (Instant Client) when the first
  connection opens, from `/opt/oracle`, `/usr/lib/oracle` or
  `PHPIDE_ORACLE_CLIENT`, and says what to install when it is missing;
  ClickHouse goes over its HTTP interface, Auto-commit only (it has no
  transactions), its tables read in the data editor without changing rows
  in place.
- Data editor (Phase 17): "Open Data" (F4) shows a table in the data grid
  in place of the editor, with WHERE and ORDER BY fields (column names
  complete), pages of 100 to 5000 rows and an explicit Count. Cells, new,
  cloned and deleted rows wait as pending changes, highlighted and with the
  SQL they become, until Submit (Ctrl+Enter), which runs in one
  transaction and points at the row that failed. The value panel shows
  long text, JSON, binary (hexadecimal, with an image preview) and dates;
  Copy As writes CSV, TSV, JSON, INSERT, UPDATE, Markdown and HTML; TSV/CSV
  pasted becomes new rows. Foreign keys are followed both ways.
- Export, import, dump and restore (Phase 18): a table, a query's result,
  the page or the selection exported to a file (streamed, with a count and
  Cancel) or the clipboard; CSV/TSV/JSON files imported into an existing
  table or a new one with the types inferred and editable; dump and
  restore of a database, schema or table with `pg_dump`, `pg_restore`,
  `psql`, `mysqldump` and `mysql`, the command line shown and editable,
  their output in the dialog, a warning when the tool is older than the
  server, and the password in a 0600 file that is removed afterwards.
- Redis and MongoDB (Phase 22): data sources with TLS (`sslmode`, CA,
  client certificate) and SSH tunnels like the other databases. The explorer
  shows Redis databases and their keys, read with SCAN a page at a time,
  grouped by `:`, with a key pattern; and MongoDB databases, collections,
  views and indexes. A Redis key opens in a tab by type (string, hash,
  list, set, sorted set, stream) with editing, TTL, rename and delete; the
  Redis console answers like redis-cli, completes the commands and keeps a
  history. A MongoDB collection opens with `find` (filter, projection,
  sort; the shell's `ObjectId(…)`/`ISODate(…)` syntax works too) or a
  pipeline, as a grid or a tree, with Count and Explain (the index used,
  or a warning for a collection scan); documents are edited as JSON
  keeping their number types, inserted, cloned and deleted. Both export
  and import JSON (Redis keys with their type, TTL and bytes; MongoDB as
  relaxed or canonical extended JSON, an array or one document per line).
  A read-only data source runs only commands that read.
- HTTP Client (Phase 19), in the style of Bruno and out of
  `experimental`: Bruno collections in both of Bruno's formats
  (OpenCollection YAML and `.bru`) are read and written changing only what
  was edited, so they keep opening in Bruno. The HTTP Client tool window
  lists the project's collections — folders, then requests with their
  method — and creates collections (YAML by default), folders and
  requests, renames, deletes (after asking) and reorders them (Move
  Up/Down, Alt+Shift+Up/Down, writes `seq` as Bruno does). Collection
  folders and request files have their own icons in the Project tree.
- Requests open in tabs in place of the editor: method; URL with its
  `{{variables}}` colored and their values on hover (secrets masked);
  query and path parameters kept in step with the URL; headers; body
  (JSON with Format, text, XML, form, multipart with files, GraphQL,
  file); auth (inherited from the folder or collection, Basic, Bearer,
  API Key, OAuth 2 with client credentials, password, or authorization
  code with PKCE through the browser, and Get Token); request variables;
  timeout and redirects. Send (Ctrl+Enter) runs in the background with
  Cancel, over HTTP/1.1 with rustls and the system's certificates,
  gzip/deflate, redirects, the system proxy (`HTTP_PROXY`, `HTTPS_PROXY`,
  `NO_PROXY`) and a cookie jar for the session. Ctrl+S saves the request,
  and closing its tab saves it too.
- The response: status, time and size; the body pretty-printed (JSON,
  XML, HTML) with search, raw, as a JSON tree that folds, or a PNG
  preview; headers; cookies set and the session's jar; a timeline with
  DNS, connection, TLS, waiting and download times, redirects and the
  request as sent; Save to File.
- Environments are edited in a dialog and chosen above the request; a
  secret variable's value stays in `.phpide/http.local.json` (this machine
  only, 0600, added to `.gitignore`) and never goes in the collection.
  Variables come from the collection, folders, environment, request,
  `{{process.env.NAME}}` (the collection's `.env`) and dynamic ones
  (`{{$guid}}`, `{{$timestamp}}`…).
- Import a Postman collection (v2.0/v2.1) or a request from a curl
  command (also by pasting it into the URL field); Copy as cURL, PHP
  (Guzzle) and PHP (ext-curl). CI runs the collections the IDE writes
  with the Bruno CLI.
- Scripts, assertions and tests (Phase 20), as Bruno runs them: the
  pre-request and post-response scripts and the tests of the collection,
  its folders and the request run in an embedded JavaScript engine
  (QuickJS, nothing to install), in the collection's script flow
  (sandwich or sequential), with Bruno's `req` (URL, method, headers,
  body, timeout — before the variables are replaced), `res`, `bru`
  (runtime and environment variables, `setNextRequest`, the runner's skip
  and stop, `sleep`, `interpolate`…), `test`, Chai-style `expect` and
  `assert`, `console`, timers and `btoa`/`atob`; Node modules
  (`require`) are refused with a clear message. `vars:post-response` and
  the declarative assertions (`eq`, `in`, `contains`, `matches`,
  `between`, `isJson`… — all of Bruno's operators) run after the
  response. A script is stopped after 30 s, and an error names the script
  and its line. Variables set by scripts live for the session (Clear
  Runtime Variables) and appear among the variables in force.
- The request tab has Script, Assert and Tests sections, and post-response
  variables under Vars; the response's Tests section lists the
  assertions and tests that passed or failed, the scripts' errors and the
  console. Collection Settings and Folder Settings edit what their
  requests inherit: headers, auth, variables, scripts, tests and docs.
- Collection and folder runs (Phase 20): Run Collection / Run Folder in
  the HTTP Client, or an HTTP Collection run configuration (environment,
  folder, delay, stop at the first failure), run in the Run tool window's
  test tree — a suite per folder and request, a test per assertion and
  `test()` — with the run's log and a summary; Rerun, Stop and Rerun
  Failed Tests (only the requests that failed); a failed check opens its
  request. CI runs a collection with scripts, assertions and tests in the
  Bruno CLI and in the IDE and compares the results.
- Digest authentication (MD5 and SHA-256, `-sess`, `qop=auth`).
- The HTTP Client tree moves requests and folders by drag and drop (into
  a folder, or before a sibling) and also lists the collections of
  attached projects.
- GraphQL: Fetch Schema reads the endpoint's schema by introspection, and
  the query editor completes the fields of the type at the cursor (typing
  or Ctrl+Space), with their arguments and types.

### Changed

- README: rewritten, with screenshots the IDE renders itself from a demo
  project (`cargo test -p phpide-ui readme_screenshots -- --ignored`).
- HTTP Client: the response headers are shown in the data grid (select,
  copy as TSV, resize columns).
- Flatpak: the Terminal opens the user's shell on the host through
  `host-spawn` (bundled), with job control, Ctrl+C/Ctrl+Z, resize, the
  working folder followed and no process left behind.
- Redis and MongoDB TLS goes through a bridge of the IDE's own with the
  rustls setup of PostgreSQL and MySQL, so every `sslmode` means the same
  for all five drivers: `verify-ca` checks the chain and not the name,
  `prefer` uses TLS when the server speaks it, a client certificate and
  key can be set (two files, or one PEM with both), and `verify-full`
  through an SSH tunnel checks the server's own name, not the tunnel's
  `127.0.0.1`. A failure says what went wrong (a certificate for another
  name, an unknown CA, a client certificate wanted or refused) at once,
  where MongoDB used to wait for its server selection timeout. MongoDB's
  own TLS options in a pasted URL (`tls=true`, `tlsCAFile`,
  `tlsCertificateKeyFile`…) are read as the data source's. The local end
  is a Unix socket in a folder only the user can open.
- Flatpak: runtime 26.08 (24.08's support ended in September 2026).
- Releases: a `v*` tag publishes a GitHub release with the .deb, the
  AppImage, the Flatpak and a `SHA256SUMS`, its text taken from the tag's
  message; every push to `master` that passes the CI replaces a `nightly`
  pre-release with the same packages under fixed names. The version of the
  packages and of the binary (`--version`, About) comes from the tag
  (`scripts/release-version.sh`, `PHPIDE_VERSION`) instead of always being
  the crate's 0.1.0. The Flatpak bundle names Flathub as its runtime's
  source, so installing it also installs a missing runtime.

### Fixed

- Flatpak build: `flatpak-builder` has no `--build-args` option, so the
  CI's Flatpak job (tags only) could not build; the network for cargo is
  now a build-arg of the module in the manifest. A local build no longer
  copies `target/`.
- Completion popup: the rows after the first were laid out to the right of
  the first, outside the popup, and a list that opened on "Loading…" (and
  the documentation beside it) stayed 64 px tall.
- Side-by-side diff: a band at the bottom stayed empty and the scroll went
  past the end of the file.
- The first change to any file after opening a project announced
  "composer.json updated" (or the missing `vendor/`) and replaced the status
  line's message; and a change to `composer.json` alone was not noticed.
- Run tool window: a long command line ran into the "exit code" at the
  right; it is cut with an ellipsis now (the whole line on hover).
- HTTP Client: a scan of the collections that started before a change made
  in the IDE (a new request, a rename, a move) could finish after it and
  bring the tree back to how it was; such a scan is dropped and made again.
  Changes to `.bru`, YAML and `bruno.json` files alone now reach the HTTP
  Client (the tree and the open request tabs).

## [Unreleased] — 1.2

Phase 12, minimap (2026-11-25).

### Added

- Minimap to the right of the text, on by default: the file in small with
  the theme's syntax colors, drawn in blocks of 256 lines on a worker
  thread (only the blocks on screen; an edit redraws the blocks it
  touched). It scrolls with the editor; a click centers that line and
  dragging scrolls. Problems, Git changes, search results and the
  selection are marked on it (and leave the scrollbar while it is on).
- View › Minimap, and Settings › Editor › General | Appearance › Minimap:
  width (narrow, normal, wide), characters or blocks, slider always or on
  hover.
- `editor_pipeline` measures the 54k-line file with the minimap too.

Phase 13, Terminal tab (2026-11-25).

### Fixed

- Closing the last Terminal tab started a new shell at once, and a shell
  that exited left its tab behind. Now a tab closes when its shell exits,
  and when the last one goes the Terminal tool window hides and starts
  over: opening it again starts a new shell.

Maintainer requests before Phase 14 (2026-11-26).

### Added

- New in the Project view (Alt+Insert) creates files from templates, as
  in PhpStorm: HTML (an HTML5 skeleton with `<head>` and `<body>`), PHP
  class/interface/trait/enum with the PSR-4 namespace of the folder,
  PHPUnit test, JavaScript, TypeScript, stylesheet, JSON, XML, YAML,
  Markdown and SQL files; and, with no name to type, `composer.json`,
  `package.json`, `tsconfig.json`, `phpunit.xml`, `Dockerfile`,
  `compose.yaml`, `.editorconfig`, `.gitignore` and `.env`. The list
  scrolls and typing filters it.
- Markdown editor: a formatting toolbar (headings, bold, italic,
  strikethrough, inline code, code block, link, image, bulleted, numbered
  and task lists, quote, table, horizontal rule) and a live preview beside
  the text, instead of it or hidden (the choice is kept). The preview
  follows the editor's scroll, highlights fenced code, shows tables, quotes,
  nested lists and local PNG images; its task boxes tick the task in the
  text, a double click puts the caret on the block's line, and links open
  (web addresses in the browser, other files in the IDE, `#anchors` in the
  preview). Enter continues lists and quotes (an empty item ends the list),
  Ctrl+B and Ctrl+I make bold and italic text, and the headings make the
  structure (Structure tool window, File Structure).

### Changed

- The breadcrumbs above the editor are gone: they changed height as the
  caret moved (on column 1 of an empty line, for one) and the editor below
  jumped. The class and method at the caret now follow the file in the
  navigation bar at the bottom, which keeps its height; a click there
  puts the caret on that line.

## [Unreleased] — 1.1

Phase 11, PHPantom as the PHP engine (2026-11-25).

### Added

- PHPantom 1.1.0 ships with the IDE as `<prefix>/lib/phpide/phpantom_lsp`
  (separate process; .deb, AppImage and Flatpak), with its license and the
  phpstorm-stubs one. `scripts/fetch-phpantom.sh` downloads the release
  pinned in `third_party/phpantom.lock` and checks its SHA-256; `--update
  VERSION` pins another one.
- Settings › PHP › Language Server: Automatic, PHPantom, intelephense,
  phpactor or a custom command, for every project or for this project only
  (`.phpide/project.json`); the server in use with its version and path;
  Restart, Show Log and Open `.phpantom.toml`.
- Indexing progress in the status bar ("PHPantom: Full index… 42%") and in
  the Event Log.
- Go to Super Method (Ctrl+U), Type Hierarchy (Ctrl+H) and Call Hierarchy
  (Ctrl+Alt+H) in a new Hierarchy tool window, Extend/Shrink Selection
  (Ctrl+W / Ctrl+Shift+W), code lenses after declarations ("2 references",
  "2 implementations"; a click lists them) and document links (Ctrl+click
  on a `require` path opens the file).
- Go to Implementation lists every implementation when there are several.
- The excluded folders and the PHP file types reach PHPantom at startup
  and whenever they change; attached projects are workspace folders.
- A crashed server is started again after 1, 2 and 4 seconds; after three
  restarts in five minutes the IDE stops and says so.

### Fixed

- `initialized` was sent with `null` parameters: PHPantom ignored it and
  never indexed the project.
- Semantic tokens past the first line were placed one line-offset too far
  (and could panic on short files).

Phase 10, icons and menus (2026-11-25).

### Added

- Editor context menu: a right click in the text offers context actions,
  Cut/Copy/Paste, Copy Path/Reference, Go To (Definition, Implementation,
  Type Declaration, Usages), Refactor › Rename, Reformat Code, Run and Debug
  of the file, breakpoint and bookmark, Git (Annotate with Git Blame, Show
  History, Compare with HEAD, Rollback) and Open In. Items that need a
  language server appear only when the server offers them. A right click
  on the gutter toggles a breakpoint or a bookmark on that line.
- Icons in the main menu, Find Action and Search Everywhere, from one list
  per command; menus keep the icon column, so items line up.
- Check marks and boxed icons for on/off items (tool windows, Project view
  options) and for the chosen entry of a list (scope, sort order, file
  type, line separator, indentation, PHP level, themes, run configurations).

### Changed

- Every menu uses the same rows: the main menu, the tool window Options
  and Move To menus, the Project view Options and scope menus, the status
  bar popups, the color scheme actions, the branch popup, the run
  configuration selector and Quick Switch Scheme.
- Project view Options stays open while settings are switched, so several
  can be changed in a row.

### Fixed

- Menus built from the new rows opened as wide as egui's default area
  (600 px) instead of as wide as their items.
- A right click on the editor while its menu was open only closed the menu;
  it now opens again where the click landed.
- Frontend language servers (TypeScript, HTML, CSS) got edits only once
  per frame, after the requests made in it: completion while typing could
  answer for the text before the last keystroke. Every request now sends
  the pending edits first, as for PHP, and only changed buffers are copied.
- The TypeScript gate asked for completion before tsserver had loaded the
  project and failed on the answer it gets then (CI, `experimental`).

## [1.0.0] — release candidate, awaiting the tag

Phase 8, hardening (2026-11-24).

### Added

- Recovery of unsaved changes: open buffers are saved to a recovery folder
  while they change and offered back after a crash.
- Error log with rotation (Help › Show Log, Show Log in Files) and a local
  crash report shown once on the next start.
- Accessibility: every control has a name for screen readers; Tab order in
  dialogs; a commit can be made with the keyboard only.
- Project view: Mark Directory as Sources / Tests / Excluded; file nesting
  with editable rules; file size and date; indent guides; Quick Preview on
  Space; scope views (Open Files, Changed Files, Production, Tests).
- Home: project groups, project icons (`.phpide/icon.png`) and initials
  avatars; a default project directory for New Project and Get from VCS.
- Replace in Files (Ctrl+Shift+R) with a folder scope and a file mask;
  Find in Files and Replace in Files on folders from the Project view.
- Search Everywhere: file-type filter and non-project items (vendor/,
  node_modules/, excluded folders).
- Recent Locations (Ctrl+Shift+E).
- Editor tabs: which tab activates after closing, placement (top or none),
  close button position, alphabetical order.
- Color schemes: duplicate, rename, delete, export and import.
- Configurable keymap (Settings › Keymap); Alt+Enter in Find Action
  assigns a shortcut.
- Line separator per file, shown and converted from the status bar.
- Packages: .deb, AppImage and Flatpak; desktop entry, AppStream metadata
  and app icon; `phpide --version` and `--help`.
- CI: fmt, clippy, all tests in parallel, frozen-feature tests, snapshot
  artifacts, packages, releases on tags.

### Fixed

- Debugger: Stop or Detach right after Resume could be lost, leaving the
  session hanging; a Stop queued behind another command ended as a lost
  connection.
- Go to Definition, Implementation and Type Declaration did nothing when
  the server answered with `LocationLink`s, which this client invites by
  declaring `linkSupport`; both answer forms are read now.
- View Breakpoints grew taller every frame until its top and bottom edges
  left the window; the list and details now have a fixed height.
- Context menus (Project view, editor tabs, Home, Commit, Git log and
  branches, diff, Debug variables and watches, Terminal) show icons on
  their items (Cut, Copy, Paste, Rename, Delete…), and submenus line up
  with the other items.
- The Structure tool window was empty without a language server: it now
  lists classes, interfaces, traits, enums, functions, methods, properties
  (constructor promotion included), constants and enum cases from the
  syntax tree, and uses the server's answer when there is one. File
  Structure (Ctrl+F12) works the same way. An empty window says why.

### Changed

- Ctrl+Shift+F is Find in Files (it toggled the Find tool window; Alt+3
  still does).
- The Wayland app id is `io.github.tavaresgerson.PhpIde`, matching the
  desktop entry.

## Earlier phases

Phases 0 to 7 (foundation, design system, the new editor, the shell, PHP
intelligence, run/debug/test, Git) are described in
[docs/ROADMAP.md](docs/ROADMAP.md).
