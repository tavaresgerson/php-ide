//! Where the frontend tools come from, and installing the ones missing.
//!
//! A tool runs from the project when the project has it (`node_modules`).
//! The language servers a project does not list (typescript-language-server
//! for TypeScript 6 and older, and the HTML, CSS and ESLint servers of
//! vscode-langservers-extracted) can also come from the IDE's own folder
//! (`~/.local/share/phpide/frontend`, `%LOCALAPPDATA%\phpide\frontend`),
//! where the IDE installs them with npm, at versions it pins (and updates
//! when asked). The project's own tools (ESLint, Biome, Oxlint, Oxfmt,
//! dprint, Prettier, TypeScript) are added to its `devDependencies` with the
//! package manager its lockfile names, after the user confirms.
//!
//! Node.js comes from the `PATH`; without one, the IDE downloads the
//! official LTS build for the system from nodejs.org into the same folder,
//! checks it against the release's `SHASUMS256.txt`, and runs the servers
//! that need Node (and npm) with it.
//!
//! An install runs on a thread: its output comes line by line, it can be
//! cancelled, and the frontend servers restart when it ends.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use serde_json::Value;
use sha2::{Digest, Sha256};

/// The language servers the IDE installs in its own folder, at these
/// versions ("Update" installs the newest instead).
pub const TYPESCRIPT_SERVER: &[(&str, &str)] = &[
    ("typescript-language-server", "6.1.0"),
    ("typescript", "6.0.3"),
];
pub const VSCODE_SERVERS: &[(&str, &str)] = &[("vscode-langservers-extracted", "4.10.0")];

/// Where Node.js builds come from.
pub const NODE_DIST: &str = "https://nodejs.org/dist";

/// A set of servers the IDE keeps in its folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IdeSet {
    /// typescript-language-server, with a TypeScript for projects that have
    /// none.
    TypeScript,
    /// The HTML, CSS and ESLint servers.
    Vscode,
}

impl IdeSet {
    pub fn packages(self) -> &'static [(&'static str, &'static str)] {
        match self {
            IdeSet::TypeScript => TYPESCRIPT_SERVER,
            IdeSet::Vscode => VSCODE_SERVERS,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            IdeSet::TypeScript => "typescript-language-server",
            IdeSet::Vscode => "the HTML, CSS and ESLint servers (vscode-langservers-extracted)",
        }
    }
}

/// What can be installed to fill a gap.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Install {
    /// Servers in the IDE's folder; `latest` updates them past the pins.
    Ide { set: IdeSet, latest: bool },
    /// A tool added to the project's `devDependencies` (its npm name).
    Project(&'static str),
    /// Node.js, an official LTS build, in the IDE's folder.
    Node,
}

impl Install {
    /// The button: "Install", "Add to project", "Download Node.js".
    pub fn button(&self) -> &'static str {
        match self {
            Install::Ide { latest: true, .. } => "Update",
            Install::Ide { .. } => "Install",
            Install::Project(_) => "Add to Project",
            Install::Node => "Download Node.js",
        }
    }

    /// What it does, in a sentence, for the confirmation and the progress.
    pub fn describe(&self, root: &Path, env: &FeEnv) -> String {
        match self {
            Install::Ide { set, latest } => format!(
                "{} {} into the IDE's folder ({}), with npm",
                if *latest { "Update" } else { "Install" },
                set.label(),
                env.data
                    .as_deref()
                    .map(|d| d.display().to_string())
                    .unwrap_or_default()
            ),
            Install::Project(package) => {
                let manager = PackageManager::of(root);
                format!(
                    "Add {package} to the devDependencies of the project: {} (in {})",
                    manager.add_dev(package).join(" "),
                    root.display()
                )
            }
            Install::Node => format!(
                "Download the Node.js LTS build for this system from nodejs.org into {}",
                env.data
                    .as_deref()
                    .map(|d| d.join("node").display().to_string())
                    .unwrap_or_default()
            ),
        }
    }
}

/// Where the frontend tools are looked for.
#[derive(Debug, Clone, PartialEq)]
pub struct FeEnv {
    /// The IDE's folder for frontend tools (`None`: no home folder).
    pub data: Option<PathBuf>,
    /// The `PATH` searched for programs.
    pub path: Option<OsString>,
    /// The development copy of the servers (`third_party`, `npm ci`), for
    /// the gates of the real servers.
    pub dev_servers: bool,
    /// Where Node.js builds are downloaded from.
    pub node_dist: String,
}

impl Default for FeEnv {
    fn default() -> Self {
        FeEnv::system()
    }
}

/// `~/.local/share/phpide/frontend` (`$XDG_DATA_HOME`), or
/// `%LOCALAPPDATA%\phpide\frontend`.
pub fn data_dir() -> Option<PathBuf> {
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share"))
            })
    };
    base.map(|base| base.join("phpide").join("frontend"))
}

impl FeEnv {
    pub fn system() -> Self {
        FeEnv {
            data: data_dir(),
            path: std::env::var_os("PATH"),
            dev_servers: true,
            node_dist: NODE_DIST.to_string(),
        }
    }

    /// A program of the `PATH` (`.exe`/`.cmd` on Windows).
    pub fn which(&self, name: &str) -> Option<PathBuf> {
        let path = self.path.as_ref()?;
        let names: Vec<String> = if cfg!(windows) {
            vec![
                format!("{name}.exe"),
                format!("{name}.cmd"),
                name.to_string(),
            ]
        } else {
            vec![name.to_string()]
        };
        std::env::split_paths(path)
            .flat_map(|dir| names.iter().map(move |n| dir.join(n)))
            .find(|candidate| candidate.is_file())
    }

    /// The IDE's `node_modules` (npm `--prefix` is the data folder).
    pub fn ide_modules(&self) -> Option<PathBuf> {
        Some(self.data.as_ref()?.join("node_modules"))
    }

    /// A program the IDE installed (`node_modules/.bin`).
    pub fn ide_bin(&self, name: &str) -> Option<PathBuf> {
        bin_in(&self.ide_modules()?, name)
    }

    /// The version of a package in the IDE's folder.
    pub fn ide_version(&self, package: &str) -> Option<String> {
        package_version(&self.ide_modules()?.join(package))
    }

    /// The folder of the Node.js the IDE downloaded.
    pub fn ide_node_dir(&self) -> Option<PathBuf> {
        Some(self.data.as_ref()?.join("node"))
    }

    /// The `node` the IDE downloaded, when it did.
    pub fn ide_node(&self) -> Option<PathBuf> {
        let dir = self.ide_node_dir()?;
        let exe = if cfg!(windows) {
            dir.join("node.exe")
        } else {
            dir.join("bin").join("node")
        };
        exe.is_file().then_some(exe)
    }

    /// The Node.js that runs the tools: the `PATH`'s, else the IDE's.
    pub fn node(&self) -> Option<PathBuf> {
        self.which("node").or_else(|| self.ide_node())
    }

    /// The environment of a Node program: the IDE's Node first in its
    /// `PATH` when the system has none (scripts start with
    /// `#!/usr/bin/env node`; npm's install scripts call `node`).
    pub fn tool_env(&self) -> Vec<(OsString, OsString)> {
        if self.which("node").is_some() {
            return Vec::new();
        }
        let Some(node) = self.ide_node() else {
            return Vec::new();
        };
        let dir = node.parent().map(Path::to_path_buf).unwrap_or_default();
        let mut dirs = vec![dir];
        if let Some(path) = &self.path {
            dirs.extend(std::env::split_paths(path));
        }
        match std::env::join_paths(dirs) {
            Ok(joined) => vec![(OsString::from("PATH"), joined)],
            Err(_) => Vec::new(),
        }
    }
}

/// A program of a `node_modules` (`.bin`, `.cmd` on Windows).
pub fn bin_in(modules: &Path, name: &str) -> Option<PathBuf> {
    let bin = modules.join(".bin");
    let candidates = if cfg!(windows) {
        vec![
            bin.join(format!("{name}.cmd")),
            bin.join(format!("{name}.exe")),
        ]
    } else {
        vec![bin.join(name)]
    };
    candidates.into_iter().find(|c| c.is_file())
}

/// The `version` of the package in `dir`.
pub fn package_version(dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(dir.join("package.json")).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    value["version"].as_str().map(str::to_string)
}

// ---------------------------------------------------------------------------
// Package managers
// ---------------------------------------------------------------------------

/// The package manager of a project, from its lockfile (or the
/// `packageManager` of its `package.json`); npm when it has none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageManager {
    Npm,
    Pnpm,
    Yarn,
    Bun,
}

impl PackageManager {
    pub fn of(root: &Path) -> PackageManager {
        let has = |name: &str| root.join(name).is_file();
        if has("pnpm-lock.yaml") {
            return PackageManager::Pnpm;
        }
        if has("yarn.lock") {
            return PackageManager::Yarn;
        }
        if has("bun.lockb") || has("bun.lock") {
            return PackageManager::Bun;
        }
        if has("package-lock.json") || has("npm-shrinkwrap.json") {
            return PackageManager::Npm;
        }
        let declared = std::fs::read_to_string(root.join("package.json"))
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .and_then(|v| v["packageManager"].as_str().map(str::to_string))
            .unwrap_or_default();
        match declared.split('@').next().unwrap_or("") {
            "pnpm" => PackageManager::Pnpm,
            "yarn" => PackageManager::Yarn,
            "bun" => PackageManager::Bun,
            _ => PackageManager::Npm,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            PackageManager::Npm => "npm",
            PackageManager::Pnpm => "pnpm",
            PackageManager::Yarn => "yarn",
            PackageManager::Bun => "bun",
        }
    }

    /// The command line that adds a development dependency.
    pub fn add_dev(self, package: &str) -> Vec<String> {
        let args: &[&str] = match self {
            PackageManager::Npm => &["npm", "install", "--save-dev"],
            PackageManager::Pnpm => &["pnpm", "add", "--save-dev"],
            PackageManager::Yarn => &["yarn", "add", "--dev"],
            PackageManager::Bun => &["bun", "add", "--dev"],
        };
        args.iter()
            .map(|a| a.to_string())
            .chain(std::iter::once(package.to_string()))
            .collect()
    }

    /// Whether it runs on Node (bun does not).
    fn needs_node(self) -> bool {
        self != PackageManager::Bun
    }
}

/// A program to run, with the arguments that come before the caller's.
#[derive(Debug, Clone, PartialEq)]
pub struct Program {
    pub program: PathBuf,
    pub args: Vec<String>,
}

/// npm: the `PATH`'s, else the one inside the IDE's Node.
pub fn npm(env: &FeEnv) -> Option<Program> {
    if let Some(npm) = env.which("npm") {
        return Some(Program {
            program: npm,
            args: Vec::new(),
        });
    }
    let node = env.ide_node()?;
    let dir = env.ide_node_dir()?;
    let cli = if cfg!(windows) {
        dir.join("node_modules/npm/bin/npm-cli.js")
    } else {
        dir.join("lib/node_modules/npm/bin/npm-cli.js")
    };
    cli.is_file().then(|| Program {
        program: node,
        args: vec![cli.to_string_lossy().into_owned()],
    })
}

/// The project's package manager; pnpm, yarn and bun that are not
/// installed run through `npm exec` (npm fetches them).
pub fn package_manager_program(env: &FeEnv, manager: PackageManager) -> Option<Program> {
    if manager == PackageManager::Npm {
        return npm(env);
    }
    if let Some(program) = env.which(manager.name()) {
        return Some(Program {
            program,
            args: Vec::new(),
        });
    }
    let mut via = npm(env)?;
    via.args.extend([
        "exec".to_string(),
        "--yes".to_string(),
        format!("--package={}", manager.name()),
        "--".to_string(),
        manager.name().to_string(),
    ]);
    Some(via)
}

// ---------------------------------------------------------------------------
// Node.js downloads
// ---------------------------------------------------------------------------

/// The build of this system: its key in `index.json` and the end of the
/// archive's name.
pub fn node_platform() -> Option<(&'static str, &'static str)> {
    Some(match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => ("linux-x64", "linux-x64.tar.gz"),
        ("linux", "aarch64") => ("linux-arm64", "linux-arm64.tar.gz"),
        ("macos", "x86_64") => ("osx-x64-tar", "darwin-x64.tar.gz"),
        ("macos", "aarch64") => ("osx-arm64-tar", "darwin-arm64.tar.gz"),
        ("windows", "x86_64") => ("win-x64-zip", "win-x64.zip"),
        ("windows", "aarch64") => ("win-arm64-zip", "win-arm64.zip"),
        _ => return None,
    })
}

/// The newest LTS release that has a build for `files_key`.
pub fn newest_lts(index: &Value, files_key: &str) -> Option<String> {
    index.as_array()?.iter().find_map(|release| {
        let lts = !matches!(release["lts"], Value::Bool(false) | Value::Null);
        let has = release["files"]
            .as_array()
            .is_some_and(|files| files.iter().any(|f| f.as_str() == Some(files_key)));
        (lts && has)
            .then(|| release["version"].as_str().map(str::to_string))
            .flatten()
    })
}

/// The SHA-256 of `name` in a `SHASUMS256.txt`.
pub fn shasum_of<'a>(shasums: &'a str, name: &str) -> Option<&'a str> {
    shasums.lines().find_map(|line| {
        let mut parts = line.split_whitespace();
        let hash = parts.next()?;
        (parts.next()? == name).then_some(hash)
    })
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn get(url: &str, cancel: &phpide_http::client::CancelToken) -> Result<Vec<u8>, String> {
    let wire = phpide_http::client::WireRequest::new("GET", url);
    let options = phpide_http::client::Options {
        timeout: Some(Duration::from_secs(30 * 60)),
        user_agent: "phpide".into(),
        ..Default::default()
    };
    let response = phpide_http::client::send(&wire, &options, None, cancel).map_err(|e| {
        if cancel.is_cancelled() {
            "cancelled".to_string()
        } else {
            format!("{url}: {e}")
        }
    })?;
    if response.status != 200 {
        return Err(format!("{url} answered {}", response.status));
    }
    Ok(response.body)
}

/// Downloads the newest Node.js LTS for this system into the IDE's folder
/// (`<data>/node`), checked against the release's SHASUMS256; its `node`.
pub fn download_node(
    env: &FeEnv,
    cancel: &phpide_http::client::CancelToken,
    progress: &dyn Fn(String),
) -> Result<PathBuf, String> {
    let (key, suffix) = node_platform().ok_or_else(|| {
        format!(
            "nodejs.org has no Node.js build for {} {}; install Node.js and restart the IDE",
            std::env::consts::OS,
            std::env::consts::ARCH
        )
    })?;
    let data = env
        .data
        .clone()
        .ok_or("no folder for the IDE's data (set HOME)")?;
    let dist = env.node_dist.trim_end_matches('/');
    progress(format!(
        "Looking up the Node.js LTS release ({dist}/index.json)"
    ));
    let index: Value = serde_json::from_slice(&get(&format!("{dist}/index.json"), cancel)?)
        .map_err(|e| format!("index.json: {e}"))?;
    let version =
        newest_lts(&index, key).ok_or_else(|| format!("no LTS release has a {key} build"))?;
    let name = format!("node-{version}-{suffix}");
    let shasums =
        String::from_utf8_lossy(&get(&format!("{dist}/{version}/SHASUMS256.txt"), cancel)?)
            .into_owned();
    let expected = shasum_of(&shasums, &name)
        .ok_or_else(|| format!("{name} is not in SHASUMS256.txt"))?
        .to_ascii_lowercase();
    progress(format!("Downloading {name}"));
    let archive = get(&format!("{dist}/{version}/{name}"), cancel)?;
    let actual = sha256_hex(&archive);
    if actual != expected {
        return Err(format!(
            "{name} does not match its SHA-256 in SHASUMS256.txt (expected {expected}, got {actual}); nothing was installed"
        ));
    }
    progress(format!("Unpacking {name} (SHA-256 checked)"));
    std::fs::create_dir_all(&data).map_err(|e| format!("{}: {e}", data.display()))?;
    let staging = data.join(format!(".node-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(|e| e.to_string())?;
    let unpacked = if suffix.ends_with(".zip") {
        zip::ZipArchive::new(std::io::Cursor::new(&archive))
            .and_then(|mut zip| zip.extract(&staging))
            .map_err(|e| e.to_string())
    } else {
        let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(&archive[..]));
        tar.set_preserve_permissions(true);
        tar.unpack(&staging).map_err(|e| e.to_string())
    };
    if let Err(error) = unpacked {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(format!("{name} could not be unpacked: {error}"));
    }
    let top = staging.join(name.trim_end_matches(".tar.gz").trim_end_matches(".zip"));
    let target = data.join("node");
    let _ = std::fs::remove_dir_all(&target);
    let moved = std::fs::rename(&top, &target);
    let _ = std::fs::remove_dir_all(&staging);
    moved.map_err(|e| format!("{}: {e}", target.display()))?;
    env.ide_node()
        .ok_or_else(|| format!("{name} has no node executable"))
}

// ---------------------------------------------------------------------------
// Install jobs
// ---------------------------------------------------------------------------

enum Event {
    Line(String),
    Done(Result<String, String>),
}

/// An install in progress (or just ended).
pub struct InstallJob {
    pub title: String,
    rx: mpsc::Receiver<Event>,
    cancelled: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
    http: phpide_http::client::CancelToken,
    /// Its output, newest last (at most 200 lines).
    pub log: Vec<String>,
    /// How it ended; `None` while it runs.
    pub result: Option<Result<String, String>>,
}

impl InstallJob {
    /// Starts `install` for the project at `root`.
    pub fn start(install: Install, root: &Path, env: &FeEnv) -> InstallJob {
        let (tx, rx) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let child = Arc::new(Mutex::new(None));
        let http = phpide_http::client::CancelToken::new();
        let title = match &install {
            Install::Ide { set, latest: false } => format!("Installing {}", set.label()),
            Install::Ide { set, latest: true } => format!("Updating {}", set.label()),
            Install::Project(package) => format!("Adding {package} to the project"),
            Install::Node => "Downloading Node.js".to_string(),
        };
        let job = InstallJob {
            title,
            rx,
            cancelled: cancelled.clone(),
            child: child.clone(),
            http: http.clone(),
            log: Vec::new(),
            result: None,
        };
        let (root, env) = (root.to_path_buf(), env.clone());
        std::thread::Builder::new()
            .name("fe-install".into())
            .spawn(move || {
                let line = |text: String| {
                    let _ = tx.send(Event::Line(text));
                };
                let run = Runner {
                    env: &env,
                    cancelled: &cancelled,
                    child: &child,
                    http: &http,
                    line: &line,
                };
                let result = run.install(&install, &root);
                let _ = tx.send(Event::Done(result));
            })
            .expect("install thread");
        job
    }

    pub fn running(&self) -> bool {
        self.result.is_none()
    }

    /// The last line of output.
    pub fn status(&self) -> &str {
        self.log.last().map(String::as_str).unwrap_or("")
    }

    /// Reads the output; the result, once, when the install ends.
    pub fn poll(&mut self) -> Option<Result<String, String>> {
        if self.result.is_some() {
            return None;
        }
        loop {
            match self.rx.try_recv() {
                Ok(Event::Line(line)) => {
                    if self.log.len() >= 200 {
                        self.log.remove(0);
                    }
                    self.log.push(line);
                }
                Ok(Event::Done(result)) => {
                    self.result = Some(result.clone());
                    return Some(result);
                }
                Err(mpsc::TryRecvError::Empty) => return None,
                Err(mpsc::TryRecvError::Disconnected) => {
                    let result = Err("the install stopped".to_string());
                    self.result = Some(result.clone());
                    return Some(result);
                }
            }
        }
    }

    /// Stops the install (the process it runs, or the download).
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.http.cancel();
        if let Some(child) = self.child.lock().unwrap().as_mut() {
            kill_tree(child);
        }
    }

    /// Waits for the end (tests and the real-machine checks).
    #[cfg(test)]
    pub fn wait(&mut self, timeout: Duration) -> Option<Result<String, String>> {
        let started = std::time::Instant::now();
        while started.elapsed() < timeout {
            if let Some(result) = self.poll() {
                return Some(result);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        None
    }
}

/// Stops a process and the ones it started.
fn kill_tree(child: &mut Child) {
    #[cfg(unix)]
    {
        // SAFETY: a plain signal to the process group the child leads
        // (spawned with `process_group(0)`).
        unsafe {
            libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL);
        }
    }
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/PID", &child.id().to_string(), "/T", "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
}

struct Runner<'a> {
    env: &'a FeEnv,
    cancelled: &'a AtomicBool,
    child: &'a Mutex<Option<Child>>,
    http: &'a phpide_http::client::CancelToken,
    line: &'a dyn Fn(String),
}

impl Runner<'_> {
    fn install(&self, install: &Install, root: &Path) -> Result<String, String> {
        match install {
            Install::Node => {
                let node = download_node(self.env, self.http, self.line)?;
                Ok(format!("Node.js installed: {}", node.display()))
            }
            Install::Ide { set, latest } => {
                self.ensure_node()?;
                let data = self
                    .env
                    .data
                    .clone()
                    .ok_or("no folder for the IDE's data (set HOME)")?;
                std::fs::create_dir_all(&data).map_err(|e| format!("{}: {e}", data.display()))?;
                // Its own package.json: npm does not look above it.
                let manifest = data.join("package.json");
                if !manifest.is_file() {
                    std::fs::write(
                        &manifest,
                        "{\n  \"name\": \"phpide-frontend-tools\",\n  \"private\": true\n}\n",
                    )
                    .map_err(|e| format!("{}: {e}", manifest.display()))?;
                }
                let npm = npm(self.env).ok_or("npm was not found")?;
                let mut args: Vec<String> = vec![
                    "install".into(),
                    "--prefix".into(),
                    data.to_string_lossy().into_owned(),
                    "--no-audit".into(),
                    "--no-fund".into(),
                    "--save-exact".into(),
                ];
                for (package, version) in set.packages() {
                    let version = if *latest { "latest" } else { version };
                    args.push(format!("{package}@{version}"));
                }
                self.run(&npm, &args, &data)?;
                let versions: Vec<String> = set
                    .packages()
                    .iter()
                    .filter_map(|(p, _)| Some(format!("{p} {}", self.env.ide_version(p)?)))
                    .collect();
                Ok(format!("Installed {}", versions.join(", ")))
            }
            Install::Project(package) => {
                let manager = PackageManager::of(root);
                if manager.needs_node() {
                    self.ensure_node()?;
                }
                let program = package_manager_program(self.env, manager)
                    .ok_or_else(|| format!("{} was not found", manager.name()))?;
                let args: Vec<String> = manager.add_dev(package).into_iter().skip(1).collect();
                self.run(&program, &args, root)?;
                let version = package_version(&root.join("node_modules").join(package));
                Ok(match version {
                    Some(version) => format!("Added {package} {version} to the project"),
                    None => format!("Added {package} to the project"),
                })
            }
        }
    }

    /// Node.js from the `PATH`, else the IDE's, downloaded when missing.
    fn ensure_node(&self) -> Result<(), String> {
        if self.env.node().is_some() {
            return Ok(());
        }
        (self.line)("Node.js was not found: downloading it first".into());
        download_node(self.env, self.http, self.line).map(|_| ())
    }

    /// Runs a program, its output line by line; an error with its last
    /// lines when it fails.
    fn run(&self, program: &Program, args: &[String], cwd: &Path) -> Result<(), String> {
        if self.cancelled.load(Ordering::SeqCst) {
            return Err("cancelled".into());
        }
        let shown: Vec<String> = std::iter::once(program.program.display().to_string())
            .chain(program.args.iter().cloned())
            .chain(args.iter().cloned())
            .collect();
        (self.line)(format!("$ {}", shown.join(" ")));
        let mut command = Command::new(&program.program);
        command
            .args(&program.args)
            .args(args)
            .current_dir(cwd)
            .envs(self.env.tool_env())
            .env("npm_config_update_notifier", "false")
            .env("npm_config_fund", "false")
            .env("npm_config_audit", "false")
            .env("npm_config_yes", "true")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut command = phpide_core::host::on_host(command);
        // Its own process group: Cancel stops npm and what it started.
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let mut child = command
            .spawn()
            .map_err(|e| format!("could not start {}: {e}", program.program.display()))?;
        let (lines_tx, lines_rx) = mpsc::channel::<String>();
        let readers: Vec<_> = [
            child
                .stdout
                .take()
                .map(|s| Box::new(s) as Box<dyn Read + Send>),
            child
                .stderr
                .take()
                .map(|s| Box::new(s) as Box<dyn Read + Send>),
        ]
        .into_iter()
        .flatten()
        .map(|stream| {
            let tx = lines_tx.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(stream).lines().map_while(Result::ok) {
                    if !line.trim().is_empty() {
                        let _ = tx.send(line);
                    }
                }
            })
        })
        .collect();
        drop(lines_tx);
        *self.child.lock().unwrap() = Some(child);
        let mut tail: Vec<String> = Vec::new();
        for line in lines_rx {
            (self.line)(line.clone());
            tail.push(line);
            if tail.len() > 8 {
                tail.remove(0);
            }
        }
        for reader in readers {
            let _ = reader.join();
        }
        let status = self
            .child
            .lock()
            .unwrap()
            .take()
            .map(|mut child| child.wait());
        if self.cancelled.load(Ordering::SeqCst) {
            return Err("cancelled".into());
        }
        match status {
            Some(Ok(status)) if status.success() => Ok(()),
            Some(Ok(status)) => Err(format!(
                "{} failed ({status}): {}",
                shown.first().cloned().unwrap_or_default(),
                tail.join(" | ")
            )),
            Some(Err(e)) => Err(e.to_string()),
            None => Err("the install stopped".into()),
        }
    }
}

// ---------------------------------------------------------------------------
// In the IDE
// ---------------------------------------------------------------------------

impl crate::PhpIdeApp {
    /// An Install button: asks first (it changes the project, or downloads).
    pub(crate) fn request_fe_install(&mut self, install: Install) {
        if self.fe_install.as_ref().is_some_and(InstallJob::running) {
            self.ws.message = "An install is already running".to_string();
            return;
        }
        self.fe_install_confirm = Some(install);
    }

    /// Starts an install (confirmed).
    pub(crate) fn start_fe_install(&mut self, install: Install) {
        let job = InstallJob::start(install, &self.ws.root, &self.fe_env);
        self.ws.message = format!("{}…", job.title);
        self.fe_install = Some(job);
    }

    /// The install's progress; when it ends, a notification, and the
    /// servers restart with what it installed.
    pub(crate) fn poll_fe_install(&mut self) {
        let Some(job) = self.fe_install.as_mut() else {
            return;
        };
        let title = job.title.clone();
        match job.poll() {
            Some(Ok(done)) => {
                self.notify(&done);
                self.restart_frontend_servers();
                self.ws.message = done;
            }
            Some(Err(error)) => {
                let message = if error == "cancelled" {
                    format!("{title}: cancelled")
                } else {
                    format!("{title} failed: {error}")
                };
                self.notify(&message);
                self.ws.message = message;
            }
            None => {}
        }
    }

    pub(crate) fn cancel_fe_install(&mut self) {
        if let Some(job) = &self.fe_install {
            job.cancel();
        }
    }

    /// The confirmation of an install.
    pub(crate) fn fe_install_dialog(&mut self, ctx: &eframe::egui::Context) {
        let Some(install) = self.fe_install_confirm.clone() else {
            return;
        };
        use crate::design::components::{ButtonKind, Confirm, ConfirmKind};
        let title = match &install {
            Install::Ide { latest: true, .. } => "Update Frontend Servers",
            Install::Ide { .. } => "Install Frontend Servers",
            Install::Project(_) => "Add to Project",
            Install::Node => "Download Node.js",
        };
        let detail = match &install {
            Install::Project(_) => {
                "The project's package.json and lockfile change, as when you run the command."
            }
            Install::Ide { .. } => "Used by projects that do not have their own.",
            Install::Node => "Used only by the IDE, when the system has no Node.js.",
        };
        let shown = Confirm::new("fe-install", title)
            .kind(ConfirmKind::Question)
            .icon(phpide_icons::IconId::Info)
            .message(install.describe(&self.ws.root, &self.fe_env))
            .detail(detail)
            .button(install.button(), ButtonKind::Primary)
            .button("Cancel", ButtonKind::Secondary)
            .show(ctx);
        match shown.chosen {
            Some(0) => {
                self.fe_install_confirm = None;
                self.start_fe_install(install);
            }
            Some(_) => self.fe_install_confirm = None,
            None if shown.dismissed => self.fe_install_confirm = None,
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_in(dir: &Path, path: &[&Path]) -> FeEnv {
        FeEnv {
            data: Some(dir.join("data")),
            path: Some(std::env::join_paths(path).unwrap()),
            dev_servers: false,
            node_dist: "http://127.0.0.1:9/dist".into(),
        }
    }

    #[test]
    fn package_manager_from_the_lockfile() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert_eq!(PackageManager::of(root), PackageManager::Npm);
        std::fs::write(
            root.join("package.json"),
            r#"{"packageManager":"pnpm@9.1.0"}"#,
        )
        .unwrap();
        assert_eq!(PackageManager::of(root), PackageManager::Pnpm);
        std::fs::write(root.join("yarn.lock"), "").unwrap();
        assert_eq!(PackageManager::of(root), PackageManager::Yarn);
        std::fs::write(root.join("pnpm-lock.yaml"), "").unwrap();
        assert_eq!(PackageManager::of(root), PackageManager::Pnpm);
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("bun.lock"), "").unwrap();
        assert_eq!(PackageManager::of(dir.path()), PackageManager::Bun);
        assert_eq!(
            PackageManager::Bun.add_dev("prettier"),
            ["bun", "add", "--dev", "prettier"]
        );
        assert_eq!(
            PackageManager::Npm.add_dev("@biomejs/biome"),
            ["npm", "install", "--save-dev", "@biomejs/biome"]
        );
    }

    #[test]
    fn the_newest_lts_with_a_build_and_its_checksum() {
        let index = serde_json::json!([
            { "version": "v26.1.0", "lts": false, "files": ["linux-x64", "win-x64-zip"] },
            { "version": "v24.12.0", "lts": "Krypton", "files": ["linux-arm64"] },
            { "version": "v24.11.1", "lts": "Krypton", "files": ["linux-x64", "osx-arm64-tar"] },
        ]);
        assert_eq!(newest_lts(&index, "linux-x64").as_deref(), Some("v24.11.1"));
        assert_eq!(
            newest_lts(&index, "linux-arm64").as_deref(),
            Some("v24.12.0")
        );
        assert_eq!(newest_lts(&index, "win-x64-zip"), None);
        let sums =
            "abc123  node-v24.11.1-linux-x64.tar.gz\ndef456  node-v24.11.1-linux-x64.tar.xz\n";
        assert_eq!(
            shasum_of(sums, "node-v24.11.1-linux-x64.tar.gz"),
            Some("abc123")
        );
        assert_eq!(shasum_of(sums, "node-v24.11.1-win-x64.zip"), None);
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn node_from_the_path_else_the_ides() {
        let dir = tempfile::tempdir().unwrap();
        let empty = dir.path().join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        let env = env_in(dir.path(), &[&empty]);
        assert!(env.node().is_none() && npm(&env).is_none());
        assert!(env.tool_env().is_empty());
        // The IDE's Node, with its npm.
        let node_dir = env.ide_node_dir().unwrap();
        let (exe, cli) = if cfg!(windows) {
            (
                node_dir.join("node.exe"),
                node_dir.join("node_modules/npm/bin/npm-cli.js"),
            )
        } else {
            (
                node_dir.join("bin/node"),
                node_dir.join("lib/node_modules/npm/bin/npm-cli.js"),
            )
        };
        for file in [&exe, &cli] {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "").unwrap();
        }
        assert_eq!(env.node(), Some(exe.clone()));
        let npm = npm(&env).unwrap();
        assert_eq!(npm.program, exe);
        assert!(npm.args[0].ends_with("npm-cli.js"));
        // Its folder comes first in the tools' PATH.
        let (key, value) = &env.tool_env()[0];
        assert_eq!(key, "PATH");
        assert_eq!(
            std::env::split_paths(value).next().unwrap(),
            exe.parent().unwrap()
        );
        // pnpm missing: through npm exec.
        let pnpm = package_manager_program(&env, PackageManager::Pnpm).unwrap();
        assert!(
            pnpm.args.contains(&"--package=pnpm".to_string()),
            "{pnpm:?}"
        );
    }
}
