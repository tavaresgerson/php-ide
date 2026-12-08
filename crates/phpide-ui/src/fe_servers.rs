//! Frontend language servers: TypeScript/JavaScript, HTML and CSS, plus the
//! project's linters and formatter.
//!
//! The project decides which tools run, by its files: the TypeScript of its
//! `node_modules` (7 and later speak LSP themselves, `tsc --lsp --stdio`;
//! older versions go through `typescript-language-server`), and the
//! configuration of ESLint, Biome, Oxlint, Oxfmt or dprint. Each server has
//! a role for the files it accepts:
//!
//! - one **language server** per file (TypeScript, HTML or CSS): completion,
//!   navigation, hover, rename, refactorings, its own diagnostics;
//! - any number of **linters** (ESLint, Biome, Oxlint): diagnostics and code
//!   actions only;
//! - one **formatter**: Biome, Oxfmt or dprint when the project configures
//!   one, else Prettier when the project configures it (run from its
//!   `node_modules` by a Node helper, [`crate::prettier`]), else the
//!   language server.
//!
//! A missing server is skipped and the reason is shown (NFR-003), with what
//! can install it ([`crate::fe_install`]). Each server's diagnostics are
//! kept apart, so one does not erase another's.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use phpide_lsp::{FileChange, InitOptions, LspClient, LspDiagnostic, LspStatus};
use serde_json::{json, Value};

use crate::fe_install::{FeEnv, IdeSet, Install};
use crate::prettier::{HelperState, PrettierHelper};

/// Extensions of each language.
pub const TS_EXTS: &[&str] = &["ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs"];
pub const HTML_EXTS: &[&str] = &["html", "htm"];
pub const CSS_EXTS: &[&str] = &["css", "scss", "less"];
const JSON_EXTS: &[&str] = &["json", "jsonc"];

/// How long after an edit the diagnostics of pulling servers are asked for.
const PULL_DELAY: Duration = Duration::from_millis(250);

/// The frontend tools the IDE knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FeKind {
    TypeScript,
    Html,
    Css,
    Eslint,
    Biome,
    Oxlint,
    Oxfmt,
    Dprint,
}

impl FeKind {
    pub const ALL: [FeKind; 8] = [
        FeKind::TypeScript,
        FeKind::Html,
        FeKind::Css,
        FeKind::Eslint,
        FeKind::Biome,
        FeKind::Oxlint,
        FeKind::Oxfmt,
        FeKind::Dprint,
    ];

    pub fn name(self) -> &'static str {
        match self {
            FeKind::TypeScript => "TypeScript",
            FeKind::Html => "HTML",
            FeKind::Css => "CSS",
            FeKind::Eslint => "ESLint",
            FeKind::Biome => "Biome",
            FeKind::Oxlint => "Oxlint",
            FeKind::Oxfmt => "Oxfmt",
            FeKind::Dprint => "dprint",
        }
    }

    /// The language server of a file type (one per file).
    pub fn is_language(self) -> bool {
        matches!(self, FeKind::TypeScript | FeKind::Html | FeKind::Css)
    }

    /// Reports problems beside the language server.
    pub fn is_linter(self) -> bool {
        matches!(self, FeKind::Eslint | FeKind::Biome | FeKind::Oxlint)
    }

    /// Whether this tool handles the file.
    pub fn accepts(self, path: &Path) -> bool {
        let Some(ext) = extension(path) else {
            return false;
        };
        let ext = ext.as_str();
        match self {
            FeKind::TypeScript | FeKind::Eslint | FeKind::Oxlint | FeKind::Oxfmt => {
                TS_EXTS.contains(&ext)
            }
            FeKind::Html => HTML_EXTS.contains(&ext),
            FeKind::Css => CSS_EXTS.contains(&ext),
            FeKind::Biome => TS_EXTS.contains(&ext) || JSON_EXTS.contains(&ext) || ext == "css",
            FeKind::Dprint => {
                TS_EXTS.contains(&ext)
                    || JSON_EXTS.contains(&ext)
                    || CSS_EXTS.contains(&ext)
                    || ext == "md"
            }
        }
    }

    pub fn origin(self) -> Option<crate::routing::LspOrigin> {
        match self {
            FeKind::TypeScript => Some(crate::routing::LspOrigin::TypeScript),
            FeKind::Html => Some(crate::routing::LspOrigin::Html),
            FeKind::Css => Some(crate::routing::LspOrigin::Css),
            _ => None,
        }
    }
}

fn extension(path: &Path) -> Option<String> {
    Some(path.extension()?.to_str()?.to_ascii_lowercase())
}

/// Whether a frontend language server (not a linter) handles the file.
pub fn is_frontend_file(path: &Path) -> bool {
    [FeKind::TypeScript, FeKind::Html, FeKind::Css]
        .iter()
        .any(|kind| kind.accepts(path))
}

// ---------------------------------------------------------------------------
// What the project uses
// ---------------------------------------------------------------------------

/// A server to start: the command and its arguments.
#[derive(Debug, Clone, PartialEq)]
pub struct Launch {
    pub kind: FeKind,
    pub command: String,
    pub args: Vec<String>,
    /// What it is, for the status bar and Services ("TypeScript 7.0.2").
    pub label: String,
    /// Its `initializationOptions`.
    pub init: Value,
    /// Its environment beside the IDE's (the `PATH` with the IDE's Node).
    pub env: Vec<(OsString, OsString)>,
}

/// Who formats the files of a language.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Formatter {
    /// A formatter the project configures (Biome, Oxfmt, dprint).
    Tool(FeKind),
    /// The language server's own formatting.
    Language,
    /// Prettier, from the project's `node_modules`.
    Prettier,
}

/// A tool the project needs that cannot run, why, and what installs it.
#[derive(Debug, Clone, PartialEq)]
pub struct Missing {
    pub reason: String,
    pub install: Option<Install>,
}

impl Missing {
    fn new(reason: impl Into<String>, install: Option<Install>) -> Self {
        Missing {
            reason: reason.into(),
            install,
        }
    }
}

/// The frontend tools of a project, from its files.
#[derive(Debug, Clone, PartialEq)]
pub struct FePlan {
    pub launches: Vec<Launch>,
    pub formatter: Formatter,
    /// Configured tools that cannot run, with the reason.
    pub missing: Vec<Missing>,
    /// Prettier formats and can run: its version.
    pub prettier: Option<String>,
}

impl FePlan {
    pub fn formatter_name(&self) -> String {
        match self.formatter {
            Formatter::Tool(kind) => kind.name().to_string(),
            Formatter::Language => "the language server".to_string(),
            Formatter::Prettier => match &self.prettier {
                Some(version) => format!("Prettier {version}"),
                None => "Prettier (not installed)".to_string(),
            },
        }
    }

    /// The installs that fill the gaps, once each.
    pub fn installs(&self) -> Vec<Install> {
        let mut out: Vec<Install> = Vec::new();
        for install in self.missing.iter().filter_map(|m| m.install.clone()) {
            if !out.contains(&install) {
                out.push(install);
            }
        }
        out
    }
}

/// The project's `package.json`, when it has one.
fn package_json(root: &Path) -> Value {
    std::fs::read_to_string(root.join("package.json"))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or(Value::Null)
}

fn any_exists(root: &Path, names: &[&str]) -> bool {
    names.iter().any(|name| root.join(name).is_file())
}

const ESLINT_CONFIGS: &[&str] = &[
    "eslint.config.js",
    "eslint.config.mjs",
    "eslint.config.cjs",
    "eslint.config.ts",
    "eslint.config.mts",
    "eslint.config.cts",
    ".eslintrc",
    ".eslintrc.js",
    ".eslintrc.cjs",
    ".eslintrc.json",
    ".eslintrc.yml",
    ".eslintrc.yaml",
];
const BIOME_CONFIGS: &[&str] = &["biome.json", "biome.jsonc"];
const OXLINT_CONFIGS: &[&str] = &[".oxlintrc.json", ".oxlintrc.jsonc", "oxlint.config.ts"];
const OXFMT_CONFIGS: &[&str] = &[".oxfmtrc.json", ".oxfmtrc.jsonc"];
const DPRINT_CONFIGS: &[&str] = &[
    "dprint.json",
    "dprint.jsonc",
    ".dprint.json",
    ".dprint.jsonc",
];
const PRETTIER_CONFIGS: &[&str] = &[
    ".prettierrc",
    ".prettierrc.json",
    ".prettierrc.json5",
    ".prettierrc.yaml",
    ".prettierrc.yml",
    ".prettierrc.toml",
    ".prettierrc.js",
    ".prettierrc.cjs",
    ".prettierrc.mjs",
    ".prettierrc.ts",
    ".prettierrc.cts",
    ".prettierrc.mts",
    "prettier.config.js",
    "prettier.config.cjs",
    "prettier.config.mjs",
    "prettier.config.ts",
    "prettier.config.cts",
    "prettier.config.mts",
];

/// Files whose change can change the plan (the tools are detected again).
pub fn is_plan_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    name == "package.json"
        || [
            ESLINT_CONFIGS,
            BIOME_CONFIGS,
            OXLINT_CONFIGS,
            OXFMT_CONFIGS,
            DPRINT_CONFIGS,
            PRETTIER_CONFIGS,
        ]
        .iter()
        .any(|names| names.contains(&name))
}

/// Major version of the TypeScript installed in `node_modules`.
pub fn typescript_version(root: &Path) -> Option<(u32, String)> {
    let text = std::fs::read_to_string(root.join("node_modules/typescript/package.json")).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    let version = value["version"].as_str()?.to_string();
    let major = version.split('.').next()?.parse().ok()?;
    Some((major, version))
}

/// The native TypeScript 7 executable of `node_modules` (no Node needed),
/// else its `tsc` script.
fn typescript_native(root: &Path) -> Option<PathBuf> {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => other,
    };
    let exe = if cfg!(windows) { "tsc.exe" } else { "tsc" };
    let native = root
        .join("node_modules/@typescript")
        .join(format!("typescript-{os}-{arch}"))
        .join("lib")
        .join(exe);
    if native.is_file() {
        return Some(native);
    }
    let script = root.join("node_modules/.bin/tsc");
    script.is_file().then_some(script)
}

/// A program of the project (`node_modules/.bin`), else of the PATH.
fn project_bin(root: &Path, name: &str, env: &FeEnv) -> Option<String> {
    crate::fe_install::bin_in(&root.join("node_modules"), name)
        .or_else(|| env.which(name))
        .map(|found| found.to_string_lossy().into_owned())
}

/// A language server: the project's, the IDE's development copy
/// (`third_party`), the IDE's own install, or the PATH.
fn server_bin(root: &Path, name: &str, env: &FeEnv) -> Option<String> {
    let dev = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../third_party/node_modules");
    crate::fe_install::bin_in(&root.join("node_modules"), name)
        .or_else(|| {
            env.dev_servers
                .then(|| crate::fe_install::bin_in(&dev, name))
                .flatten()
        })
        .or_else(|| env.ide_bin(name))
        .or_else(|| env.which(name))
        .map(|found| found.to_string_lossy().into_owned())
}

/// Whether a program is run by Node (a script, or a Windows shim).
fn runs_on_node(program: &str) -> bool {
    let path = Path::new(program);
    if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("cmd"))
    {
        return true;
    }
    let mut head = [0u8; 128];
    let read = std::fs::File::open(path)
        .and_then(|mut f| std::io::Read::read(&mut f, &mut head))
        .unwrap_or(0);
    let head = &head[..read];
    head.starts_with(b"#!") && head.windows(4).any(|w| w == b"node")
}

/// Biome's own executable (`@biomejs/cli-<os>-<arch>`), which runs without
/// Node, when the project has it.
fn biome_native(root: &Path) -> Option<String> {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => other,
    };
    let exe = if cfg!(windows) { "biome.exe" } else { "biome" };
    [format!("cli-{os}-{arch}"), format!("cli-{os}-{arch}-musl")]
        .iter()
        .map(|dir| root.join("node_modules/@biomejs").join(dir).join(exe))
        .find(|p| p.is_file())
        .map(|p| p.to_string_lossy().into_owned())
}

/// The tools of the project at `root`.
pub fn detect(root: &Path) -> FePlan {
    detect_with(root, &FeEnv::system())
}

/// [`detect`] with the tools found where `env` says.
pub fn detect_with(root: &Path, env: &FeEnv) -> FePlan {
    let package = package_json(root);
    let mut launches = Vec::new();
    let mut missing = Vec::new();
    let node = env.node().is_some();
    let tool_env = env.tool_env();
    let needs_node = |name: &str| {
        Missing::new(
            format!("{name} needs Node.js, which was not found"),
            Some(Install::Node),
        )
    };

    // TypeScript and JavaScript.
    match typescript_version(root) {
        Some((major, version)) if major >= 7 => match typescript_native(root) {
            Some(tsc) if !node && runs_on_node(&tsc.to_string_lossy()) => {
                missing.push(needs_node("TypeScript"))
            }
            Some(tsc) => launches.push(Launch {
                kind: FeKind::TypeScript,
                command: tsc.to_string_lossy().into_owned(),
                args: vec!["--lsp".into(), "--stdio".into()],
                label: format!("TypeScript {version}"),
                init: Value::Null,
                env: tool_env.clone(),
            }),
            None => missing.push(Missing::new(
                format!("TypeScript {version} is in node_modules without its executable"),
                Some(Install::Project("typescript")),
            )),
        },
        project => match server_bin(root, "typescript-language-server", env) {
            Some(server) if !node && runs_on_node(&server) => {
                missing.push(needs_node("typescript-language-server"))
            }
            Some(server) => {
                // The project's TypeScript, when it has one; otherwise the
                // server finds one (its own, or the global install).
                let tsserver = root.join("node_modules/typescript/lib/tsserver.js");
                let init = if tsserver.is_file() {
                    json!({ "hostInfo": "phpide", "tsserver": { "path": tsserver } })
                } else {
                    json!({ "hostInfo": "phpide" })
                };
                launches.push(Launch {
                    kind: FeKind::TypeScript,
                    command: server,
                    args: vec!["--stdio".to_string()],
                    label: match project {
                        Some((_, version)) => format!("TypeScript {version}"),
                        None => "TypeScript".to_string(),
                    },
                    init,
                    env: tool_env.clone(),
                });
            }
            None => missing.push(Missing::new(
                "TypeScript: no TypeScript 7 in node_modules and no typescript-language-server",
                Some(Install::Ide {
                    set: IdeSet::TypeScript,
                    latest: false,
                }),
            )),
        },
    }
    let mut vscode_missing = false;
    for (kind, bin) in [
        (FeKind::Html, "vscode-html-language-server"),
        (FeKind::Css, "vscode-css-language-server"),
    ] {
        match server_bin(root, bin, env) {
            Some(server) if !node && runs_on_node(&server) => {
                if !missing.iter().any(|m| m.install == Some(Install::Node)) {
                    missing.push(needs_node("The HTML and CSS servers"));
                }
            }
            Some(server) => launches.push(Launch {
                kind,
                command: server,
                args: vec!["--stdio".into()],
                label: kind.name().to_string(),
                init: init_options(kind),
                env: tool_env.clone(),
            }),
            None => vscode_missing = true,
        }
    }
    if vscode_missing {
        missing.push(Missing::new(
            "HTML and CSS: the vscode-langservers-extracted servers were not found",
            Some(Install::Ide {
                set: IdeSet::Vscode,
                latest: false,
            }),
        ));
    }

    // Linters.
    let eslint = any_exists(root, ESLINT_CONFIGS) || !package["eslintConfig"].is_null();
    if eslint {
        if !root.join("node_modules/eslint").is_dir() {
            missing.push(Missing::new(
                "ESLint is configured but not installed",
                Some(Install::Project("eslint")),
            ));
        } else {
            match server_bin(root, "vscode-eslint-language-server", env) {
                Some(_) if !node => missing.push(needs_node("ESLint")),
                Some(server) => launches.push(Launch {
                    kind: FeKind::Eslint,
                    command: server,
                    args: vec!["--stdio".into()],
                    label: "ESLint".into(),
                    init: Value::Null,
                    env: tool_env.clone(),
                }),
                None => missing.push(Missing::new(
                    "ESLint: vscode-eslint-language-server was not found",
                    Some(Install::Ide {
                        set: IdeSet::Vscode,
                        latest: false,
                    }),
                )),
            }
        }
    }
    let tools = [
        (
            FeKind::Biome,
            BIOME_CONFIGS,
            "biome",
            "lsp-proxy",
            "@biomejs/biome",
        ),
        (FeKind::Oxlint, OXLINT_CONFIGS, "oxlint", "--lsp", "oxlint"),
        (FeKind::Oxfmt, OXFMT_CONFIGS, "oxfmt", "--lsp", "oxfmt"),
        (FeKind::Dprint, DPRINT_CONFIGS, "dprint", "lsp", "dprint"),
    ];
    for (kind, configs, bin, arg, package) in tools {
        if !any_exists(root, configs) {
            continue;
        }
        // Without Node, Biome runs its own executable.
        let command = project_bin(root, bin, env).map(|command| {
            if !node && kind == FeKind::Biome && runs_on_node(&command) {
                biome_native(root).unwrap_or(command)
            } else {
                command
            }
        });
        match command {
            Some(command) if !node && runs_on_node(&command) => {
                missing.push(needs_node(kind.name()))
            }
            Some(command) => launches.push(Launch {
                kind,
                command,
                args: vec![arg.into()],
                label: kind.name().to_string(),
                init: Value::Null,
                env: tool_env.clone(),
            }),
            None => missing.push(Missing::new(
                format!("{} is configured but not installed", kind.name()),
                Some(Install::Project(package)),
            )),
        }
    }

    // The formatter: Biome, Oxfmt or dprint when configured and found,
    // else Prettier when configured.
    let running = |kind: FeKind| launches.iter().any(|l| l.kind == kind);
    let biome_formats = running(FeKind::Biome) && biome_formatter_enabled(root);
    let prettier = any_exists(root, PRETTIER_CONFIGS) || !package["prettier"].is_null();
    let formatter = if biome_formats {
        Formatter::Tool(FeKind::Biome)
    } else if running(FeKind::Oxfmt) {
        Formatter::Tool(FeKind::Oxfmt)
    } else if running(FeKind::Dprint) {
        Formatter::Tool(FeKind::Dprint)
    } else if prettier {
        Formatter::Prettier
    } else {
        Formatter::Language
    };
    let mut prettier_version = None;
    if formatter == Formatter::Prettier {
        match crate::prettier::project_version(root) {
            None => missing.push(Missing::new(
                "Prettier is configured but not installed",
                Some(Install::Project("prettier")),
            )),
            Some(_) if !node => missing.push(needs_node("Prettier")),
            Some(version) => prettier_version = Some(version),
        }
    }
    FePlan {
        launches,
        formatter,
        missing,
        prettier: prettier_version,
    }
}

/// Biome formats unless its configuration turns the formatter off.
fn biome_formatter_enabled(root: &Path) -> bool {
    BIOME_CONFIGS
        .iter()
        .find_map(|name| std::fs::read_to_string(root.join(name)).ok())
        .map(|text| {
            // `biome.jsonc` may have comments: only a plain `false` counts.
            let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
            !compact.contains("\"formatter\":{\"enabled\":false")
        })
        .unwrap_or(true)
}

// ---------------------------------------------------------------------------
// Servers
// ---------------------------------------------------------------------------

/// Settings every frontend server receives (`workspace/configuration`).
pub fn server_settings(kind: FeKind, root: &Path, tab_size: usize, spaces: bool) -> Value {
    match kind {
        FeKind::TypeScript => {
            // TypeScript 7 reads the VS Code names (`js/ts`, `typescript`,
            // `javascript`); typescript-language-server its own
            // (`include…Hints`) and `formattingOptions`.
            let language = json!({
                "inlayHints": {
                    "parameterNames": { "enabled": "literals", "suppressWhenArgumentMatchesName": true },
                    "parameterTypes": { "enabled": false },
                    "variableTypes": { "enabled": false },
                    "propertyDeclarationTypes": { "enabled": false },
                    "functionLikeReturnTypes": { "enabled": false },
                    "enumMemberValues": { "enabled": true },
                    "includeInlayParameterNameHints": "literals",
                    "includeInlayParameterNameHintsWhenArgumentMatchesName": false,
                    "includeInlayEnumMemberValueHints": true
                },
                "referencesCodeLens": { "enabled": true, "showOnAllFunctions": false },
                "implementationsCodeLens": { "enabled": true },
                "suggest": { "autoImports": true, "completeFunctionCalls": false },
                "format": { "enable": true }
            });
            json!({
                "js/ts": language,
                "typescript": language,
                "javascript": language,
                "editor": { "tabSize": tab_size, "insertSpaces": spaces },
                "formattingOptions": { "tabSize": tab_size, "insertSpaces": spaces }
            })
        }
        FeKind::Eslint => {
            let folder = phpide_lsp::workspace_folder(root);
            json!({
                "validate": "on",
                "packageManager": "npm",
                "useESLintClass": false,
                "experimental": {},
                "codeActionOnSave": { "enable": false, "mode": "all" },
                "format": false,
                "quiet": false,
                "onIgnoredFiles": "off",
                "rulesCustomizations": [],
                "run": "onType",
                "problems": { "shortenToSingleLine": false },
                "nodePath": "",
                "workingDirectory": { "mode": "auto" },
                "workspaceFolder": folder,
                "codeAction": {
                    "disableRuleComment": { "enable": true, "location": "separateLine" },
                    "showDocumentation": { "enable": true }
                }
            })
        }
        _ => Value::Null,
    }
}

/// `initializationOptions` of a server.
fn init_options(kind: FeKind) -> Value {
    match kind {
        // The vscode servers format only when asked to.
        FeKind::Html => json!({
            "provideFormatter": true,
            "embeddedLanguages": { "css": true, "javascript": true }
        }),
        FeKind::Css => json!({ "provideFormatter": true }),
        _ => Value::Null,
    }
}

/// One running frontend server.
pub struct FeServer {
    pub kind: FeKind,
    pub client: LspClient,
    pub launch: Launch,
    pub init_rx: Option<mpsc::Receiver<Value>>,
    /// Documents the server has, at the revision it has them.
    pub opened: HashMap<PathBuf, u64>,
    pub initialized: bool,
    settings: Value,
    /// Documents whose diagnostics are to be pulled, and since when.
    pull_due: HashMap<PathBuf, Instant>,
}

impl FeServer {
    pub fn name(&self) -> &'static str {
        self.kind.name()
    }

    pub fn running(&self) -> bool {
        self.initialized && matches!(self.client.status(), LspStatus::Running(_))
    }

    fn pulls(&self) -> bool {
        self.client.capabilities().diagnostic_provider
    }

    /// didOpen / didChange for the open buffers it handles, didClose for
    /// the ones closed since.
    fn sync(&mut self, buffers: &[(PathBuf, u64, &str)], now: Instant) {
        if !self.initialized {
            return;
        }
        let mut changed = false;
        for (path, revision, text) in buffers {
            if !self.kind.accepts(path) {
                continue;
            }
            match self.opened.get(path) {
                None => {
                    self.client.did_open(path, text, *revision);
                    // A file just opened is pulled at once.
                    self.pull_due.insert(path.clone(), now - PULL_DELAY);
                }
                Some(r) if r != revision => {
                    self.client.did_change(path, text, *revision);
                    self.pull_due.insert(path.clone(), now);
                    changed = true;
                }
                _ => continue,
            }
            self.opened.insert(path.clone(), *revision);
        }
        let open: HashSet<&PathBuf> = buffers.iter().map(|(p, _, _)| p).collect();
        let closed: Vec<PathBuf> = self
            .opened
            .keys()
            .filter(|p| !open.contains(p))
            .cloned()
            .collect();
        for path in closed {
            self.client.did_close(&path);
            self.opened.remove(&path);
            self.pull_due.remove(&path);
        }
        // One file's change can change the others' errors (TypeScript).
        if changed && self.client.capabilities().diagnostic_inter_file {
            let paths: Vec<PathBuf> = self.opened.keys().cloned().collect();
            for path in paths {
                self.pull_due.entry(path).or_insert(now);
            }
        }
    }

    /// Pulls the diagnostics that are due.
    fn pull(&mut self, now: Instant) {
        if !self.pulls() {
            self.pull_due.clear();
            return;
        }
        let due: Vec<PathBuf> = self
            .pull_due
            .iter()
            .filter(|(_, since)| now.duration_since(**since) >= PULL_DELAY)
            .map(|(p, _)| p.clone())
            .collect();
        for path in due {
            self.pull_due.remove(&path);
            self.client.pull_diagnostics(&path);
        }
    }

    fn pull_all(&mut self, now: Instant) {
        let paths: Vec<PathBuf> = self.opened.keys().cloned().collect();
        for path in paths {
            self.pull_due.insert(path, now - PULL_DELAY);
        }
    }
}

/// Who formats a file.
pub enum FormatWith<'a> {
    Server(&'a FeServer),
    Prettier(&'a PrettierHelper),
}

/// The frontend servers of the project.
pub struct FeServers {
    pub servers: Vec<FeServer>,
    /// Prettier's helper, when Prettier formats the project.
    pub prettier: Option<PrettierHelper>,
    pub plan: FePlan,
    /// Last diagnostics of each server, by file.
    diagnostics: HashMap<PathBuf, HashMap<FeKind, Vec<LspDiagnostic>>>,
    /// Why a server could not start.
    pub failed: Vec<String>,
    /// `workspace/*/refresh` requests other than diagnostics, for the UI.
    refreshes: Vec<String>,
}

/// A merged diagnostic and the server it came from.
pub struct FeDiagnostic {
    pub kind: FeKind,
    pub diagnostic: LspDiagnostic,
}

impl FeServers {
    pub fn empty() -> Self {
        FeServers {
            servers: Vec::new(),
            prettier: None,
            plan: FePlan {
                launches: Vec::new(),
                formatter: Formatter::Language,
                missing: Vec::new(),
                prettier: None,
            },
            diagnostics: HashMap::new(),
            failed: Vec::new(),
            refreshes: Vec::new(),
        }
    }

    /// Detects the project's tools and starts them.
    pub fn start(root: &Path, tab_size: usize, spaces: bool, env: &FeEnv) -> Self {
        let plan = detect_with(root, env);
        let mut out = FeServers::empty();
        if plan.prettier.is_some() {
            let started = env
                .node()
                .ok_or_else(|| "Node.js was not found".to_string())
                .and_then(|node| {
                    let script = crate::prettier::helper_script(env)?;
                    PrettierHelper::spawn(&node, &script, root, env.tool_env())
                });
            match started {
                Ok(helper) => out.prettier = Some(helper),
                Err(error) => out.failed.push(format!("Prettier: {error}")),
            }
        }
        for launch in &plan.launches {
            let args: Vec<&str> = launch.args.iter().map(String::as_str).collect();
            let options = InitOptions {
                initialization_options: launch.init.clone(),
                frontend: true,
                env: launch.env.clone(),
                ..Default::default()
            };
            match LspClient::spawn_with(&launch.command, &args, root, &options) {
                Ok((client, init_rx)) => out.servers.push(FeServer {
                    kind: launch.kind,
                    client,
                    launch: launch.clone(),
                    init_rx: Some(init_rx),
                    opened: HashMap::new(),
                    initialized: false,
                    settings: server_settings(launch.kind, root, tab_size, spaces),
                    pull_due: HashMap::new(),
                }),
                Err(error) => out.failed.push(format!("{}: {error}", launch.kind.name())),
            }
        }
        out.plan = plan;
        out
    }

    /// Stops every server.
    pub fn stop_all(&mut self) {
        for server in self.servers.drain(..) {
            server.client.stop();
        }
        if let Some(helper) = self.prettier.take() {
            helper.stop();
        }
        self.diagnostics.clear();
    }

    /// True when no server runs (NFR-003 skip).
    pub fn is_empty(&self) -> bool {
        self.servers.is_empty() && self.prettier.is_none()
    }

    fn of_kind(&self, kind: FeKind) -> Option<&FeServer> {
        self.servers.iter().find(|s| s.kind == kind)
    }

    /// The language server of the file (TypeScript, HTML or CSS).
    pub fn for_path(&self, path: &Path) -> Option<&FeServer> {
        self.servers
            .iter()
            .find(|s| s.kind.is_language() && s.kind.accepts(path))
    }

    pub fn for_origin(&self, origin: crate::routing::LspOrigin) -> Option<&FeServer> {
        self.servers
            .iter()
            .find(|s| s.kind.origin() == Some(origin))
    }

    /// The servers that take part in a file: its language server and its
    /// linters, running.
    pub fn servers_for(&self, path: &Path) -> Vec<&FeServer> {
        self.servers
            .iter()
            .filter(|s| (s.kind.is_language() || s.kind.is_linter()) && s.kind.accepts(path))
            .filter(|s| s.running())
            .collect()
    }

    /// Who formats the file: a server, Prettier, or the reason nobody does.
    pub fn formatter_for(&self, path: &Path) -> Result<FormatWith<'_>, String> {
        let language = || {
            self.for_path(path)
                .filter(|s| s.running())
                .map(FormatWith::Server)
                .ok_or_else(|| "no running language server formats this file".to_string())
        };
        match self.plan.formatter {
            Formatter::Tool(kind) if kind.accepts(path) => self
                .of_kind(kind)
                .filter(|s| s.running())
                .map(FormatWith::Server)
                .ok_or_else(|| format!("{} is not running", kind.name())),
            Formatter::Prettier if crate::prettier::accepts(path) => match &self.prettier {
                Some(helper) => match helper.state() {
                    HelperState::Ready(_) => Ok(FormatWith::Prettier(helper)),
                    HelperState::Starting => Err("Prettier is starting; try again".into()),
                    HelperState::Failed(reason) => Err(format!("Prettier: {reason}")),
                },
                None => Err(self
                    .plan
                    .missing
                    .iter()
                    .find(|m| m.reason.contains("Prettier"))
                    .map(|m| m.reason.clone())
                    .or_else(|| self.failed.iter().find(|f| f.contains("Prettier")).cloned())
                    .unwrap_or_else(|| "Prettier is not running".into())),
            },
            _ => language(),
        }
    }

    /// Asks the file's formatter for the edits that format `text` (the
    /// buffer of `path`), or only the chars `range` of it; LSP text edits
    /// (or `{"formatMessage"}` / `{"formatError"}` from Prettier).
    pub fn format_request(
        &self,
        path: &Path,
        text: &str,
        range: Option<(usize, usize)>,
        tab_size: usize,
        spaces: bool,
    ) -> Result<mpsc::Receiver<Value>, String> {
        match self.formatter_for(path)? {
            FormatWith::Prettier(helper) => {
                let range = range.map(|(start, end)| {
                    (
                        crate::fe_format::utf16_offset(text, start),
                        crate::fe_format::utf16_offset(text, end),
                    )
                });
                Ok(helper.format_edits(path, text, range))
            }
            FormatWith::Server(server) => {
                let caps = server.client.capabilities();
                Ok(match range {
                    Some((start, end)) if caps.range_formatting_provider => {
                        let range = crate::fe_format::lsp_range_of(text, start, end);
                        server
                            .client
                            .range_formatting(path, range, tab_size, spaces)
                    }
                    _ if caps.formatting_provider || range.is_none() => {
                        server.client.formatting(path, tab_size, spaces)
                    }
                    _ => return Err(format!("{} cannot format a range", server.name())),
                })
            }
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = &FeServer> {
        self.servers.iter()
    }

    /// A server already connected (tests: a fake one in this process).
    #[cfg(test)]
    pub fn add_client(&mut self, kind: FeKind, client: LspClient, init_rx: mpsc::Receiver<Value>) {
        self.servers.push(FeServer {
            kind,
            client,
            launch: Launch {
                kind,
                command: "fake".into(),
                args: Vec::new(),
                label: format!("{} (fake)", kind.name()),
                init: Value::Null,
                env: Vec::new(),
            },
            init_rx: Some(init_rx),
            opened: HashMap::new(),
            initialized: false,
            settings: Value::Null,
            pull_due: HashMap::new(),
        });
    }

    /// Finishes the handshakes, syncs the documents and pulls the
    /// diagnostics that are due.
    pub fn poll(&mut self, buffers: &[(PathBuf, u64, &str)]) {
        let now = Instant::now();
        for server in &mut self.servers {
            poll_init(server);
            server.sync(buffers, now);
            for method in server.client.take_refreshes() {
                if method == "workspace/diagnostic/refresh" {
                    server.pull_all(now);
                } else if !self.refreshes.contains(&method) {
                    self.refreshes.push(method);
                }
            }
            server.pull(now);
        }
    }

    /// Files whose diagnostics changed since the last call, with every
    /// server's diagnostics for each, merged.
    pub fn drain_diagnostics(&mut self) -> Vec<(PathBuf, Vec<FeDiagnostic>)> {
        let mut changed = Vec::new();
        for server in &self.servers {
            let published: Vec<(PathBuf, Vec<LspDiagnostic>)> = server
                .client
                .shared
                .diagnostics
                .lock()
                .unwrap()
                .drain()
                .collect();
            for (path, items) in published {
                self.diagnostics
                    .entry(path.clone())
                    .or_default()
                    .insert(server.kind, items);
                if !changed.contains(&path) {
                    changed.push(path);
                }
            }
        }
        changed
            .into_iter()
            .map(|path| {
                let merged = self.merged(&path);
                (path, merged)
            })
            .collect()
    }

    fn merged(&self, path: &Path) -> Vec<FeDiagnostic> {
        let mut out = Vec::new();
        if let Some(by_server) = self.diagnostics.get(path) {
            for kind in FeKind::ALL {
                for diagnostic in by_server.get(&kind).into_iter().flatten() {
                    out.push(FeDiagnostic {
                        kind,
                        diagnostic: diagnostic.clone(),
                    });
                }
            }
        }
        out
    }

    /// The raw diagnostics of one server on line `line` of `path`, for the
    /// context of its code actions.
    pub fn raw_diagnostics(&self, kind: FeKind, path: &Path, line: usize) -> Vec<Value> {
        self.diagnostics
            .get(path)
            .and_then(|by_server| by_server.get(&kind))
            .map(|items| {
                items
                    .iter()
                    .filter(|d| d.line0 <= line && line <= d.end_line0)
                    .map(|d| d.raw.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Reports changes on disk to the servers that watch those files.
    pub fn files_changed(&self, changes: &[(PathBuf, FileChange)]) {
        for server in self.servers.iter().filter(|s| s.running()) {
            server.client.did_change_watched_files(changes);
        }
    }

    /// Server edits (`workspace/applyEdit`), messages and pages to open.
    pub fn take_server_output(&self) -> (Vec<Value>, Vec<String>, Vec<String>) {
        let mut edits = Vec::new();
        let mut messages = Vec::new();
        let mut urls = Vec::new();
        for server in &self.servers {
            edits.extend(server.client.take_apply_edits());
            for (_, text) in server.client.take_messages() {
                messages.push(format!("{}: {text}", server.name()));
            }
            urls.extend(server.client.take_open_urls());
        }
        (edits, messages, urls)
    }

    /// Takes the refresh requests (code lenses, semantic tokens, hints).
    pub fn take_refreshes(&mut self) -> Vec<String> {
        std::mem::take(&mut self.refreshes)
    }

    /// Short state for the status bar: "TypeScript 7.0.2 · ESLint".
    pub fn summary(&self) -> String {
        self.servers
            .iter()
            .map(|s| s.launch.label.clone())
            .chain(self.prettier.as_ref().map(PrettierHelper::label))
            .collect::<Vec<_>>()
            .join(" · ")
    }
}

/// Finishes `initialize`: capabilities, settings, then `initialized`.
pub fn poll_init(srv: &mut FeServer) {
    if srv.initialized {
        return;
    }
    let Some(rx) = &srv.init_rx else { return };
    match rx.try_recv() {
        Ok(init) if init.get("capabilities").is_some() => {
            srv.client.register_capabilities(&init);
            // The settings are there before the server asks for them
            // (`workspace/configuration` right after `initialized`).
            *srv.client.shared.settings.lock().unwrap() = srv.settings.clone();
            srv.client.initialized();
            if !srv.settings.is_null() {
                srv.client.did_change_configuration(srv.settings.clone());
            }
            *srv.client.shared.status.lock().unwrap() =
                LspStatus::Running(srv.launch.label.clone());
            srv.initialized = true;
            srv.init_rx = None;
        }
        Ok(other) => {
            *srv.client.shared.status.lock().unwrap() =
                LspStatus::Failed(format!("initialize rejected: {other}"));
            srv.init_rx = None;
        }
        Err(mpsc::TryRecvError::Disconnected) => {
            *srv.client.shared.status.lock().unwrap() =
                LspStatus::Failed("no response to initialize".into());
            srv.init_rx = None;
        }
        Err(mpsc::TryRecvError::Empty) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in files {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        dir
    }

    fn kinds(plan: &FePlan) -> Vec<FeKind> {
        plan.launches.iter().map(|l| l.kind).collect()
    }

    #[test]
    fn roles_by_extension() {
        assert!(FeKind::TypeScript.accepts(Path::new("a.tsx")));
        assert!(FeKind::Eslint.accepts(Path::new("a.mjs")));
        assert!(!FeKind::Eslint.accepts(Path::new("a.css")));
        assert!(FeKind::Biome.accepts(Path::new("a.json")));
        assert!(FeKind::Css.accepts(Path::new("a.SCSS")));
        assert!(!FeKind::TypeScript.accepts(Path::new("a.php")));
        assert!(is_frontend_file(Path::new("index.html")));
        assert!(!is_frontend_file(Path::new("index.php")));
        let empty = FeServers::empty();
        assert!(empty.is_empty());
        assert!(empty.for_path(Path::new("a.ts")).is_none());
    }

    #[test]
    fn typescript_7_runs_its_own_server() {
        let os = match std::env::consts::OS {
            "macos" => "darwin",
            "windows" => "win32",
            other => other,
        };
        let arch = match std::env::consts::ARCH {
            "x86_64" => "x64",
            "aarch64" => "arm64",
            other => other,
        };
        let native = format!("node_modules/@typescript/typescript-{os}-{arch}/lib/tsc");
        let dir = project(&[
            (
                "node_modules/typescript/package.json",
                r#"{"version":"7.0.2"}"#,
            ),
            (&native, ""),
        ]);
        let plan = detect(dir.path());
        let ts = &plan.launches[0];
        assert_eq!(ts.kind, FeKind::TypeScript);
        assert!(ts.command.ends_with("lib/tsc"), "{}", ts.command);
        assert_eq!(ts.args, ["--lsp", "--stdio"]);
        assert_eq!(ts.label, "TypeScript 7.0.2");
        assert_eq!(typescript_version(dir.path()).unwrap().0, 7);
    }

    #[test]
    fn linters_and_the_formatter_come_from_the_project() {
        // ESLint configured but not installed: reported, not started.
        let dir = project(&[("eslint.config.mjs", "export default [];")]);
        let plan = detect(dir.path());
        assert!(!kinds(&plan).contains(&FeKind::Eslint));
        let eslint = plan
            .missing
            .iter()
            .find(|m| m.reason.starts_with("ESLint is configured"))
            .unwrap();
        assert_eq!(eslint.install, Some(Install::Project("eslint")));
        assert_eq!(plan.formatter, Formatter::Language);

        // Prettier configured: it formats, once installed.
        let dir = project(&[(".prettierrc", "{}")]);
        let plan = detect(dir.path());
        assert_eq!(plan.formatter, Formatter::Prettier);
        assert!(plan.prettier.is_none());
        assert!(plan.installs().contains(&Install::Project("prettier")));
        let dir = project(&[("package.json", r#"{"prettier":{"semi":false}}"#)]);
        assert_eq!(detect(dir.path()).formatter, Formatter::Prettier);

        // Biome installed in the project: lints and formats (even with a
        // Prettier configuration left over).
        let dir = project(&[
            ("biome.json", "{}"),
            (".prettierrc", "{}"),
            ("node_modules/.bin/biome", ""),
        ]);
        let plan = detect(dir.path());
        assert!(kinds(&plan).contains(&FeKind::Biome));
        assert_eq!(plan.formatter, Formatter::Tool(FeKind::Biome));
        // …unless its formatter is off.
        let dir = project(&[
            ("biome.json", r#"{ "formatter": { "enabled": false } }"#),
            ("node_modules/.bin/biome", ""),
        ]);
        assert_eq!(detect(dir.path()).formatter, Formatter::Language);

        assert!(is_plan_file(Path::new("/p/eslint.config.mjs")));
        assert!(is_plan_file(Path::new("/p/package.json")));
        assert!(!is_plan_file(Path::new("/p/src/a.ts")));
    }

    /// An environment with nothing but what the test puts in it.
    fn bare_env(dir: &Path) -> FeEnv {
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        FeEnv {
            data: Some(dir.join("data")),
            path: Some(bin.into_os_string()),
            dev_servers: false,
            node_dist: String::new(),
        }
    }

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn missing_tools_say_what_installs_them() {
        let tools = tempfile::tempdir().unwrap();
        let env = bare_env(tools.path());
        let dir = project(&[
            ("package.json", "{}"),
            ("biome.json", "{}"),
            ("dprint.json", "{}"),
        ]);
        let plan = detect_with(dir.path(), &env);
        assert!(plan.launches.is_empty());
        let installs = plan.installs();
        assert!(installs.contains(&Install::Ide {
            set: IdeSet::TypeScript,
            latest: false
        }));
        assert!(installs.contains(&Install::Ide {
            set: IdeSet::Vscode,
            latest: false
        }));
        assert!(installs.contains(&Install::Project("@biomejs/biome")));
        assert!(installs.contains(&Install::Project("dprint")));

        // The IDE's own servers, once installed, are used.
        let modules = env.ide_modules().unwrap();
        let node_script = "#!/usr/bin/env node\nconsole.log(1)\n";
        for bin in [
            "typescript-language-server",
            "vscode-html-language-server",
            "vscode-css-language-server",
        ] {
            write(&modules.join(".bin").join(bin), node_script);
        }
        // …but they need Node: there is none.
        let plan = detect_with(dir.path(), &env);
        assert!(plan.launches.is_empty());
        assert_eq!(
            plan.installs()
                .iter()
                .filter(|i| **i == Install::Node)
                .count(),
            1
        );
        // With the IDE's Node they start, with it in their PATH.
        let node = if cfg!(windows) {
            env.ide_node_dir().unwrap().join("node.exe")
        } else {
            env.ide_node_dir().unwrap().join("bin/node")
        };
        write(&node, "");
        let plan = detect_with(dir.path(), &env);
        let kinds = kinds(&plan);
        assert!(
            kinds.contains(&FeKind::TypeScript) && kinds.contains(&FeKind::Html),
            "{kinds:?}"
        );
        let ts = &plan.launches[0];
        assert!(
            ts.command.starts_with(&*modules.to_string_lossy()),
            "{ts:?}"
        );
        assert_eq!(ts.env[0].0, "PATH");
        assert!(!plan.installs().contains(&Install::Node));
    }

    #[test]
    fn prettier_runs_from_the_project() {
        let tools = tempfile::tempdir().unwrap();
        let env = bare_env(tools.path());
        let dir = project(&[
            ("package.json", r#"{"prettier":{}}"#),
            (
                "node_modules/prettier/package.json",
                r#"{"version":"3.3.3"}"#,
            ),
        ]);
        // Installed, but no Node.
        let plan = detect_with(dir.path(), &env);
        assert_eq!(plan.formatter, Formatter::Prettier);
        assert!(plan.prettier.is_none());
        assert!(plan.installs().contains(&Install::Node));
        // With Node: Prettier 3.3.3 formats.
        let node = tools
            .path()
            .join("bin")
            .join(if cfg!(windows) { "node.exe" } else { "node" });
        write(&node, "");
        let plan = detect_with(dir.path(), &env);
        assert_eq!(plan.prettier.as_deref(), Some("3.3.3"));
        assert_eq!(plan.formatter_name(), "Prettier 3.3.3");
        assert!(
            plan.missing.is_empty() || !plan.missing.iter().any(|m| m.reason.contains("Prettier"))
        );

        // Formatting goes to the helper; a file it does not format does not.
        let mut servers = FeServers::empty();
        servers.plan = plan;
        servers.prettier = Some(crate::prettier::fake("3.3.3", Duration::ZERO));
        let started = Instant::now();
        while !servers.prettier.as_ref().unwrap().running() {
            assert!(started.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(matches!(
            servers.formatter_for(Path::new("/p/a.md")),
            Ok(FormatWith::Prettier(_))
        ));
        assert!(servers.formatter_for(Path::new("/p/a.php")).is_err());
        let edits = servers
            .format_request(Path::new("/p/a.ts"), "let  a", None, 2, true)
            .unwrap()
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        assert_eq!(
            crate::fe_format::apply_text_edits("let  a", edits.as_array().unwrap()).unwrap(),
            "let a"
        );
        assert!(servers.summary().contains("Prettier 3.3.3"));
    }

    #[test]
    fn eslint_gets_its_settings_and_typescript_the_vs_code_names() {
        let root = Path::new("/work/app");
        let eslint = server_settings(FeKind::Eslint, root, 2, true);
        assert_eq!(eslint["validate"], "on");
        assert_eq!(eslint["workspaceFolder"]["name"], "app");
        let ts = server_settings(FeKind::TypeScript, root, 2, true);
        assert_eq!(ts["js/ts"]["referencesCodeLens"]["enabled"], true);
        assert_eq!(ts["formattingOptions"]["tabSize"], 2);
        assert!(server_settings(FeKind::Biome, root, 2, true).is_null());
    }
}
