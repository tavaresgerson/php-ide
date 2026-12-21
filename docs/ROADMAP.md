# Roadmap

PHP IDE is reworking its UI layer and editor. The back-end crates (LSP
client, DBGp, PHPUnit, Git, process execution, core) are kept; the editor and
the shell are rebuilt. Each phase closes only with a screenshot, an
interaction test and a measurement — a ticked box without that evidence does
not count.

## Order of work (2026-12-09)

1. **Database modeler — done (2026-12-09).** Part 1 (Phases 24–27)
   shipped in `v0.27.0`; Part 2, the modeler as a tool of its own like
   the HTTP Client (Phases 37–41), in `v0.28.0` (37 to 39) and after it
   (40 and 41): models kept in the project as DBML, drawn from scratch or
   imported from a database, an SQL dump or another DBML, exported as SQL,
   images and documentation, and synchronized with a database; a connected
   schema opens in the same editor. The Laravel and Doctrine migrations
   (Phase 28) were dropped on 2026-12-09 — the IDE does not need that
   level of integration with a framework. It is new code in a crate and a
   UI module of its own (`phpide-schema`, `phpide-ui/src/modeler/`),
   written from the start with the stabilization's code rules (D33–D35).
   See [3.x](#3x).
2. **Stabilization — Phases 29–36, started on 2026-12-09; the feature
   freeze (D26) is in effect:** a feedback channel, data integrity,
   robustness, code rules, the refactor to Model–View–Update, lean files
   and English documentation. Until the exit criteria hold, only fixes,
   security, packaging, tests and refactoring that keeps behavior are
   merged; `v1.0.0` is tagged when they hold. See
   [Stabilization](#stabilization--phases-29-to-36-after-the-modeler).
3. **Everything else — after the freeze ends:** Phase 23 (WebSocket and
   gRPC), the open limitations and the items under "Not scheduled yet", in
   an order chosen then.

Releases stay `0.x` until the stabilization ends: `v1.0.0` is its last
step (D27, decided on 2026-12-10); the 3.0 to 3.3 cuts of the modeler
plan are milestones, not tags. The detailed plans are in the claude.ai
project, in Portuguese: `PLANO-3X.md` (modeler) and
`PLANO-ESTABILIZACAO.md` (stabilization); open defects in `PROBLEMAS.md`,
limitations in `LIMITACOES.md`.

## Decisions

- **Toolkit:** stay on Rust + egui/eframe; upgrade egui to the current stable
  release at the start of Phase 1.
- **Editor:** a custom widget (`phpide-editor` crate) replaces `egui::TextEdit`:
  rope as source of truth, only visible lines rendered, grouped undo,
  multi-cursor, incremental tree-sitter highlighting.
- **Scope of v1.0:** what is in the default build when the freeze starts
  (Phase 29): PHP editing, intelligence, run/debug/test and Git (the core,
  done on 2026-11-24), the 2.x database tools and HTTP Client, the
  frontend language servers and the database modeler. SQL Server, Oracle,
  ClickHouse and the frontend servers carry a Beta badge (D28). Only the
  Welcome screen's Plugins and Learn tabs remain frozen behind the
  `experimental` Cargo feature. The Database tool window and the HTTP
  Client left it with the Phase 15 and Phase 19 gates (2.x); the frontend
  language servers and the Services tool window on 2026-12-01; Remote
  Host, Deployment and the Remote Development tab were removed that day
  (they did nothing). Frameworks, Docker and AI were never started.
- **Platform:** Linux only, X11 and Wayland (D32, 2026-12-08: the code
  that existed only for Windows was removed). macOS is not planned.
- **Distribution:** GitHub releases only (D31, 2026-12-08): the `.deb`,
  the AppImage, the Flatpak bundle and `SHA256SUMS` on `v*` tags, and a
  nightly pre-release on every green push to `master`. No Snap Store,
  Flathub or other store.
- **Code:** Model–View–Update in the UI, size limits and English comments
  (D33–D35, in the [stabilization](#stabilization--phases-29-to-36-after-the-modeler)),
  for new code from the modeler on and for the rest in Phases 34–36.
- **Design system first:** tokens, bundled fonts (Inter and JetBrains Mono,
  both OFL 1.1), [Tabler Icons](https://tabler.io/icons) (MIT) and shared
  components before any new screen.
- **UI language:** English. No internationalization work before v1.0.
- **Product name:** PHP IDE. Crate and binary names keep the `phpide` prefix.
- **No UI-thread blocking:** Git, filesystem, processes and language servers
  run in background jobs.

## Phases

Size: S (days) · M (1–2 weeks) · L (3+ weeks).

### Phase 0 — Honest baseline and cleanup (S) — done

- [x] `experimental` feature hides frozen tool windows, status bar items and
      Welcome pages (since 2026-12-01 only the Plugins and Learn tabs).
- [x] No automatic `untitled.php` tab; closing the last tab leaves the editor empty.
- [x] Welcome screen: no requirements text, English strings, no fake keymap picker.
- [x] Starting without a project no longer scans, watches or starts language
      servers for the current directory.
- [x] "Close tab" in the main menu asks before discarding unsaved changes
      (it used to close dirty tabs silently).
- [x] Status bar: fake items removed (Processes, Column mode, Deploy).
- [x] `scripts/baseline.sh` runs every gate and benchmark and writes a report.
- [x] `editor_pipeline` benchmark measures the real per-frame editor cost.
- [x] New documentation set (this file, ARCHITECTURE, CONTRIBUTING, README).
- [x] Run `scripts/baseline.sh` and record the results below.
- [x] ~~Screenshots of every screen at 1280×800 and 1920×1080 ("before").~~
      Dropped on 2026-12-09 (step 29.2): every phase since has its own
      review screenshots in the three themes, and the old screens are gone.
- [x] Remove the old documents (`REQUISITOS.md`, `docs/TAREFAS.md`, …):
      gone; `docs/IMPLEMENTATION_PLAN.md` is the plan that replaced them.

**Done when:** baseline recorded, old docs removed, frozen surfaces invisible.
✔ Closed on 2026-12-09.

### Phase 1 — Application foundation (M) — done

- [x] egui/eframe 0.31 → 0.36 (new `App::ui` entry point, unified `Panel`,
      menus). The default renderer is now wgpu.
- [x] Every UI string in English, including errors from the other crates
      (frozen Database code excepted).
- [x] Single command registry (`commands.rs`) feeding the main menu, Find
      Action and keyboard shortcuts. Shortcuts are consumed from the most to
      the least specific: egui ignores extra Shift/Alt, so before this
      Ctrl+Shift+Z ran Undo, Ctrl+Shift+N created a file, Ctrl+Alt+S saved,
      Ctrl+Alt+B / Ctrl+Shift+B / Ctrl+Alt+Shift+N fell into Ctrl+B / Ctrl+N,
      and Shift+F2 / Shift+F8 ran F2 / F8. Tests cover the conflicts and press
      the keys for real.
- [x] `main.rs` from 4,817 to under 500 lines: methods moved, unchanged, into
      `app_project`, `app_lsp`, `app_actions`, `app_panels` and `app_editor`;
      the gate tests into their own files. I/O owners live in `services/`.
      Not done: a separate `AppState` — `PhpIdeApp` still holds ~115
      fields. That split happens with the new editor (Phase 3) and shell
      (Phase 4), which replace most of `app_editor` and `app_panels`.
- [x] Git off the UI thread (`services/git.rs`): branch, line markers and
      blame run as jobs. Before, the header and status bar each ran
      `git rev-parse` on **every frame**. A test now fails if render code
      calls Git or scans folders directly.
- [x] Lazy project tree (`services/files.rs`, `project_tree.rs`): folders are
      read when expanded, only visible rows are laid out, no depth limit
      (was a silent 6), `vendor/` visible and collapsed. The search index is
      built in the background ("Indexing…" in the status bar).
- [x] Welcome: `git clone` runs in the background with Cancel; folder
      listing and recent-project checks no longer hit the disk every frame.
- [x] File watcher: access events (reads) no longer count as changes — they
      caused a reload loop every 300 ms — and reloading skips files whose
      content did not change.
- [x] UI tests no longer write to the user's real settings file.
- [x] Interaction tests with `egui_kittest` (`src/ui_tests.rs`): tree
      expand/open, close-with-unsaved-changes from the menu, no frozen
      status items, Welcome start does no project work.
- [x] Integration gates report skips: a missing tool prints `GATE SKIP`
      (counted as "not verified" by `scripts/baseline.sh`), and
      `PHPIDE_REQUIRE_INTEGRATIONS=1` turns skips into failures.

Still synchronous on the UI thread, accepted for now: opening and saving a
file, reading `composer.json` after it changes, the usages preview.

**Done when:** no `git`/filesystem/process call on the UI thread, `main.rs`
under 800 lines, menus and shortcuts come from the registry. ✔

### Phase 2 — Design system (M) — done

- [x] `design/tokens.rs`: semantic colors (shell, Git, debug, coverage, diff,
      search, editor, file types), spacing, radii, type scale, motion and the
      Comfortable/Compact density table from [DESIGN_TOKENS.md](DESIGN_TOKENS.md).
      Tests check WCAG contrast for text, status colors and every syntax role.
- [x] Dark, Light and High Contrast with their own palettes and syntax colors.
      The seven old theme ids (Islands, Darcula, classic) map to these three.
      Resting widgets no longer get the accent color on every border.
- [x] Syntax highlighting by semantic role (`phpide_php::SyntaxRole`): one
      syntect pass, colors from the active theme; LSP semantic tokens use the
      same roles. Editor font size is a setting, independent of IDE zoom.
- [x] Bundled Inter (UI) and JetBrains Mono (code, ligatures removed), egui's
      fonts as fallback; a test checks accents, Greek, Cyrillic, symbols and
      box drawing in every family.
- [x] Tabler Icons 3.2 in `phpide-icons` under semantic names, with a full
      SVG path parser (arcs, curves, compact numbers) and file-type icons.
      `scripts/update-icons.sh` regenerates them from npm.
- [x] Components: Button (primary/secondary/ghost/danger), IconButton,
      TextInput/search field, Select, Checkbox, tooltip, menu items, Tab,
      TreeRow, ListRow, panel frame and header, splitter, StatusItem, Dialog,
      Toasts, EmptyState, ProgressBar and Spinner. All take colors from the
      theme and have a visible focus ring.
- [x] Gallery (`phpide --gallery`) with every state × theme × density.
      `design::gallery::tests::gallery_snapshots` renders it on the CPU (no
      GPU needed) and compares with `crates/phpide-ui/tests/snapshots/`;
      `UPDATE_SNAPSHOTS=1` rewrites them.
- [x] Guard test: no color literal outside `design/tokens.rs`. All 50 literals
      were migrated (gutter, breakpoints, coverage, scrollbar markers, test
      tree, problems list, status bar, Welcome).
- [x] First uses in the shell: tool window rails and headers with icons,
      project tree with file icons and Git-ready rows, editor tabs with file
      icons, quiet header/status bar buttons, frameless editor.

**Done when:** gallery approved; no color literal outside `tokens.rs`
(checked in CI). ✔ Gallery approved on 2026-11-24.

### Phase 3 — New editor `phpide-editor` (L) — done, awaiting review

- [x] Model: rope with invertible change sets (`phpide_core::text`), a change
      log per document (`Document::changes_since`), undo grouped by time and
      edit kind with caret restore (`phpide_core::history`), monotonic
      revision.
- [x] View: only visible lines are laid out, per-line layout cache, vertical
      and horizontal scrolling, current line, indent guides, scrollbars with
      diagnostic/Git/find markers.
- [x] Input: grapheme/word/line/page motions, smart Home, mouse selection
      (word on double click, line on triple click), Alt+click carets,
      Alt+Shift drag column selection, clipboard (whole-line copy and paste),
      IME preedit, auto-indent, bracket pairs and type-over, line/block
      comment toggle, duplicate, delete and move lines, next/all occurrences.
- [x] Highlighting: tree-sitter for PHP, parsed in the background for large
      files and reparsed incrementally per edit; syntect per line for other
      languages; LSP semantic tokens painted on top.
- [x] Gutter and decorations as editor layers: line numbers, breakpoints,
      bookmarks, Git markers, folding chevrons and placeholders, sticky lines,
      diagnostics squiggles, inlay hints, blame, coverage, execution line.
- [x] Find/replace in file: regex, case, whole word, replace one/all.
- [x] Split: two views of one buffer with their own carets, scroll and folds;
      edits in one pane move the other's carets.
- [x] `TextEdit` editor and its projection code removed (`editor_surface`,
      `editor_view`, `folding`, `geometry`, `groups`).
- [x] Interaction tests: `phpide-editor/tests/interaction.rs` (typing,
      grouped undo, multi-cursor, clipboard, folding, split, find/replace,
      read-only) and app-level tests in `phpide-ui` (focus, shortcuts,
      split); snapshots `editor-dark`/`editor-light`.

Shortcut changes: Run moved from Ctrl+R to **Shift+F10** and Debug from
Ctrl+D to **Shift+F9**, so Ctrl+R is Replace and Ctrl+D is Duplicate, as in
IntelliJ.

**Done when:** a 50k-line file opens in under 300 ms, scrolls at 60 fps and a
keystroke costs under 16 ms (measured with `editor_pipeline`); interaction
tests cover typing, grouped undo, multi-cursor, folding and split.
✔ Measured below ("Phase 3 results").

### Phase 4 — Polished shell (M) — done (2026-11-24)

Scope and status per requirement in [REQUIREMENTS.md](REQUIREMENTS.md)
(PhpStorm reference list, MVP items first).

Done (2026-11-24):
- [x] File types: name patterns, `.dist`/`.example` suffixes, shebang and
      `<?php` detection, user patterns and per-file overrides (status bar,
      tree, Settings › File Types), notice for unknown files; `.env`, INI,
      TOML, Dockerfile and ignore files highlighted by a built-in
      line-based engine; TypeScript, SCSS, Twig, Vue, NEON mapped to grammars.
- [x] Project view: follows the active tab (or Select Opened File), keyboard
      navigation, speed search, multi-select, Expand/Collapse All, sorting,
      folders on top, excluded files; New (file, folder, PHP class with
      PSR-4 namespace), Cut/Copy/Paste, Rename, Delete to Trash, Copy Path,
      Open In (file manager, terminal), Open in Right Split.
- [x] Tabs: open next to the active tab, one scrolling row with a list of
      all tabs, parent folder for duplicate names, `*` when modified, path
      tooltip, middle click, Close All/Unpinned, Reopen Closed Tab, copy path,
      double click to keep a preview tab or maximize the editor, oldest
      unmodified tab closes over the limit.
- [x] Home: recent projects with search, remove, missing marker and context
      menu; native folder chooser with a built-in fallback; drop a folder to
      open it; New Project and Get from VCS dialogs; second project opens in
      a new window, this window or asks; Close Project; reopen the last
      project on startup.
- [x] PhpStorm shortcuts: Ctrl+Alt+←/→ back/forward, Alt+←/→ tabs,
      Ctrl+Shift+Backspace last edit, Alt+F1 Select In, F12 last tool window,
      Ctrl+E twice for edited files; editor shortcuts only act when the
      editor (or nothing else) has focus.

- [x] Project windows: Window menu, Ctrl+Alt+] / [ between windows, Close
      Other Projects, every window reopened at startup (one process each,
      registry under `$XDG_RUNTIME_DIR/phpide/windows`); opening a project
      that is already open focuses its window. Attach a project as an
      extra root of the Project view and Go to File.
- [x] Search Everywhere with All / Classes / Files / Symbols / Actions tabs,
      Settings pages as results, recent files first; Go to Class (Ctrl+N).
- [x] Project view: dependency nodes for `vendor/` and `node_modules/`, New
      popup filtered by typing, Copy Reference (`path:line`) and repository
      URL, Select In popup (Project View, Files, Terminal).
- [x] Color Scheme page: Language Defaults inherited per language;
      foreground, background, bold/italic, underline/strikethrough per
      element; live preview. Font page: any monospaced system font, line
      height.
- [x] Tool windows move to left, right, bottom or float; tabs in several
      rows; pinned tabs first; clickable navigation bar.
- [x] New UI header (main menu, Project, Git and Run widgets, Search,
      Notifications, Settings, problems), quiet status bar, Event Log with
      toasts for errors and warnings, Settings rebuilt with the components
      and searchable pages.

Left for later phases: attached projects got no language server of their
own (done in Phase 11); font ligatures (the text engine does not shape them).

**Done when:** every MVP item of REQUIREMENTS.md is ✅; "after" screenshots
approved in all three themes; open project → edit → save → close works with
the keyboard only.

### Phase 5 — PHP intelligence on the new editor (M) — done (2026-11-24)

Incremental `didChange`, completion with docs and snippets, hover, signature
help, inline diagnostics, definition/implementation, usages, rename, code
actions, formatting, Structure, visible server state with restart.

**Done when:** a real gate with intelephense and phpactor on a small Laravel
fixture passes through UI interaction tests.

Done (2026-11-24):
- [x] Ranged `didChange` built from the editor's change log (a mirror of
      what the server has; full text only when the log no longer reaches
      back or the server asks for full sync). Every request flushes the
      sync first, so answers are about the text on screen.
- [x] Completion keeps the keyboard in the editor and filters as you type
      (prefix, word starts, subsequence; `sortText` breaks ties); opens on
      `->`, `::`, `$`, server trigger characters and identifiers; letter
      badges per kind; documentation panel resolved lazily
      (`completionItem/resolve`); snippets with Tab / Shift+Tab stops;
      `additionalTextEdits` (imports) in one undo step.
- [x] Quick Documentation on mouse rest (500 ms) and Ctrl+Q, with the
      diagnostics under the pointer and Markdown (code blocks, inline code,
      bold, lists). Inline diagnostics: the worst message of a line at its
      end.
- [x] Parameter Info (Ctrl+P, and on `(` / `,`) with the active parameter
      highlighted, following the caret.
- [x] Rename Symbol (Shift+F6, with `prepareRename`), context actions
      (Alt+Enter: quick fixes with their diagnostics, commands, resolve),
      Reformat Code (Ctrl+Alt+L), File Structure popup (Ctrl+F12),
      `workspace/applyEdit` and `window/showMessage` from the server.
- [x] Server state in the status bar with Restart and the server log.
- [x] Gates: `gate_lsp.rs` drives every feature through the UI against a
      built-in fixture server (real LSP over pipes, `phpide_lsp::fixture`);
      `real_servers_on_laravel_fixture` runs the same flow with intelephense
      or phpactor on `tests/fixtures/laravel-mini` when one is installed
      (skipped otherwise — run it locally).

Shortcut changes: Ctrl+P is Parameter Info (Search Everywhere is Shift
Shift), Ctrl+F12 is File Structure (the Structure tool window stays on
Alt+7).

### Phase 6 — Run, debug, test (M) — done (2026-11-24)

Run Configurations UI, Debug tool window (frames, lazy variable tree,
watches, evaluate, conditional breakpoints), PHPUnit tree with rerun of
failed tests, coverage in the gutter, real terminal with a PTY.

Done (2026-11-24):
- [x] Run/Debug Configurations dialog (PHP Script, PHPUnit, Composer
      Script) with validation, saved to `.phpide/run-configurations.json`;
      configuration selector in the header with Current File, temporary
      configurations (up to five, Save Configuration) and Edit
      Configurations….
- [x] Run the test method, test class or script at the caret
      (Ctrl+Shift+F10 / Ctrl+Shift+F9) as a temporary configuration;
      Rerun (Ctrl+F5); Run with Coverage.
- [x] Run tool window: one tab per session (pin, close), output with
      stderr in red and clickable `path:line` links, live PHPUnit tree
      (TeamCity) with Show Passed, failure details and stack-trace links,
      Rerun Failed Tests (a `--filter` of the failed methods).
- [x] Coverage (Clover) in the editor gutter and as "NN% lines covered" in
      the Project view.
- [x] Debug tool window: Resume, Stop, Detach, Show Execution Point, steps,
      Evaluate (Alt+F8), Mute and View Breakpoints (Ctrl+Shift+F8: enabled,
      condition, hit count, go to source); frames; variable tree with lazy
      children (`property_get` on expand) and watches.
- [x] Terminal: new crate `phpide-term` — PTY on Unix (openpty, own
      session and controlling terminal, resize, working directory of the
      foreground process) and an xterm-compatible emulator (colors up to
      true color, alternate screen, scroll regions, bracketed paste,
      application cursor keys, 10 000 lines of scrollback). Tabs of
      sessions; selection and copy; Ctrl+click opens `path:line` links;
      while it has focus, the terminal keeps the keys (only tool-window
      shortcuts and Settings pass through).
- [x] Gates: `gate_run.rs` drives configurations, the test tree, Rerun
      Failed Tests, coverage, run at the caret, output links and a debug
      session through the UI. This environment has neither PHPUnit nor
      Xdebug, so the gate uses a PHP script that speaks PHPUnit's TeamCity
      output and writes Clover, and a DBGp peer that answers like Xdebug;
      the real-PHPUnit tests in `phpide-run` run where PHPUnit is installed.

Shortcut changes: Shift+F10 / Shift+F9 run and debug the selected
configuration (Current File by default, so the old behaviour stays);
Search Everywhere's double Shift now counts only lone Shift taps.

Left for later: mouse reporting to programs; terminal in its own window
(dropped; Phase 13 fixed the tab instead). The terminal on Windows (ConPTY)
is not planned: there is no Windows version.

### Phase 7 — Git (M) — done (2026-11-24)

Changes view with stage by file and by hunk, side-by-side diff (editor in
read-only mode), commit with visible hook output, branches,
fetch/pull/push in the background, log.

Done (2026-11-24):
- [x] Commit tool window (Alt+0, Ctrl+K; docked left as in the New UI),
      staging-area model: Merge Conflicts, Staged, Changes and Unversioned
      Files; stage and unstage per file and per group; Rollback with
      confirmation (unversioned files go to the Trash); message with Amend
      (fills in the last message); Commit (Ctrl+Enter) and Commit and Push;
      the commit's output — hooks included — right under the buttons; a
      banner while a merge or rebase is in progress, with Continue/Abort;
      Accept Yours / Accept Theirs on conflicts.
- [x] Side-by-side diff in a tab of the editor strip: both sides read-only
      and highlighted like the editor, rows aligned, the changed part of a
      modified line marked, Collapse Unchanged Fragments, F7 / Shift+F7
      between changes, per-hunk Stage, Unstage and Revert (a patch of that
      hunk through `git apply`), shared horizontal scrolling, F4 / double
      click opens the file at the line. Opened from the Commit window, the
      log, and Git › Compare with HEAD.
- [x] Branch popup in the header (and Git › Branches…, Ctrl+Shift+`):
      Update Project (Ctrl+T), Commit, Push (Ctrl+Shift+K), Fetch, New
      Branch, local and remote branches with ↓incoming/↑outgoing and their
      actions (checkout, new branch from, merge into current, rename,
      delete), Abort of a merge in progress. The header shows the counts.
- [x] Version Control tool window (Alt+9): Log with a commit graph, ref
      labels, filters (text or hash, author, branch, path from Git › Show
      History), paging, commit details (message, files against the first
      parent) and the diff of each file; Console with every command the IDE
      ran and its output, with Stop.
- [x] Every Git call off the UI thread: a repository snapshot refreshed
      after each change and every few seconds; quick operations in jobs;
      commands with streamed output, never waiting for input
      (`GIT_TERMINAL_PROMPT=0`, SSH in batch mode unless the user set an SSH
      command). Open files are saved before Git runs and reloaded after.
- [x] File names colored by status in the Project view and tabs; folders
      with changes highlighted; ignored files muted.
- [x] Gates: `phpide-vcs/tests/workflow.rs` (hunks, rollback, hooks, a bare
      remote, merge conflicts, log filters) and `gate_git.rs` through the UI
      (commit of one hunk from the diff, hook output and a refused commit,
      push, update from another clone, a branch from the popup, the log and
      a commit's diff, rollback, a merge conflict resolved and committed).

Left for later: line-by-line staging inside a hunk, editing the right side
of a diff, a three-way merge tool for conflicts, interactive rebase,
stash, cherry-pick from the log, and credential prompts (HTTPS
credentials come from the user's credential helper; SSH keys from the
agent).

### Phase 8 — Hardening and v1.0 release (M) — done (2026-11-24)

Accessibility (AccessKit), keyboard navigation everywhere, error log and
local crash report, recovery of unsaved buffers, AppImage/.deb/Flatpak
packages, CI with interaction tests and visual snapshots.

Done (2026-11-24):
- [x] Accessibility: every control of the main screens, the tool windows,
      the dialogs, every Settings page and the Git views has an accessible
      name (`gate_a11y.rs` walks the AccessKit tree and fails on an unnamed
      control); labels are tied to their fields; Tab moves through the
      Settings dialog; a commit can be made with the keyboard only.
- [x] Error log: `~/.local/state/phpide/logs/phpide.log`, rotated at 2 MB
      (three files kept); Help › Show Log and Show Log in Files.
- [x] Crash report: a panic writes the message, the backtrace and the last
      200 log lines to `~/.local/state/phpide/crashes/` (ten kept); the
      next start shows it once, with the report's path. Nothing is sent
      anywhere.
- [x] Unsaved buffers are written to the recovery folder every two seconds
      while they change; after an unclean exit the project offers them back
      (Recover / Discard); a clean exit empties the folder. A project open
      in another window is left alone.
- [x] DBGp: Stop or Detach right after Resume is never lost, and a Stop
      queued behind another command still ends the session as stopped; the
      detach tests no longer need `--test-threads=1`.
- [x] Line separator per file: detected on open, shown and converted from
      the status bar, kept on save; new files use the Settings choice.
- [x] PhpStorm parity items (REQUIREMENTS): project groups and project
      icons on Home, default project directory (RF-PRJ-06, 07, 14); scope
      views (RF-NAV-02); Quick Preview on Space (RF-NAV-05); size and date,
      file nesting with editable rules, indent guides (RF-NAV-11, 12, 13);
      Mark Directory as Sources / Tests / Excluded, kept in
      `.phpide/project.json` (RF-NAV-19); Replace in Files with a folder
      scope and a file mask (RF-NAV-21); Search Everywhere file-type filter
      and non-project items (RF-SEL-05); Recent Locations, Ctrl+Shift+E
      (RF-SEL-08); tab after close, placement, close button, alphabetical
      order (RF-TAB-04, 05, 11); duplicate, rename, delete, export and
      import of color schemes (RF-HL-12); a configurable keymap, with
      Alt+Enter in Find Action to assign a shortcut (RF-UI-06).
- [x] Packages: `scripts/package-deb.sh` (checked here with `dpkg-deb`),
      `scripts/package-appimage.sh`, the Flatpak manifest in
      `packaging/flatpak/`, a desktop entry, AppStream metadata and the app
      icon; `phpide --version` and `--help`.
- [x] CI (`.github/workflows/ci.yml`): fmt, clippy with and without the
      frozen features, every test in parallel (with PHP, Xdebug, Composer
      and intelephense installed), the frozen-feature tests, snapshot diffs
      and review screenshots as artifacts, the .deb and the AppImage built
      and the .deb installed; Flatpak and a GitHub release on tags.
- [x] Gates: `gate_hardening.rs`, `gate_a11y.rs`, `gate_project_view.rs`,
      `gate_parity.rs`; screenshots in the three themes with
      `cargo test -p phpide-ui phase8_screenshots -- --ignored`.

Not verified here: the AppImage and the Flatpak were not built in this
environment (no appimagetool, no flatpak-builder); CI builds them. Inside
the Flatpak sandbox the IDE runs the sandbox's tools, which have no PHP;
running host tools through `flatpak-spawn` was left for later (done on
2026-11-29: PHP, Composer, Git, ssh and the language servers of the host
run through `flatpak-spawn --host`, and the Terminal opens the user's shell
on the host through `host-spawn`, with job control, Ctrl+C/Ctrl+Z, resize
and the working folder followed). The Flatpak was built here on 2026-11-29
(`org.flatpak.Builder`, runtime 26.08): the CI's command had an option
flatpak-builder does not have (`--build-args`), now a build-arg of the
manifest. The version
stays 0.1.0 until the maintainer tags 1.0. The workflow itself did not run
either: it was not in `.github/workflows/` (fixed in Phase 9).

### Feature plans: 1.x, 2.x and 3.x

The maintainer's post-1.0 list (2026-11-24). Each item is planned as a
phase of its own, with the same rule as before: a gate through UI
interaction tests and screenshots in the three themes. `v1.0.0` was never
tagged, so 1.x, 2.x and 3.x are plan names, not versions: what is done
here ships in `v1.0.0` (see [Order of work](#order-of-work-2026-12-09)).

#### 1.x — Phases 9 to 13 (plan of 2026-11-25)

Release cuts: **1.1** = Phases 9–11, **1.2** = Phases 12–13 (Phase 13 was rescoped to a fix of the Terminal tab).
Decisions taken with the maintainer: PHPantom ships as a bundled binary
run as a separate process; menu icons follow the IntelliJ rule (an icon
where one means something, the icon column always reserved); the editor
gets a context menu in Phase 10; `v1.0.0` is tagged after the first green
CI run.

- [ ] **Phase 9 — Prerequisites (S).** The Phase 8 workflow never ran: it
      sat in `.github/ci.yml` (Actions only reads `.github/workflows/`),
      triggered on `main` (the branch is `master`) and was not committed.
      Move it, run fmt/clippy/tests with the fixes of 2026-11-25
      (Breakpoints dialog height, menu icons, Structure from the syntax
      tree), refresh the gallery snapshots, tag `v1.0.0`.
  - **Done when:** CI passes on `master` with the `.deb` and AppImage as
    artifacts and the `v1.0.0` release is published.
  - **Status (2026-12-08):** the workflow has run green on `master` since
    2026-11-29 and publishes 0.x releases and the nightly; tagging
    `v1.0.0` moved to step 29.5 of the stabilization, after the modeler,
    and on 2026-12-10 to the end of the stabilization (D27).
- [x] **Phase 10 — Icons and menus (M) — done (2026-11-25).**
  - `CommandSpec` gains `icon`, shared by the main menu, Find Action,
    Search Everywhere and buttons; a test requires an icon on every menu
    command outside a reviewed `NO_ICON` list.
  - `menu_check_item` and `menu_radio_item`; the main menu and every
    remaining menu (tool window Options and Move To, Project view Options,
    Copy Path/Reference, Mark Directory as, color scheme actions, Home
    Options, the language-server status menu, Abort in the branch popup,
    the run configuration selector) move off native `egui` buttons.
  - A new editor context menu (context actions, clipboard, Go To,
    Refactor, Reformat, Run/Debug at caret, breakpoint, bookmark, Git,
    Open In) and a gutter menu; items the server lacks are hidden.
  - **Done when:** no menu uses native `egui` buttons, the registry icon
    test passes, `gate_menus.rs` passes and the screenshots of every menu
    in the three themes are approved.
  - Result: `commands::icon` is the one source of command icons (four new
    Tabler 3.2.0 icons: file-plus, arrow-left, arrow-right, list-search);
    `menu_item`, `menu_check_item`, `menu_radio_item` and `menu_submenu`
    share one row painter and ask only for their own width in egui's
    sizing pass. The editor widget reports right clicks
    (`EditorOutput::context`, by position and top layer, since egui does not
    hover widgets under an open popup) and the app draws the menus from
    `editor_menu.rs`; a right click while the menu is open reopens it where
    it landed. Gate `gate_menus.rs` (six tests); screenshots with
    `cargo test -p phpide-ui phase10_menus -- --ignored`
    (`target/snapshots/phase10-*.png`). `snapshot::render` can now render a
    context that already ran (it continues its clock and seeds the font
    atlas). Lists that are form controls (combo boxes in Settings) keep
    their native look.
- [x] **Phase 11 — PHPantom as the PHP engine (L) — done (2026-11-25).**
      PHPantom (<https://github.com/PHPantom-dev/phpantom_lsp>, MIT) as a
      separate process: a crash restarts the server, not the IDE, and its
      global allocator and async runtime stay out of the IDE.
  - `scripts/fetch-phpantom.sh` + `third_party/phpantom.lock` (version,
    URL, sha256 of each release archive); packages install it under
    `<prefix>/lib/phpide/` with its license and the phpstorm-stubs one.
  - Discovery: `PHPIDE_LSP` → Settings choice → bundled → `third_party/`
    → `phpantom_lsp`, `intelephense`, `phpactor` on PATH.
  - Settings › PHP › Language Server: engine, version and path, Restart,
    Show Log, Open `.phpantom.toml` (created with `phpantom_lsp init
    --yes` on request only).
  - Indexing progress (`workDoneProgress`) in the status bar; Excluded
    folders and PHP file types sent as `initializationOptions.indexing`
    and on change; attached projects as workspace folders.
  - New features: Go to Super Method (Ctrl+U), Type Hierarchy (Ctrl+H),
    Call Hierarchy (Ctrl+Alt+H), code lens, Extend/Shrink Selection
    (Ctrl+W / Ctrl+Shift+W), document links; Phase 5 features checked
    one by one against PHPantom.
  - Automatic restart with backoff (3 times in 5 minutes).
  - **Done when:** `real_servers_on_laravel_fixture` and `gate_phpantom.rs`
    pass in CI on every run with no other server installed, and time to
    ready and completion/diagnostic latency (p50/p95) on a large Laravel
    project are recorded here.
  - Result: `phpide_lsp::engine` resolves the server (choice, origin, kind);
    `lsp_engine.rs` holds the project override, PHPantom's file filters
    and the restart supervisor; `lsp_features.rs` and `hierarchy.rs` the
    new features; the editor paints code lenses after the line (IntelliJ's
    "right" placement: no virtual rows) and underlines links under
    Ctrl. Checking the Phase 5 features against PHPantom found two bugs
    that intelephense hid: `initialized` went out with `null` params
    (PHPantom ignored it and never indexed) and semantic tokens were
    offset by their line start. Completion labels carry the parameters
    (`fullName()`), which the gates now accept. Gate `gate_phpantom.rs`
    (six tests: indexing and navigation, hierarchies, lenses with
    selection and links, restart after a crash, filters and workspace
    folders through the fixture server, the settings page); screenshots
    with `cargo test -p phpide-ui -- --ignored phase11`.
  - Measurements (`cargo test -p phpide-lsp --release --test
    measure_phpantom -- --ignored --nocapture`; server side, PHPantom
    1.1.0, rustc 1.97 release, Linux, 2026-11-25). Diagnostics wait for
    PHPantom's own debounce (~0.7–1 s); the editor's tree-sitter errors are
    instant while it waits. The CI step "PHPantom measurements" adds a
    fresh Laravel with `vendor/` to its run summary on every push.

    | Project | PHP files | Ready | Completion p50 / p95 | Diagnostics p50 / p95 |
    |---|---:|---:|---:|---:|
    | Composer 2 sources with its `vendor/` | 631 | 327 ms | 3.9 / 9.7 ms | 683 / 791 ms |
    | Synthetic, 2,000 classes | 2,001 | 193 ms | 0.1 / 0.5 ms | 1,004 / 1,006 ms |
    | Laravel with `vendor/` (CI) | — | — | — | — |

- [x] **Phase 12 — Minimap (M) — done (2026-11-25).**
      `phpide-editor/src/view/minimap.rs`:
      blocks of 256 lines rendered to textures in the background from the
      cached highlight spans, only the edited blocks redone; characters or
      blocks; visible-area slider, click and drag; marks for diagnostics,
      Git changes, search matches and the selection (moved off the
      scrollbar while the minimap is on); Settings › Editor › General ›
      Minimap.
  - **Done when:** `editor_pipeline` on 54k lines with the minimap on
    stays within the Phase 3 numbers (open 9.4 ms; scroll worst 1.13 ms;
    keystroke worst 7.16 ms), and snapshots and an interaction test cover
    it.
  - Result: one worker thread per view (lower priority on Linux) draws
    the blocks on screen into `ColorImage`s from a `HighlightSource`
    snapshot (the tree-sitter tree, or a simple language's rules; syntect
    languages are drawn without colors); textures keep their id and only
    their pixels change. An edit marks the blocks it touched from the
    change log (and every block after it when lines were added or
    removed); typing redraws at most every 150 ms and the old image stays
    meanwhile. The minimap scrolls in proportion to the editor; a click
    outside the slider centers that line, dragging moves the editor by the
    slider's travel. It gives way when the pane is too narrow. On by
    default; View › Minimap toggles it; width (60/100/140 points),
    characters or blocks and the slider (always or on hover) are in
    Settings › Editor › General | Appearance. Tests: four unit tests in
    `minimap.rs`, `phpide-editor/tests/minimap.rs` (marks on their lines,
    click and drag) and `gate_minimap.rs` through the app; screenshots with
    `cargo test -p phpide-ui -- --ignored phase12`.
  - Measurements: `editor_pipeline` now runs the 54k-line file twice,
    without and with the minimap. On the agent's machine (2 vCPU Xeon
    2.1 GHz, slower than the Phase 3 one), three runs each:

    | 54k lines | Without minimap | With minimap |
    |---|---:|---:|
    | Open + first frame | 10.0–14.8 ms | 8.7–9.4 ms |
    | Scroll frame, median / worst | 1.25–1.94 / 2.1–3.4 ms | 1.17–1.38 / 2.2–3.9 ms |
    | Idle frame | 0.31–0.36 ms | 0.32–0.51 ms |
    | Keystroke frame, median / worst | 4.4–5.4 / 8.2–9.5 ms | 4.4–6.6 / 9.2–11.4 ms |

    With the minimap the frames are within the run-to-run noise of the
    same machine without it; the worst keystroke frames there come from
    the background parse and the minimap worker sharing two cores. The
    Phase 3 numbers themselves were measured on the maintainer's machine:
    the comparison against them is the bench run there.
- [x] **Phase 13 — Terminal tab lifecycle (S) — done (2026-11-25).**
      Rescoped by the maintainer: no separate window, only the bug in
      the Terminal tool window. Closing the last tab started a new shell
      at once, and a shell that exited left its tab behind with "[Process
      completed]". Now, as in IntelliJ, a tab closes when its shell exits;
      when the last tab is closed or exits, the tool window hides, the
      keyboard goes back to the editor, and the tool window is back where
      it started: opening it again (Alt+F12, the stripe button, F12)
      starts a new shell named "Local".
  - **Done when:** `terminal_goes_back_to_the_start_when_every_shell_ends`
    passes (exit in one of two tabs, closing the last tab, reopening,
    exit in the last one).

- [x] **Before Phase 14 — maintainer requests (2026-11-26).**
  - New file from templates in the Project view (Alt+Insert), as in the
    IntelliJ New menu: typed templates (PHP, PHPUnit, HTML, JavaScript,
    TypeScript, CSS, JSON, XML, YAML, Markdown, SQL) and fixed-name ones
    (`composer.json`, `package.json`, `tsconfig.json`, `phpunit.xml`,
    `Dockerfile`, `compose.yaml`, `.editorconfig`, `.gitignore`, `.env`).
  - Markdown editor: toolbar, Editor / Editor and Preview / Preview
    layouts, a preview that follows the editor (code highlighting, tables,
    tasks, images, links and anchors), list continuation on Enter,
    Ctrl+B / Ctrl+I, headings in the structure.
  - Breadcrumbs removed (they changed the editor's height); the trail
    moved to the navigation bar.
  - **Done when:** `project_tree_creates_files_from_templates`,
    `markdown_files_have_a_toolbar_and_a_preview`, the `gate_markdown`
    tests and `the_editor_keeps_its_size_as_the_caret_moves` pass.

#### 2.x

- [ ] **Database tools: a complete manager,** with the
      features and look of the JetBrains database tools
      (<https://www.jetbrains.com/help/webstorm/2026.3/relational-databases.html>).
      `phpide-db` has SQLite, PostgreSQL and MySQL drivers; this item
      gives them the new UI and completes them. Plan in phases 14–23
      (`PLANO-2X.md`); the modeler moved to 3.x (2026-11-28), which has
      a plan of its own (`PLANO-3X.md`). **Progress:** Phase 14 (driver fixes, keyring,
      TLS, SSH tunnel, data grid, CI with real servers) and Phase 15
      (data sources in format 2 with `.env` detection, catalog
      introspection, Database Explorer, table data tabs) are done; the
      Database tool window is out of `experimental`. Phase 16 (SQL
      consoles and `.sql` files: tree-sitter SQL, run statement /
      selection, parameters, cancel, result tabs and execution log,
      history, completion and checks from the cached catalog, Ctrl+B /
      Ctrl+Q, EXPLAIN and EXPLAIN ANALYZE as a tree and a diagram, auto /
      manual transactions) is done, its gate green on SQLite, PostgreSQL
      and MySQL. Before Phase 17 (2026-11-28, tag `v0.22.0`): every close
      (Close Others/All, Close Project, another project, quitting) asks
      about consoles with open transactions; the rows read of a result are
      chosen above it (kept in Settings) with Fetch More; MariaDB 11.4
      runs in the tests and the CI, with its own JSON plans; Git failures
      always reach the Event Log; the CI `package` job waits for the
      `database` job. Passwords moved from the system keyring to the
      project's local file (D18 of `PLANO-2X.md`), so nothing depends on a
      keyring that Windows or the Flatpak sandbox would not have.
      Phase 17 (data editor: a table's data in the grid, WHERE / ORDER BY
      with completion, pages and Count, cells, new, cloned and deleted
      rows pending until Submit with their SQL shown, the value panel for
      text, JSON, binary and images, Copy As and pasting rows) and Phase 18
      (export streamed to a file or the clipboard in eight formats, import
      of CSV/TSV/JSON with the types inferred into a new or existing table,
      dump and restore with the server's tools, their version checked and
      the password kept out of the command line) are done, their gates
      green on SQLite, PostgreSQL, MySQL and MariaDB; a million rows were
      measured in the CI. Phase 22 (2026-11-29) is done too: Redis and
      MongoDB data sources (TLS and SSH tunnel as the others: their TLS
      goes through a local bridge with the SQL drivers' rustls setup, so
      verify-ca, prefer, client certificates and verify-full through a
      tunnel behave the same), the
      explorer with Redis databases and their keys (SCAN, never KEYS,
      grouped by `:`) and MongoDB databases, collections, views and
      indexes; a Redis key's tab by type (string, hash, list, set, sorted
      set, stream) with editing and TTL, a redis-cli console with
      completion; a MongoDB collection's find (filter, projection, sort)
      and pipelines as a grid or a tree, explain, documents edited as JSON
      (the number types kept), inserted and deleted, a command console;
      JSON export and import for both. Its gate runs against Redis 7 and
      MongoDB 7 (plain and TLS) in the CI. Phase 21 (2026-11-30) is done:
      SQL Server (TDS in Rust, SQL logins, XML showplans), Oracle (ODPI-C,
      the Oracle Client loaded at run time, `DBMS_METADATA` DDL,
      `EXPLAIN PLAN` with actual rows and times from the V$ views) and
      ClickHouse (its HTTP interface, no transactions, `EXPLAIN` with the
      indexes) as data sources, in the explorer, consoles, plans and (SQL
      Server and Oracle) the data editor and import; their gates run
      against SQL Server 2022 and ClickHouse 25.8 in the CI on every push
      and against Oracle Database 23ai Free every night.
  - Data sources: connection dialog per driver (host, port, user,
    password saved next to the user in the project's
    `.phpide/datasources.local.json` (plain text, out of Git, the same on
    every system), database, SSL/TLS, SSH tunnel),
    test connection, drivers for MySQL/MariaDB, PostgreSQL, SQLite,
    Oracle, Redis, MongoDB, SQL Server and ClickHouse first (Databricks
    left the plan on 2026-11-29).
  - Database Explorer tool window: schemas, tables, views, columns,
    keys, indexes, routines, triggers; filter, refresh, DDL of an object.
  - Query console and SQL files attached to a data source: SQL
    completion from the schema, run statement / selection / file,
    several result tabs, execution plan (EXPLAIN) as a tree and a
    diagram, cancel.
  - Data editor: grid with sorting, filtering (WHERE / ORDER BY fields),
    paging, editing with a pending-changes preview and Submit /
    Rollback, value editor for long text, JSON and binary; transaction
    mode (auto / manual).
  - Import and export: CSV, JSON, SQL inserts, Markdown/HTML tables;
    dump and restore through `mysqldump`, `pg_dump`, `pg_restore` and
    `psql` when installed.
  - **Done when:** a gate against SQLite (always) and PostgreSQL/MySQL in
    containers (CI) connects and browses the explorer, runs queries with
    completion, edits data in the grid and exports/imports a table, and
    the additional drivers have their own gates.
- [x] **HTTP client like Bruno** (<https://www.usebruno.com>): collections
      stored as plain-text files in the repository (Bruno's `.bru` and
      OpenCollection YAML, so collections open in both tools), folders
      and requests in tabs, environments with variables and `.env`
      secrets, REST and GraphQL first (WebSocket and gRPC later),
      authentication (Basic, Bearer, API key, OAuth 2), pre-request and
      post-response scripts and assertions, running a folder, response
      viewer (pretty JSON/XML/HTML, headers, timing, cookies), import from
      Postman and cURL, copy as cURL / PHP code. Offline: no account and
      no cloud.
  - **Done when:** a gate runs a collection from the repository against
    a local test server, with an environment, a script and assertions,
    and the same files open unchanged in Bruno.
  - **Phase 19 done (2026-11-29):** collections in both formats,
    requests in tabs, the transport, environments with secrets, OAuth 2,
    the response viewer, Postman and cURL import, Copy as cURL/PHP; gate
    `gate_http_client` against a local API, and CI runs the collections
    the IDE writes with the Bruno CLI. Assertions, scripts and running a
    folder are Phase 20.
  - **Phase 20 done (2026-11-29):** Bruno's scripts (pre-request,
    post-response, tests) in an embedded QuickJS with `req`, `res`,
    `bru`, `test`, `expect`/`assert` and `console`, in the collection's
    script flow; `vars:post-response` and the declarative assertions;
    collection and folder runs in the Run tool window's test tree (HTTP
    Collection run configurations, Rerun Failed, `setNextRequest`, skip,
    stop, delay, bail). Gate `gate_http_runner`, and CI runs the same
    collection with the Bruno CLI and compares the results. Also:
    collection and folder settings, Digest auth, drag and drop in the
    tree, attached projects' collections, response headers in the data
    grid and GraphQL completion from the schema. WebSocket and gRPC are
    Phase 23 (2.3).

#### 3.x

- [x] **Database modeler, Part 1 — Phases 24–27 (`v0.27.0`).**
      Moved out of the 2.x database item on 2026-11-28 (it is practically
      a tool of its own) and planned in Phases 24–28 of `PLANO-3X.md`, in
      the spirit of the JetBrains modeler, MySQL Workbench and ChartDB.
      Builds on the catalog introspection and read-only DDL already in
      `phpide-db`; SQLite, PostgreSQL and MySQL/MariaDB first. Decisions
      D21–D25 of that plan: a new crate, `phpide-schema` (model, DDL per
      dialect, diff and migration script; no UI, no connection) and a UI
      module of its own, without changing what 2.x delivers; diagrams
      saved in `.phpide/diagrams/` (shareable in Git, no secrets); nothing
      runs without the DDL shown first; diagrams drawn by the IDE itself
      (no Graphviz).
  - **Phase 24 — Editable model and DDL per dialect (L):** the model built
    from the introspection; `CREATE`, `ALTER` and `DROP` per dialect, the
    smallest list of `ALTER`s between two versions of a table, SQLite's
    table rebuild where it cannot alter; round-trip tests on the four
    databases.
  - **Phase 25 — Create and alter tables through dialogs (M):** Columns,
    Keys, Foreign Keys, Indexes and Checks tabs with the DDL always
    visible; Execute in a transaction where DDL is transactional,
    statement by statement with a warning on MySQL/MariaDB; New › Table…
    and Modify Table… (Ctrl+F6) in the explorer.
  - **Phase 26 — Diagrams (L):** generated from a schema or chosen tables,
    relations with cardinality, automatic layered layout and free layout
    saved in the project, zoom, minimap, search, editing (new table,
    column, relation) through the Phase 25 dialog, PNG and SVG export; a
    500-table schema measured. **Closes the 3.0 milestone.**
  - **Phase 27 — Schema compare and migration script (L):** two data
    sources, two schemas or a schema and a DDL file; a tree of
    differences, the DDL side by side, an editable migration script with
    the differences to include, renames offered as renames. **Closes the
    3.1 milestone** and the modeler item.
  - ~~**Phase 28 — Laravel and Doctrine migrations (M)**~~ — **cancelled
    on 2026-12-09** (decision D36 of `PLANO-3X.md`): the IDE does not need
    that level of integration with a framework, so the modeler stops at
    SQL — the migration script of Phase 27, opened in a console or run on
    the target. Framework migrations, entities and models generated from
    the database are out of scope, not just postponed.
- [x] **Part 2 — the modeler as a tool of its own (2026-12-09).**
      The maintainer asked for a standalone tool, like the HTTP Client,
      with requirements taken from MySQL Workbench and ChartDB. Decisions
      D37–D39 of `PLANO-3X.md`: a **Modeler** tool window on the right
      with the project's models (found by a background scan; the home
      folder without a project), each opened in a tab in place of the
      editor, working without a project or a data source; the model is a
      `<name>.dbml` file (the open format of dbdiagram.io, also read and
      written by ChartDB) with positions, sizes and the view in
      `<name>.dbml.layout.json` beside it, rewritten minimally (unchanged
      blocks byte for byte, unknown blocks kept); one canvas for a model
      file and for a connected schema (Phase 26's Diagram…), edits to a
      file undoable and saved with Ctrl+S, edits to a schema run as DDL
      (D23).
  - **Phase 37 — The project's model in DBML (L):** model with enums,
    areas (`TableGroup`), sticky notes and relations with DBML
    cardinality; DBML reader and writer (the full syntax: refs in every
    form, composite and expression indexes, checks, enums, multi-line
    notes, comments); the layout file; the model to SQL per dialect
    (enums per dialect, type translation to another dialect) and back
    from the catalog or **an SQL dump of any of the four databases**;
    round trips on the four servers. **Done (2026-12-09):** `dbml`
    and `dbmodel` in `phpide-schema`; `model_round_trip` creates each
    model on SQLite, PostgreSQL 17, MySQL 8.4 and MariaDB 11.4, reads it
    back and reads the servers' own dumps.
  - **Phase 38 — Modeler tool window and model editor (L):** the model
    tree; New Model… from scratch, **from an SQL file or pasted SQL**,
    from a data source's schema or from an example; a tab with Outline,
    canvas and Inspector; tools Select, Hand, Table, Relationship (1:1,
    1:N, N:M with a junction table), Area and Note; drag from column to
    column to create a foreign key, quick edit on the canvas, the Phase 25
    dialog in model mode, multi-select, align, colors, undo/redo, Ctrl+S.
    A 500-table model measured. **Closes the 3.2 milestone.**
    **Done (2026-12-09):** `gate_modeler` draws the model from scratch
    through the window (tables placed and named on the canvas, a 1:N
    relationship by dragging, undo and redo, a note, an area with a color,
    Ctrl+S to the expected DBML, reopened in the same places) and creates
    models from a pg_dump file and a pasted mysqldump; 500 tables at a
    median of 4.1 ms a frame (worst 9.2 ms).
  - **Phase 39 — DBML side by side (M):** a DBML panel in the IDE's own
    editor (highlight, completion, errors), kept in sync with the canvas
    both ways. **Done (2026-12-09):** typing is read into the model after
    a pause, as one undo step that keeps the elements' identity; a change
    on the canvas rewrites the text with the smallest change; a text that
    does not read is underlined and the canvas keeps its model;
    Ctrl+click and the canvas selection move between the two;
    `gate_modeler_dbml` drives it through the window. Released in
    `v0.28.0` with Phases 37 and 38.
  - **Phase 40 — Import and export (M):** import a schema, an SQL file or
    another tool's DBML into an open model; export SQL for the model's or
    another dialect, DBML, PNG/SVG and HTML or Markdown documentation of
    the model. **Done (2026-12-09):** Import… with the tables picked and
    a choice for names the model has (another name, replace, keep), one
    undo step; Export ▸ on the tab and in the tool window;
    `gate_modeler_io` imports a schema and pasted SQL through the window
    and runs the exported SQL on SQLite, PostgreSQL, MySQL and MariaDB.
  - **Phase 41 — Synchronize with a database (L):** create the model in a
    database, synchronize both ways per table and change (update
    database, update model, ignore) with the Phase 27 engine; Diagram… on
    a schema opens the same editor, with Save as Model…. **Closes the 3.3
    milestone** and the modeler plan. **Done (2026-12-09):** Database ▸
    Create in Database… and Synchronize with Database… (the script shown
    first, the model's side one undo step); Diagram… opens the schema in
    the model editor, changed through the table dialog, with the places
    in `.phpide/diagrams/` and Save as Model…; Compare With… takes a model
    as its source. `gate_modeler_sync` creates a database from a model,
    changes both sides, synchronizes each way and finds them the same on
    the four databases; `gate_db_diagram` drives the schema in the
    editor.
  - **Code rules from the start:** the modeler follows D33–D35 of the
    stabilization (Model–View–Update, size limits, English comments). Its
    first component defines the shared MVU types that Phase 34.1 then
    adopts for the whole UI.
  - **Done when:** Part 1 — a gate against SQLite (always) and
    PostgreSQL/MySQL in containers (CI) creates a schema from the modeler,
    compares it with another schema and applies the migration (done,
    `gate_db_modeling`). Part 2 — `gate_modeler` draws a model from
    scratch and from SQL dumps through the window and saves the expected
    DBML; `gate_modeler_sync` creates a database from a model and
    synchronizes both ways on the four databases; screenshots in the three
    themes and a 500-table model within the frame budget.

#### Frontend language servers (2026-12-01, in v1.0 with a Beta badge)

- [x] TypeScript/JavaScript through the project's TypeScript: TypeScript
      7's own server (`tsc --lsp --stdio`) or typescript-language-server
      for 6 and older; HTML and CSS through the vscode servers.
- [x] Every feature the servers offer, routed by file: completion,
      pulled and published diagnostics, hover, parameter info, go to
      declaration/implementation/type/source definition, find usages, call
      hierarchy, rename, quick fixes, refactorings and source actions,
      Optimize Imports (Ctrl+Alt+O), reformat (file or selection), format
      on type, code lenses, inlay hints, semantic tokens, folding, extend
      selection, document symbols, Go to Symbol, linked editing of JSX
      tags, imports updated when files move.
- [x] Linters and formatter of the project beside the language server:
      ESLint, Biome, Oxlint, Oxfmt, dprint; one formatter per file;
      Prettier detected and not run (no language server, no consensus on
      how to run it).
- [x] Actions on save (organize imports, fix all, reformat), Settings ›
      Languages & Frameworks › JavaScript and TypeScript, status bar item,
      per-server logs.
- [x] Services tool window (Alt+8): language servers, runs, debugging,
      commands, connected data sources and the file watcher, with actions.
- **Done when:** `gate_fe` runs every feature against TypeScript 7 and
  typescript-language-server, ESLint and Biome beside TypeScript, and a
  Prettier project left alone — in the default build.
- [x] Prettier run from the project (2 and 3), the missing tools and
      Node.js installed by the IDE, format on type with every formatter,
      actions on save on every save, in the background (L-41, L-43, L-46;
      `gate_fe_format`).
- [x] Imports updated after every move, in the IDE, outside it (the
      watcher pairs the moves) or while it was closed (kept signatures,
      Git), with the references no server updates (styles, markup,
      components) in the same edit, without waiting for the server; linked
      editing of JSX and HTML tag names with the server's word pattern,
      several carets, paste and fragments, in one undo step (L-44, L-45;
      `gate_fe_edit`).

#### Not scheduled yet

Not started, to be ordered after the freeze: framework support
(Laravel/Symfony), Docker.

### Stabilization — Phases 29 to 36 (after the modeler)

Plan of 2026-12-08 (`PLANO-ESTABILIZACAO.md`), every decision confirmed by
the maintainer that day; it starts when the modeler is done.
It trades new features for fewer defects, readable code and real use, and
it closes by the exit criteria below, not by its last phase. On
2026-12-08: about 233,000 lines of Rust (107,000 in `phpide-ui`), about
1,200 `unwrap()` outside tests, 122 of 366 files above 500 lines of
production code, no outside users yet.

**Decisions**

- **D26 — Feature freeze** from Phase 29 until the exit criteria: only bug
  fixes, security, packaging, tests and refactoring that keeps behavior.
  Feature requests become issues labelled `after-stabilization`; a
  limitation only if it loses data or crashes. The one exception is files
  that are not UTF-8 (31.5), which keep real projects from opening.
- **D27 — `v1.0.0` when the stabilization ends** (decided on
  2026-12-10; it was planned for the start of the freeze, step 29.5):
  releases stay `0.x` until the exit criteria hold, then `v1.0.0` is
  tagged after the release checklist (30.2); fixes after it ship as
  1.0.x.
- **D28 — Beta badge** on SQL Server, Oracle, ClickHouse and the frontend
  language servers, and a Status section in the README.
- **D29 — Fix order:** data loss; crashes and frozen windows; the PHP core
  (editor, intelligence, run/debug/test, Git); database tools and HTTP
  Client; Beta areas.
- **D30 — Feedback without telemetry:** nothing leaves the machine on its
  own; Report a Problem shows the text, the user edits it, the browser
  opens the issue.
- **D31 — GitHub releases only; D32 — Linux only:** see
  [Decisions](#decisions).
- **D33 — Model–View–Update in the UI.** Each component has a `State`
  (no egui), a `view` that only draws and returns `Action`s (no I/O, no
  services, no other component's state) and an `update` that applies an
  action or a service event and returns `Effect`s (no egui, tested without
  a UI); services run the effects in the background and send events back.
  Chosen because egui is immediate mode — no retained widgets or data
  binding, which MVC and MVVM assume — and the code already does part of
  it (`Action` enums in the Project view, the Database Explorer, the data
  tabs and the HTTP Client panel; `Command`/`Event` in the database
  worker). Command (the command registry), Strategy (database drivers,
  language servers), Ports and Adapters (`Host`, `SecretStore`, `DocStore`,
  `FileSystem`) and Observer (job channels) are named where they are used.
- **D34 — Size limits** for production code: files up to 500 lines, with
  tests in a file of their own; functions up to 60 lines
  (`clippy::too_many_lines`); up to 7 parameters
  (`clippy::too_many_arguments`); one folder per area in `phpide-ui`.
  Exceptions only for generated code and data tables, listed in
  `docs/CODE-GUIDE.md`.
- **D35 — English comments, only where they help:** `//!` on every
  module, `///` on every public item, body comments only for the why; no
  comments that repeat the code, no history (that goes in the commit), no
  commented-out code.

**Phases**

- [x] **Phase 29 — Freeze (S) — done (2026-12-10):** merge the work in
      progress into `master`; this file and the README with the freeze and
      a Status section (stable and Beta); the open items of Phases 0 and 9
      closed; Beta badges; issue templates and labels. (Tagging `v1.0.0`,
      step 29.5, left this phase on 2026-12-10: it is the last step of the
      stabilization, D27.)
  - **Done when:** the freeze is in effect in this file and the README,
    with the badges, the issue forms and the labels on `master`.
  - **Progress (2026-12-09, branch `fase-29`):** 29.1 — nothing was left
    outside `master` (`685d78e`, `v0.29.0`, CI green). 29.2 — Phase 0
    closed, the freeze in this file, a Status section in the README.
    29.3 — a `Badge` component in the design system (in the gallery) and
    "Beta" on SQL Server, Oracle and ClickHouse (data source dialog and
    the explorer's New menu), on Settings › JavaScript and TypeScript and
    on the frontend servers' status bar menu; `gate_beta.rs` and review
    screenshots in the three themes (`beta_screenshots`). 29.4 — issue
    forms (bug, crash or frozen window, feature request with
    `after-stabilization`), `.github/labels.json` with the `Labels`
    workflow that creates the labels on `master`. No private security
    channel (2026-12-10): every problem, security ones included, goes to a
    GitHub issue; the modeler carries no Beta badge. `v0.30.0`
    (2026-12-10) ships the first fixes of the stabilization (Phase 31 and
    the status bar), `v0.31.0` (2026-12-10) the robustness work of Phase
    32, `v0.32.0` (2026-12-14) the long-session memory fixes and the code
    rules of Phase 33. `v1.0.0` waits for the end of the stabilization.
- [ ] **Phase 30 — Feedback and daily use (S, then ongoing):**
      Help › Report a Problem… (version, distribution, install type, PHP
      language server, last crash report and log lines, shown and editable,
      then opened as a GitHub issue); `docs/RELEASE-CHECKLIST.md` run on
      the nightly before every tag; the maintainer uses only PHP IDE for
      PHP work; issues triaged weekly; an announcement after `v1.0.0`.
  - **Progress (2026-12-09):** 30.1 done — `src/report/` in
    Model–View–Update form (`state`, `view`, `update`, `service`,
    `tests`): Help › Report a Problem… and a button on the crash notice
    open the dialog; Open Issue on GitHub fills the repository's issue
    form by its field ids, and above 7,000 characters the long texts go to
    the clipboard with a note to paste them; Copy Text; nothing leaves the
    IDE. Eight `update` tests without egui, `gate_report.rs` (the browser
    is recorded, not opened) and `report_screenshots`. 30.2 written:
    `docs/RELEASE-CHECKLIST.md`.
- [x] **Phase 31 — File and editor integrity (M) — done (2026-12-21):** property tests of the
      text model and the editor (edits, multiple carets, Unicode, CRLF,
      undo/redo); nightly fuzzing of file reading, change sets, LSP and
      DBGp messages and the SQL splitter; saving keeps the file's mode,
      symlinks and hard links (P-19); killing the IDE while typing and
      saving leaves no truncated file and loses nothing older than 2 s;
      files that are not UTF-8 open and save in their own encoding (P-20).
  - **Progress (2026-12-10, branch `fase-31`):** 31.3 done — `write_atomic`
    keeps the file's mode and owner, follows symbolic links (the link stays,
    its target gets the text; a dangling link creates its target), rewrites
    a file with other hard links in place (a full copy first, which takes
    the name if the write in place fails), and no longer follows a link
    planted at the temporary's name (P-19); ten `fsutil` tests and
    `gate_save.rs` through the editor (executable, link and hard link).
    31.1 done — `tests/text_properties.rs` with `proptest`: change sets
    against a `String` model and their inverse, mapped positions, and
    edits, undos and redos against the history (checked with 2,000 cases
    each). 31.5 done — `phpide_core::encoding`: a byte order mark wins,
    valid UTF-8 is UTF-8, a NUL near the start is a binary file (it does
    not open), and anything else is windows-1252, which reads every byte
    as its own character, so the file saves back unchanged even when the
    guess is wrong. The file saves in its own encoding; a character the
    encoding cannot store fails the save (file untouched, buffer still
    modified). The status bar shows the encoding, and its menu reopens the
    file in another one or converts it (15 encodings). Find and Replace in
    Files and workspace edits read and write other encodings too (P-20);
    tests in `encoding/tests.rs`, `tests/encodings.rs` and
    `gate_encoding.rs`. 31.4 done — `gate_kill.rs` runs the test binary
    as a child that types into two files and saves one or the other, kills
    it with SIGKILL after 2 to 7 s (six rounds) and checks that every file
    is whole, that recovery pairs each file with its own text and holds
    everything typed until the autosave before the kill; on the way, the
    recovery folder could pair a file with another file's text when killed
    between its writes (fixed: new names per save, the index last). 31.2
    done — `crates/phpide-fuzz` (file reading and encodings, change sets,
    language server frames and results, Xdebug packets, SQL splitting)
    under libFuzzer in `fuzz/` every night (the `Fuzz` workflow) and on
    3,000 inputs per push; it found that a huge `Content-Length` from a
    language server aborted the IDE. Done on 2026-12-21: eleven nights of
    fuzzing in a row with nothing found. Not in the criterion, left for
    later: multiple carets in the property tests.
- [ ] **Phase 32 — Robustness (L):** a CI ratchet on `unwrap`/`expect`
      outside tests, zero in `phpide-core`, `phpide-editor`, `phpide-lsp`
      and `phpide-dbgp`; background jobs catch their panics and report
      them; opening and saving off the UI thread through a `FileSystem`
      port; a nightly corpus of real projects (Laravel, Symfony,
      WordPress, Magento) with time, memory and frame budgets; a weekly
      two-hour session (memory, file descriptors, orphan processes); a
      weekly flaky-test run.
  - **Progress (2026-12-10):** 32.1 — `scripts/unwrap-ratchet.py` in the
    `lint` job (322 at first, 261 now; the baseline only goes down);
    `phpide-core`, `phpide-editor`, `phpide-lsp` and `phpide-dbgp` with no
    `.unwrap()` outside tests (`deny(clippy::unwrap_used)`), mostly through
    `phpide_core::sync::Locked`, which opens a lock poisoned by a panic
    elsewhere instead of panicking too. 32.2 — the `JobSystem` catches a
    job's panic and fails the job with its message (before, the result
    never came: the recovery autosave stopped, Find in Files searched for
    ever); the crash hook leaves no crash report for it. Outside the
    `JobSystem`, `phpide_core::diag::recover` guards the language server
    reader (a message it fails on is skipped), the Xdebug engine (it ends
    with `EngineEvent::Failed` and the UI says why; a connection that is
    not Xdebug no longer ends the listener), the database connections
    (the console's run ends with "Disconnected") and the file watcher.
    32.6 — `scripts/flaky-round.sh` runs the interface test binaries
    (plain and experimental) four copies at a time and lists the tests
    that failed in any run; the `Flaky tests` workflow runs it every
    Sunday (three rounds). Its first round found one: a move gate with
    the real TypeScript server ran into the 15 s timeout under load.
    32.3 — `phpide_core::file_io`: the `FileSystem` port (the disk, and
    `SlowFs` for the tests), a worker thread per workspace that reads and
    writes in the order asked, and a UI that waits 4 ms at most; tabs open
    when read ("Opening…"), saves end when written ("Saving…" on the tab,
    typing goes on, what waits for the save waits for the write, closing
    waits), reloads, the Composer discovery and the usages preview in the
    background. Gate `gate_file_io` (a 5 s disk; no frame waits for it)
    and, in release, every frame within 16.6 ms (3.8 ms opening, 2.5 ms
    saving). 32.4 — `scripts/corpus.sh` and the nightly `Corpus` workflow:
    Laravel, Symfony, WordPress and Magento at fixed tags, the IDE without
    a screen (`corpus.rs`, frames timed without the accessibility tree the
    test harness builds): ready, completion, definition, usages, rename
    preview, the largest file paged through, within budgets of time,
    memory and the 95th percentile frame; Laravel on every push too. It
    found two slow paths, fixed: a file that is one huge array (50 ms a
    page, now 6) and the Find tool window laying out every row of 5,075
    usages. 32.5 — `session.rs` and the weekly `Long session` workflow:
    two hours of cycles (open a project with PHPantom, edit, save,
    complete, run a script, switch Git branches, a debug connection, a
    terminal, a SQL console, close), sampling memory, open files, threads
    and child processes (the heap exactly, through a counting allocator
    in the test binary). It found, fixed: a zombie left by every terminal
    tab closed; finished runs and the run log kept for the whole session;
    and a change seen just before closing a project handled afterwards,
    on the Home screen — which indexed the whole home folder. Left: the
    corpus green for 14 nights in a row and the first weekly session
    within its limits.
  - **Progress (2026-12-21):** the first weekly session (12/12) failed
    and the second (19/12) passed, after the fixes of 2026-12-14. The
    corpus failed on eight nights of eleven, every time on the 95th
    percentile frame on the CI's slower machine — WordPress mostly, at 16
    to 31 ms. Measured frame by frame, paging through WordPress's
    `formatting.php` with PHPantom: the IDE asked again for the whole
    file's semantic tokens on every frame while an answer was on its way
    (and dropped each answer); code lenses were resolved for the whole
    file at once, each answer carrying every reference (250 KB for one of
    1,360), and the server counted them in every core while the window
    paged; and the 1,300 inlay hints and the semantic colors of the whole
    file were rebuilt on every frame, the whole text hashed for the blame.
    Fixed: one question per revision; lenses resolved near the view once
    it stands still (200 ms), the answer moved instead of copied; hints
    near the view; colors built once per answer; the hash once per
    revision; language servers at nice 10, below the window. Locally the
    95th percentile of WordPress went from 8–12 to 5 ms (the slowest page
    from 27–55 to 7–16 ms). The weekly round of flaky tests failed on a
    timing taken as the worst of three with four copies at once (SQL
    completion in 500 tables): now the fastest of five. Left: 14 green
    nights from 2026-12-22.
- [x] **Phase 33 — Code rules and CI ratchet (S) — done (2026-12-14):**
      `docs/CODE-GUIDE.md` (MVU with a small component end to end, the
      patterns, the limits, the comment rules, the folder layout); a
      script that measures file and function size, parameters, Portuguese
      comments and loose files, with a baseline that may only shrink;
      `[workspace.lints]`, `clippy.toml`, `missing_docs` and `cargo doc`
      without warnings in the CI.
  - **Progress (2026-12-14):** `docs/CODE-GUIDE.md`, with the Report a
    Problem dialog as the component end to end, linked from
    `CONTRIBUTING.md` and `ARCHITECTURE.md`. `scripts/code_limits.py`
    measures files over 500 lines of production code, functions over 60
    lines or 7 parameters (Clippy with `--force-warn`, so an `#[allow]`
    does not hide them, with and without the frozen features), public
    items of the library crates without docs, modules without `//!`, test
    modules inside production files, comment lines in Portuguese and loose
    files in `phpide-ui`; the exceptions are read from the guide (none
    yet). Baseline of 2026-12-14 (`scripts/code-limits-baseline.txt`,
    1,173 cases): 120 files over 500 lines (6 over 2,000), 455 functions
    over 60 lines (193 over 100), 18 over 7 parameters, 2,362 public items
    without docs, 8 modules without `//!`, 228 files with inline tests,
    1,637 comment lines in Portuguese in 75 files, 120 loose files (tests
    and gates included). The
    `lint` job runs the script's own tests (`scripts/test_code_limits.py`,
    a 501-line file fails) and `--check`, and `cargo doc` with
    `-D warnings` in both builds (about 20 broken links and tags fixed).
    `[workspace.lints]` in `Cargo.toml` (every crate has
    `lints.workspace = true`) and `clippy.toml` with the thresholds;
    `scripts/rust_source.py` is what the two ratchets share.
  - **The weekly two-hour session failed (heap 1.6 → 1.8 MB, over the
    10 % allowed) and is fixed here.** Found with a probe that kept the
    call stack of every allocation made in ten cycles and listed those
    still alive five cycles later: the run log kept the last 1,000 lines
    (now 100; nothing in the IDE reads them); egui kept the scroll
    position of every run's output and test tree, and an animation for
    each of their scroll bars, after the run was gone (now dropped with
    the run; a UI test checks the scroll position); and the session
    counted its own bookkeeping — every process of every cycle, kept for
    the orphan check — as the IDE's heap (now only those still running).
    The heap is printed to the kilobyte.
- [ ] **Phase 34 — Model–View–Update in the UI (L):** the shared MVU
      types (from the modeler); the Project view as the pilot and the
      reference; `PhpIdeApp` (115 fields) as the composition root; one
      area at a time — shell, editor, PHP intelligence, run/debug/test,
      Git, Settings, database, HTTP Client, frontend; a guard test (no
      `view` calls a service, the file system, a process or the network;
      no `update` uses egui). Gates stay green and reference screenshots
      do not change.
- [ ] **Phase 35 — Lean files and crates (L):** feature folders in
      `phpide-ui`, nothing loose at its root but the entry point; tests and
      gates out of production files; the large files split by
      responsibility (`graphql.rs`, `nosql_tabs.rs`, `transfer.rs`,
      `request_view.rs`, the editor's `widget.rs`, `script_crypto.rs`,
      `introspect.rs`, `phpide-lsp`); database, HTTP Client, frontend and
      design as crates of their own, with build times measured.
- [ ] **Phase 36 — Comments and teaching documentation (M):** comments in
      English (about 1,460 lines in 90 files today); module and public
      item docs; `docs/ARCHITECTURE.md` with the MVU flow;
      `docs/CODE-TOUR.md` (opening a file, Go to Definition, running a
      PHPUnit test, end to end); `CONTRIBUTING.md` and ten good first
      issues.

Phases 29 and 30 start together; 31, 32 and 33 can run in parallel; 34,
35 and 36 need them and run together, one area at a time.

**Exit criteria** (all at once): Phases 29–36 closed; four weeks without
an open data-loss or reproducible crash issue, counted after the last
refactor reaches `master`; the real-project corpus green for 14 nights in
a row; no flaky test in the weekly run; every outside issue triaged within
7 days. (A count of outside users left the criteria on 2026-12-10: the
announcement waits for `v1.0.0`.) Then `v1.0.0` is tagged, after the
release checklist, and the ratchets, the architecture guard and the
corpus stay on for every new phase.

## Deferred work

Everything postponed in Phases 0–7, in one place (2026-11-24). The
Portuguese plan in the claude.ai project keeps the same list.

### After the stabilization, not scheduled yet

On top of the feature plans above:

- Editor and intelligence: code font ligatures (the text engine does not
  shape them; off by decision today).
- Terminal: mouse reporting to programs; its own window (dropped from 1.x by the maintainer)
  (1.x).
- Recent Locations with syntax colors in the snippets; IntelliJ `.icls`
  color scheme import.
- Git: line-by-line staging inside a hunk; editing the right side of a
  diff; a three-way merge tool; interactive rebase; stash; cherry-pick and
  checkout of a revision from the log; credential prompts inside the IDE.
- Optional / after-v1.0 requirements: RF-PRJ-09, RF-PRJ-15, RF-NAV-03,
  RF-NAV-09, RF-NAV-23, RF-NAV-27, RF-SEL-06, RF-TAB-12 (analysis colors),
  RF-TAB-13, RF-TAB-18, RF-HL-13, RF-HL-15.
- Partial requirements without a phase yet: RF-TAB-20 (split by
  dragging), RF-TAB-21 (move to the other split from the tab), RF-TAB-22
  (several splits, equalize), RF-HL-03 (one list to add/edit/remove
  patterns), RF-HL-05 (UI for custom file types), RF-HL-06 (user TextMate
  grammars), RF-HL-07 (configurable ignore patterns), RF-UI-07 (mnemonic
  bookmarks).
- Not planned: RF-PRJ-13 (macOS-only in PhpStorm); Windows and macOS
  versions (D32); store packages — Snap Store, Flathub and others — and
  the Flathub submission that was deferred here (D31; the Flatpak bundle
  stays in the GitHub releases, on runtime 26.08, supported until
  2028-09).

## Known issues carried over

- Database grid shows an unknown total by default on purpose; an explicit
  count action is pending (Phase 17).
- MariaDB stores JSON as LONGTEXT: its documents read as text (MySQL's
  as JSON).

## Baseline results

Run `20261123-185315` (Linux 7.0, rustc 1.99.1, release profile for benches).

**Gates:** fmt ok; clippy ok after gating two test-only routing helpers
behind `experimental`; 376 workspace tests passed (102 in `phpide-ui` with
`--features experimental`); Composer + intelephense gate passed; run/debug
gate passed (6 tests). The machine has no Xdebug loaded in the system PHP and
no `phpunit` on `PATH`, so Phase 1 must make the run/debug gates report which
binaries they used instead of a plain "ok".

**Editor pipeline, old `TextEdit` editor** (median; frame budget at 60 fps is 16.6 ms):

| Step | 2k lines | 10k lines | 54k lines |
|---|---:|---:|---:|
| rope → String | 0.00 ms | 0.02 ms | 0.16 ms |
| clone + compare | 0.00 ms | 0.01 ms | 0.13 ms |
| syntect highlight, whole file | **67.7 ms** | **338.8 ms** | **1716.6 ms** |
| layout, cache miss (after edit) | 5.7 ms | 28.3 ms | 165.0 ms |
| layout, cache hit (idle frame) | 1.4 ms | 7.8 ms | 38.7 ms |
| tree-sitter folding (per edit) | 12.5 ms | 67.2 ms | 340.5 ms |
| **Frame without edit** | **69 ms (~14 fps)** | **347 ms (~3 fps)** | **1.76 s** |
| **Frame after a keystroke** | **86 ms** | **434 ms** | **2.22 s** |

Every repaint (typing, mouse move, hover) pays the full syntect cost, so even
a 2k-line file misses the frame budget four times over. Copying the rope and
comparing strings is negligible; the cost is highlighting and laying out the
whole file. Phase 3 targets: highlight and lay out only the visible lines,
reparse incrementally, and stay under 16.6 ms per frame at 54k lines.

Release binary: 28 MB.

## Phase 3 results

`cargo bench -p phpide-editor --bench editor_pipeline` (release, Linux,
real egui frames of the widget at 1280×800 plus tessellation; budget 16.6 ms):

| Step | 2k lines | 10k lines | 54k lines |
|---|---:|---:|---:|
| Open + first frame | 44.8 ms¹ | 2.0 ms | 9.4 ms |
| Background parse + structure | 8.3 ms | 128 ms | 637 ms |
| Scroll frame, median / worst | 0.22 / 0.52 ms | 0.59 / 1.16 ms | 0.79 / 1.13 ms |
| Idle frame | 0.13 ms | 0.14 ms | 0.19 ms |
| Keystroke frame, median / worst | 0.68 / 1.09 ms | 1.23 / 2.76 ms | 4.65 / 7.16 ms |

¹ Includes the font atlas and query compilation, paid once per process.

The first parse of a large file runs on a worker thread; frames before it
arrives show plain text, then the tree catches up by replaying the edits made
meanwhile. Folds and blocks (`Structure`) are recomputed in the background,
at most every 300 ms.

