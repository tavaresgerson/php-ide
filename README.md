<div align="center">

<img src="packaging/linux/icons/256x256/io.github.tavaresgerson.PhpIde.png" width="96" alt="">

# PHP IDE

**A native PHP IDE for Linux, written in Rust.**

PhpStorm's shortcuts and navigation, a bundled PHP language server, the debugger,
tests, Git, databases and an HTTP client in one window. Free and open source,
with no proprietary components.

[![CI](https://github.com/tavaresgerson/php-ide/actions/workflows/ci.yml/badge.svg)](https://github.com/tavaresgerson/php-ide/actions/workflows/ci.yml)
[![Latest release](https://img.shields.io/github/v/release/tavaresgerson/php-ide)](https://github.com/tavaresgerson/php-ide/releases/latest)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue)](#license)
![Linux: X11 and Wayland](https://img.shields.io/badge/Linux-X11%20%7C%20Wayland-informational)

[**Download**](#install) · [Features](#features) · [Build from source](#build-from-source) · [Shortcuts](#keyboard-shortcuts) · [Roadmap](docs/ROADMAP.md)

</div>

<picture>
  <source media="(prefers-color-scheme: light)" srcset="docs/screenshots/editor-light.png">
  <img src="docs/screenshots/editor-dark.png" alt="PHP IDE with a PHP project open: the Project view, OrderService.php with code lenses, inlay hints and Git change markers, the minimap and the Structure tool window">
</picture>

## Why PHP IDE

- **Native.** One Rust binary drawn on the GPU: no JVM, no Electron. The
  editor stays smooth on 50,000-line files.
- **Your PhpStorm muscle memory works.** Shift Shift, Ctrl+N, Alt+Enter,
  Ctrl+B, Shift+F6, F7/F8… and a keymap you can change.
- **Everything in the box.** The PHPantom language server ships with the
  IDE. Xdebug, PHPUnit with coverage, Git, a real terminal, database tools
  and a Bruno-compatible HTTP client are built in.
- **Open all the way.** MIT or Apache-2.0, no proprietary components, no
  account. It uses the PHP, Composer, Git and Node.js already on your
  system.
- **Careful with your work.** Unsaved changes survive a crash. Logs and
  crash reports stay on your machine.
- **Accessible.** Every control is named for screen readers, dialogs follow
  the Tab order, and there are dark, light and high-contrast themes.

> [!NOTE]
> **Status: stabilizing for 1.0.** Since 2026-12-09 the project is in a
> feature freeze: only fixes, tests and refactoring that keeps behavior go
> in until 1.0 is stable. Feature requests are welcome and wait with the
> `after-stabilization` label. See [Status](#status),
> [docs/ROADMAP.md](docs/ROADMAP.md) and [CHANGELOG.md](CHANGELOG.md).

## Status

| Area | Status |
|---|---|
| Editor, PHP intelligence (PHPantom), run, debug and test, Git | Stable |
| Databases: PostgreSQL, MySQL, MariaDB, SQLite, Redis, MongoDB | Stable |
| Databases: SQL Server, Oracle, ClickHouse | **Beta** |
| Database modeler (DBML models, diagrams, compare and sync) | New in 0.27–0.29 |
| HTTP Client (Bruno collections) | Stable |
| JavaScript, TypeScript, HTML and CSS language servers | **Beta** |

Beta areas are marked in the IDE. They are new and less tested: please
report what goes wrong with **Help › Report a Problem…**, which fills in a
GitHub issue with the version, the system and the last log lines — you see
and edit everything, and nothing is sent until you submit it on GitHub.
Security problems go privately, as [SECURITY.md](SECURITY.md) explains.

## Features

### PHP intelligence

![Completion of $order-> with the documentation of total() beside the list](docs/screenshots/completion.png)

- Completion with documentation, parameter info (Ctrl+P) and quick
  documentation (Ctrl+Q).
- Go to definition, implementation, super method and type declaration; find
  usages; type and call hierarchies.
- Rename (Shift+F6), quick fixes and context actions (Alt+Enter), reformat
  (Ctrl+Alt+L).
- Code lenses ("6 references", "Tests: OrderServiceTest") and inlay hints for
  parameter names.

It comes from [PHPantom](https://github.com/PHPantom-dev/phpantom_lsp), a
PHP language server in Rust shipped with the IDE; intelephense and phpactor
work too. Without a server, syntax errors, folding and structure still work
offline through tree-sitter.

### JavaScript, TypeScript, HTML and CSS

- The language server of the project's TypeScript: TypeScript 7's own
  (`tsc --lsp`, no Node.js needed) or, for TypeScript 6 and older,
  typescript-language-server. HTML and CSS through the vscode servers.
- Completion with auto-imports, diagnostics, quick documentation, parameter
  info, go to declaration/implementation/type/source definition, find
  usages, call hierarchy, rename, quick fixes and refactorings, optimize
  imports (Ctrl+Alt+O), reformat, code lenses, inlay hints, semantic
  highlighting, folding, extend selection, and the names of a JSX or HTML
  tag and its closing tag edited together (typing, several carets, paste,
  fragments; one undo step).
- Imports and references updated when a file or folder moves — in the
  Project view, outside the IDE (`git mv`, a terminal, another program),
  or while it was closed (found when the project opens, from what the IDE
  kept of its files and from Git); offered in a notification, or applied
  at once if Settings say so. Besides the TypeScript server's imports, the
  IDE itself updates what no server does: `@import`/`@use`/`@forward`/
  `url()` in CSS, SCSS and Less, `src`/`href`/`srcset` in HTML, imports in
  Vue, Svelte and Astro components, and imports of styles and assets in
  code. The files move at once; the edits follow when the server answers,
  with progress and Cancel in the status bar, as one step of Undo Last
  Refactoring.
- The project's linters and formatter beside the language server, each
  with its own problems and fixes: ESLint, Biome, Oxlint, Oxfmt and dprint
  start when the project configures and installs them; Prettier runs from
  the project's `node_modules` (2 or 3, with its configuration, plugins and
  ignore files) for every file type it formats.
- What is missing can be installed from the status bar, Settings and
  Services: the language servers into the IDE's own folder, the project's
  tools into its `devDependencies` (with its package manager, after you
  confirm), and Node.js itself (the official LTS build, checked against
  its SHA-256) when the system has none.
- Optional actions on save (organize imports, fix what the linters can fix,
  reformat) on every save — Ctrl+S, Save All, before a run or a Git
  command, on close — in the background with progress and Cancel, and
  format while typing with whoever formats the project, in Settings ›
  Languages & Frameworks › JavaScript and TypeScript.

### Editor and navigation

- Multiple carets, incremental highlighting, folding, split views,
  find/replace and a minimap.
- Search Everywhere, Go to Class / File / Symbol, Recent Files and Recent
  Locations, Find and Replace in Files with a scope and a file mask.
- Project view with scopes, file nesting and Sources / Tests / Excluded
  folders; new files from templates (PSR-4 classes, PHPUnit tests,
  `composer.json`, `Dockerfile`…).
- A Markdown editor with a live preview.

### Run, test and debug

![The PHPUnit test tree of OrderServiceTest with one failed test and its message](docs/screenshots/tests.png)

- Run configurations for PHP scripts, Composer scripts and PHPUnit.
- Run the test or the class at the caret (Ctrl+Shift+F10), rerun the
  failed ones, and see coverage in the gutter and in the Project view.
- Output links open the file at the line.

![A debug session paused on a breakpoint in OrderService::place(), with the frames and the $order object expanded](docs/screenshots/debugger.png)

- Xdebug: breakpoints with conditions, step into / over / out, frames,
  variables and watches, evaluate expression (Alt+F8).

### Git

![The Commit tool window beside a side-by-side diff of OrderService.php](docs/screenshots/git.png)

- Commit with hunk staging from the side-by-side diff; Amend; the hooks'
  output.
- Branches popup, update, push and pull; a log with filters and each
  commit's diff; rollback; merge conflicts.

### Databases

![A PostgreSQL console with a query result and the Database explorer showing the shop schema](docs/screenshots/database.png)

- PostgreSQL, MySQL, MariaDB, SQL Server, Oracle, ClickHouse, SQLite, Redis
  and MongoDB, with TLS and SSH tunnels (Oracle needs Oracle Instant
  Client installed).
- SQL consoles with completion from the schema, parameters, EXPLAIN as a
  tree or a diagram, and manual transactions.
- A data editor whose changes wait, with the SQL they become, until Submit.
- Export to CSV, TSV, JSON, SQL inserts, Markdown or HTML; import CSV, TSV
  and JSON; dump and restore through `pg_dump`, `mysqldump` and friends.

### HTTP Client

![A POST request to the shop's own API with its JSON body and the 201 Created response](docs/screenshots/http-client.png)

- [Bruno](https://www.usebruno.com) collections (`.bru` and OpenCollection
  YAML) kept in your repository; they keep opening in Bruno.
- Environments, with secret values kept out of Git; Basic, Bearer, API key,
  Digest and OAuth 2.
- Scripts, assertions and tests; collection runs in the test tree.
- HTTP/1.1, HTTP/2 and HTTP/3; the collection's or the IDE's proxy (HTTP,
  HTTPS, SOCKS), CA and client certificates (PEM or PFX); responses of any
  size, and image previews (PNG, JPEG, GIF, WebP, BMP, ICO, SVG).
- Import from Postman and cURL; copy as cURL or PHP (Guzzle, ext-curl).

### Themes

| Dark | Light | High contrast |
|---|---|---|
| [![Dark theme](docs/screenshots/editor-dark.png)](docs/screenshots/editor-dark.png) | [![Light theme](docs/screenshots/editor-light.png)](docs/screenshots/editor-light.png) | [![High-contrast theme](docs/screenshots/editor-high-contrast.png)](docs/screenshots/editor-high-contrast.png) |

## Install

Download the packages from the
[latest release](https://github.com/tavaresgerson/php-ide/releases/latest)
(each `v*` tag is built and published by the CI, with a `SHA256SUMS` file):

```bash
sudo apt install ./phpide_<version>_amd64.deb      # Debian, Ubuntu
chmod +x PHP_IDE-<version>-x86_64.AppImage && ./PHP_IDE-<version>-x86_64.AppImage
flatpak install --user PHP_IDE-<version>-x86_64.flatpak
```

The [nightly](https://github.com/tavaresgerson/php-ide/releases/tag/nightly)
pre-release has the same packages built from `master` after every push that
passes the CI, under fixed names (`phpide_nightly_amd64.deb`,
`PHP_IDE-nightly-x86_64.AppImage`, `PHP_IDE-nightly-x86_64.flatpak`).

The IDE uses the PHP, Composer, Git and Node.js of your system; the Flatpak
runs them on the host through `flatpak-spawn --host`. Debugging needs the
Xdebug extension. To build the packages yourself, see
[CONTRIBUTING.md](CONTRIBUTING.md#packages).

## Build from source

You need Rust stable. Then:

```bash
git clone https://github.com/tavaresgerson/php-ide.git
cd php-ide
bash scripts/fetch-phpantom.sh        # the PHP language server, SHA-256 checked
cargo run --release -p phpide-ui -- /path/to/php-project [files...]
```

Without a project argument the Welcome screen opens. Extra arguments open
files in tabs.

The Plugins and Learn tabs of the Welcome screen are frozen until v1.0 and
hidden by default. To see them:

```bash
cargo run --release -p phpide-ui --features experimental -- /path/to/project
```

To see every UI component in every theme, density and state:

```bash
cargo run -p phpide-ui -- --gallery
```

## PHP language server

PHP IDE ships [PHPantom](https://github.com/PHPantom-dev/phpantom_lsp)
(MIT), a PHP language server in Rust, and runs it as a separate process:
the packages install it as `<prefix>/lib/phpide/phpantom_lsp`. In a source
checkout, `bash scripts/fetch-phpantom.sh` downloads the release pinned in
`third_party/phpantom.lock` (its SHA-256 is checked) into
`third_party/phpantom/`.

Settings › PHP › Language Server chooses the engine (Automatic, PHPantom,
intelephense, phpactor or a command of your own) for every project or for
one project (stored in `.phpide/project.json`). It shows the server in use,
restarts it, opens its log and opens the project's `.phpantom.toml`
(created by `phpantom_lsp init --yes` only when you ask). Automatic looks,
in this order, for:

1. the `PHPIDE_LSP` environment variable (a whole command line; it wins
   over the setting), e.g. `PHPIDE_LSP="phpactor language-server"`
2. PHPantom installed with the IDE, then `third_party/phpantom/`, then
   `phpantom_lsp` on `PATH`
3. `third_party/node_modules/.bin/intelephense` (`npm ci --prefix third_party`),
   then `intelephense` on `PATH`
4. `phpactor` on `PATH`

PHPantom gets the folders marked Excluded and the extensions File Types
maps to PHP, and attached projects as workspace folders. If the server
crashes it is started again, waiting longer each time (three times in five
minutes at most).

## Keyboard shortcuts

The ones you will use first:

| Keys | Action |
|---|---|
| Shift Shift | Search Everywhere |
| Ctrl+N / Ctrl+Shift+N | Go to Class / File |
| Alt+Enter | Context actions and quick fixes |
| Ctrl+B / Ctrl+Click | Go to definition |
| Shift+F6 | Rename |
| Shift+F10 / Shift+F9 | Run / Debug |
| Ctrl+K | Commit |
| Ctrl+Alt+S | Settings (Keymap: change any shortcut) |

<details>
<summary><b>All shortcuts</b></summary>

| Keys | Action |
|---|---|
| Shift Shift | Search Everywhere |
| Ctrl+N / Ctrl+Shift+N / Ctrl+Alt+Shift+N | Go to Class / File / Symbol |
| Ctrl+E (twice: edited only) / Ctrl+Shift+A | Recent Files / Find Action |
| Ctrl+S / Ctrl+Z / Ctrl+Shift+Z | Save / Undo / Redo |
| Ctrl+F4 / Ctrl+Shift+T | Close tab / Reopen closed tab |
| Alt+←/→ / Ctrl+Tab | Previous/next tab / Switcher |
| Ctrl+Alt+←/→ / Ctrl+Shift+Backspace | Back / Forward / Last edit location |
| Alt+F1 | Select In: Project view, file manager, terminal |
| Ctrl+Shift+C / Ctrl+Alt+Shift+C | Copy path / Copy reference (`path:line`) |
| Ctrl+Alt+] / Ctrl+Alt+[ | Next / previous project window |
| Ctrl+Space | Completion (also opens while typing; Tab walks snippet placeholders) |
| Ctrl+Q / Ctrl+P | Quick Documentation / Parameter Info |
| Alt+Enter / Shift+F6 / Ctrl+Alt+L | Context actions / Rename symbol / Reformat code |
| Ctrl+F12 | File Structure |
| Ctrl+B / Ctrl+Alt+B / Ctrl+U | Go to definition / implementation / super method (in Markdown, Ctrl+B / Ctrl+I: bold / italic) |
| Ctrl+H / Ctrl+Alt+H | Type Hierarchy / Call Hierarchy |
| Ctrl+W / Ctrl+Shift+W | Extend / Shrink Selection |
| Ctrl+click | Go to definition, or follow a link (`require` paths) |
| Ctrl+F / Ctrl+R / F3 | Find / Replace / Find next in the editor |
| Ctrl+Shift+F / Ctrl+Shift+R | Find in files / Replace in files (folder scope, file mask) |
| Ctrl+Shift+E (twice: changed only) | Recent Locations |
| F2 / Shift+F2 | Next / previous problem |
| Ctrl+/ / Ctrl+D / Ctrl+Y | Comment line / Duplicate / Delete line |
| Alt+Shift+↑/↓ | Move line up / down |
| Alt+J / Ctrl+Alt+Shift+J / Alt+click | Next occurrence / All occurrences / Add caret |
| Ctrl+Shift+− / Ctrl+Shift+= | Collapse / Expand fold |
| Shift+F10 / Shift+F9 / Ctrl+F2 | Run / Debug the selected configuration / Stop |
| Ctrl+Shift+F10 / Ctrl+Shift+F9 / Ctrl+F5 | Run / Debug the test or script at the caret / Rerun |
| Alt+F8 / Ctrl+Shift+F8 | Evaluate expression / View breakpoints (conditions) |
| F9 | Toggle breakpoint (Resume while debugging) |
| F7 / F8 / Shift+F8 | Step into / over / out |
| Ctrl+K / Ctrl+Shift+K / Ctrl+T | Commit / Push / Update Project (Git) |
| Ctrl+Shift+` / Ctrl+Alt+Z | Git branches / Rollback |
| F7 / Shift+F7 (in a diff) | Next / previous change |
| Alt+1…0, Alt+F12, F12 | Tool windows, Terminal (keeps the keys while focused), last tool window |
| Alt+Insert / Shift+F6 / Delete | New (files from templates) / Rename / Delete in the Project view (typing searches) |
| Ctrl+Shift+F12 / Shift+Esc | Hide all tool windows (maximize editor) / Hide active |
| Space (Project view) | Quick Preview |
| Alt+Enter (in Find Action) | Assign a shortcut to the action |
| Ctrl+Alt+S | Settings (Keymap: change any shortcut) |

</details>

## Logs and crash reports

Logs are in `~/.local/state/phpide/logs/` (Help › Show Log); a crash leaves
a report in `~/.local/state/phpide/crashes/`, shown on the next start and
never sent anywhere.

## Contributing

Issues and pull requests are welcome. [CONTRIBUTING.md](CONTRIBUTING.md)
has the setup, the quality gates the CI runs and the rules of the codebase.

- [docs/ROADMAP.md](docs/ROADMAP.md): plan and phase status
- [docs/REQUIREMENTS.md](docs/REQUIREMENTS.md): PhpStorm reference requirements and their status
- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md): crates, threading and data flow

The screenshots above are rendered by the IDE itself from a small demo
project. To make them again (the database one needs the servers of
`scripts/db-test-servers.sh`):

```bash
eval "$(scripts/db-test-servers.sh up)"
cargo test -p phpide-ui readme_screenshots -- --ignored
```

## License

MIT OR Apache-2.0 for the project's own code. Dependencies keep their own
licenses (see `cargo tree`). Bundled assets: Tabler Icons (MIT), Inter and
JetBrains Mono (SIL OFL 1.1). See `crates/phpide-icons/assets/manifest.json`
and `crates/phpide-ui/assets/fonts/README.md`. The packages include PHPantom
(MIT), which embeds phpstorm-stubs (Apache-2.0): see
`packaging/third-party/`. Intelephense is freeware and is installed
locally through npm, never redistributed.
