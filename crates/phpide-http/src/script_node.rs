//! The Node side of the scripts (L-29, D15 a): `require` resolved the way
//! Node resolves it — `node_modules` up the folders, `package.json`
//! `main`, `exports` and `imports` (the `require` condition, then
//! `import` for ESM-only packages), index files, `.js`/`.json`/`.cjs` —
//! and what the shims of `script_node.js` ask of the host: files kept to
//! the collection's folders, hashes and HMACs, random bytes, URLs.
//!
//! Binary data crosses as Latin-1 strings (one char per byte) into Rust
//! and as `Uint8Array`s out of it.

use std::path::{Component, Path, PathBuf};

use sha2::Digest;

/// Node's built-in modules the shims provide (with or without `node:`).
pub const BUILTINS: &[&str] = &[
    "assert",
    "assert/strict",
    "async_hooks",
    "buffer",
    "child_process",
    "cluster",
    "constants",
    "crypto",
    "dgram",
    "diagnostics_channel",
    "dns",
    "domain",
    "events",
    "fs",
    "fs/promises",
    "http",
    "http2",
    "https",
    "inspector",
    "module",
    "net",
    "os",
    "path",
    "path/posix",
    "perf_hooks",
    "process",
    "punycode",
    "querystring",
    "readline",
    "repl",
    "stream",
    "stream/promises",
    "string_decoder",
    "timers",
    "timers/promises",
    "tls",
    "tty",
    "url",
    "util",
    "util/types",
    "v8",
    "vm",
    "worker_threads",
    "zlib",
];

/// Libraries the IDE provides itself, ahead of `node_modules`: Bruno's
/// own that need the IDE — its assertions (`chai`) and its transport
/// (`axios`, `node-fetch`, so they honor the IDE's proxy and TLS).
pub const PROVIDED: &[&str] = &["chai", "axios", "node-fetch"];

/// What a `require` names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolved {
    /// A built-in or provided module (its name without `node:`).
    Builtin(String),
    /// A CommonJS file.
    Cjs(PathBuf),
    Json(PathBuf),
    /// An ES module (`.mjs`, or `.js` under `"type": "module"`).
    Esm(PathBuf),
}

impl Resolved {
    pub fn to_json(&self) -> serde_json::Value {
        let (kind, path) = match self {
            Resolved::Builtin(name) => ("builtin", name.clone()),
            Resolved::Cjs(p) => ("cjs", p.to_string_lossy().into_owned()),
            Resolved::Json(p) => ("json", p.to_string_lossy().into_owned()),
            Resolved::Esm(p) => ("esm", p.to_string_lossy().into_owned()),
        };
        serde_json::json!({"kind": kind, "path": path})
    }
}

/// The conditions of `exports` a `require` matches, then those of an
/// `import` (ESM-only packages).
const REQUIRE: &[&str] = &["require", "node", "node-addons", "default"];
const IMPORT: &[&str] = &["import", "node", "module", "default"];

/// Resolves `request` from a file in `from_dir`, as Node's `require`
/// (or `import`, when `esm`) does.
pub fn resolve(request: &str, from_dir: &Path, esm: bool) -> Result<Resolved, String> {
    if let Some(name) = request.strip_prefix("node:") {
        return if BUILTINS.contains(&name) {
            Ok(Resolved::Builtin(name.to_string()))
        } else {
            Err(format!("No such built-in module: {request}"))
        };
    }
    if BUILTINS.contains(&request) || PROVIDED.contains(&request) {
        return Ok(Resolved::Builtin(request.to_string()));
    }
    let conditions = if esm { IMPORT } else { REQUIRE };
    let found = if is_path(request) {
        let base = if Path::new(request).is_absolute() {
            PathBuf::from(request)
        } else {
            from_dir.join(request)
        };
        let base = normalize(&base);
        load_file(&base).or_else(|| load_dir(&base))
    } else if request.starts_with('#') {
        package_imports(request, from_dir, conditions)
    } else {
        node_modules(request, from_dir, conditions).or_else(|| {
            // An ESM-only package, for require (QuickJS runs ES modules).
            (!esm)
                .then(|| node_modules(request, from_dir, IMPORT))
                .flatten()
        })
    };
    match found {
        Some(path) => Ok(classify(path)),
        None if is_path(request) => Err(format!(
            "Cannot find module '{request}' from '{}'",
            from_dir.display()
        )),
        None => Err(format!(
            "Cannot find module '{request}' from '{}': install it in the collection's folder \
             (npm install {})",
            from_dir.display(),
            package_name(request).0
        )),
    }
}

fn is_path(request: &str) -> bool {
    request == "."
        || request == ".."
        || request.starts_with("./")
        || request.starts_with("../")
        || Path::new(request).is_absolute()
}

/// `a/./b/../c` → `a/c`, without touching the disk.
pub fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn classify(path: PathBuf) -> Resolved {
    match path.extension().and_then(|e| e.to_str()) {
        Some("json") => Resolved::Json(path),
        Some("mjs") => Resolved::Esm(path),
        Some("cjs") => Resolved::Cjs(path),
        _ => {
            let module = nearest_package(&path)
                .and_then(|(_, pkg)| pkg.get("type").and_then(Json::as_str).map(str::to_string))
                .is_some_and(|t| t == "module");
            if module {
                Resolved::Esm(path)
            } else {
                Resolved::Cjs(path)
            }
        }
    }
}

fn load_file(base: &Path) -> Option<PathBuf> {
    if base.is_file() {
        return Some(base.to_path_buf());
    }
    let name = base.file_name()?.to_string_lossy().into_owned();
    ["js", "json", "cjs", "mjs"]
        .iter()
        .map(|ext| base.with_file_name(format!("{name}.{ext}")))
        .find(|p| p.is_file())
}

fn load_index(dir: &Path) -> Option<PathBuf> {
    ["index.js", "index.json", "index.cjs", "index.mjs"]
        .iter()
        .map(|f| dir.join(f))
        .find(|p| p.is_file())
}

fn load_dir(dir: &Path) -> Option<PathBuf> {
    if !dir.is_dir() {
        return None;
    }
    if let Some(main) = read_package(dir)
        .as_ref()
        .and_then(|p| p.get("main"))
        .and_then(Json::as_str)
        .filter(|m| !m.trim().is_empty())
    {
        let target = normalize(&dir.join(main));
        if let Some(found) = load_file(&target).or_else(|| load_index(&target)) {
            return Some(found);
        }
    }
    load_index(dir)
}

/// `@scope/name/sub/path` → (`@scope/name`, `./sub/path`).
fn package_name(request: &str) -> (String, String) {
    let mut parts = request.splitn(if request.starts_with('@') { 3 } else { 2 }, '/');
    let name = if request.starts_with('@') {
        let scope = parts.next().unwrap_or_default();
        format!("{scope}/{}", parts.next().unwrap_or_default())
    } else {
        parts.next().unwrap_or_default().to_string()
    };
    let rest = parts.next().unwrap_or_default();
    let subpath = if rest.is_empty() {
        ".".to_string()
    } else {
        format!("./{rest}")
    };
    (name, subpath)
}

fn node_modules(request: &str, from_dir: &Path, conditions: &[&str]) -> Option<PathBuf> {
    let (name, subpath) = package_name(request);
    for dir in from_dir.ancestors() {
        if dir.file_name().is_some_and(|n| n == "node_modules") {
            continue;
        }
        let pkg_dir = dir.join("node_modules").join(&name);
        if !pkg_dir.is_dir() {
            continue;
        }
        let pkg = read_package(&pkg_dir);
        if let Some(exports) = pkg.as_ref().and_then(|p| p.get("exports")) {
            // A package with `exports` exposes only what they list.
            return package_exports(&pkg_dir, exports, &subpath, conditions)
                .filter(|p| p.is_file());
        }
        let target = normalize(&pkg_dir.join(&subpath));
        return load_file(&target).or_else(|| load_dir(&target));
    }
    None
}

/// `#name` from the nearest `package.json`'s `imports`.
fn package_imports(request: &str, from_dir: &Path, conditions: &[&str]) -> Option<PathBuf> {
    let (dir, pkg) = nearest_package(&from_dir.join("x"))?;
    let imports = pkg.get("imports")?;
    let target = subpath_target(&dir, imports, request, conditions)?;
    if target.is_file() {
        Some(target)
    } else {
        // `#x` may name a package too.
        let spec = target_spec(imports, request, conditions)?;
        node_modules(&spec, &dir, conditions)
    }
}

fn target_spec(map: &Json, key: &str, conditions: &[&str]) -> Option<String> {
    let mut value = map.get(key)?;
    loop {
        match value {
            Json::String(s) => return Some(s.clone()),
            Json::Object(entries) => {
                value = entries
                    .iter()
                    .find(|(k, _)| k == "default" || conditions.contains(&k.as_str()))
                    .map(|(_, v)| v)?;
            }
            _ => return None,
        }
    }
}

/// The file `exports` maps `subpath` (`.` or `./x`) to.
fn package_exports(
    pkg_dir: &Path,
    exports: &Json,
    subpath: &str,
    conditions: &[&str],
) -> Option<PathBuf> {
    let has_subpaths = match exports {
        Json::Object(entries) => entries.iter().any(|(k, _)| k.starts_with('.')),
        _ => false,
    };
    if has_subpaths {
        subpath_target(pkg_dir, exports, subpath, conditions)
    } else if subpath == "." {
        target(pkg_dir, exports, None, conditions)
    } else {
        None
    }
}

/// Exact keys first, then the longest `*` pattern (or legacy `./dir/`).
fn subpath_target(
    pkg_dir: &Path,
    map: &Json,
    subpath: &str,
    conditions: &[&str],
) -> Option<PathBuf> {
    let Json::Object(entries) = map else {
        return None;
    };
    if let Some((_, value)) = entries.iter().find(|(k, _)| k == subpath) {
        return target(pkg_dir, value, None, conditions);
    }
    let mut best: Option<(&str, &Json, String)> = None;
    for (key, value) in entries {
        let matched = if let Some((prefix, suffix)) = key.split_once('*') {
            (subpath.starts_with(prefix)
                && subpath.ends_with(suffix)
                && subpath.len() >= prefix.len() + suffix.len())
            .then(|| subpath[prefix.len()..subpath.len() - suffix.len()].to_string())
        } else if key.ends_with('/') && subpath.starts_with(key.as_str()) {
            Some(subpath[key.len()..].to_string())
        } else {
            None
        };
        if let Some(star) = matched {
            if best.as_ref().is_none_or(|(k, _, _)| key.len() > k.len()) {
                best = Some((key, value, star));
            }
        }
    }
    let (key, value, star) = best?;
    if key.ends_with('/') && !key.contains('*') {
        // `"./dir/": "./lib/"`: the rest is appended.
        let base = target(pkg_dir, value, None, conditions)?;
        return Some(normalize(&base.join(star)));
    }
    target(pkg_dir, value, Some(&star), conditions)
}

fn target(
    pkg_dir: &Path,
    value: &Json,
    star: Option<&str>,
    conditions: &[&str],
) -> Option<PathBuf> {
    match value {
        Json::String(s) => {
            let s = match star {
                Some(star) => s.replace('*', star),
                None => s.clone(),
            };
            s.starts_with("./")
                .then(|| normalize(&pkg_dir.join(&s)))
                .filter(|p| p.starts_with(pkg_dir))
        }
        Json::Array(items) => items
            .iter()
            .find_map(|v| target(pkg_dir, v, star, conditions).filter(|p| p.is_file())),
        Json::Object(entries) => entries.iter().find_map(|(k, v)| {
            (k == "default" || conditions.contains(&k.as_str()))
                .then(|| target(pkg_dir, v, star, conditions))
                .flatten()
        }),
        _ => None,
    }
}

fn read_package(dir: &Path) -> Option<Json> {
    let text = std::fs::read_to_string(dir.join("package.json")).ok()?;
    Json::parse(&text)
}

/// The `package.json` nearest to `file` (in its folder or above).
fn nearest_package(file: &Path) -> Option<(PathBuf, Json)> {
    file.ancestors().skip(1).find_map(|dir| {
        let pkg = read_package(dir)?;
        Some((dir.to_path_buf(), pkg))
    })
}

/// JSON with the keys in the file's order (`exports` conditions are
/// tried in the order written; `serde_json` sorts them).
#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

impl Json {
    pub fn parse(text: &str) -> Option<Json> {
        let mut p = JsonParser {
            s: text.trim_start_matches('\u{feff}').as_bytes(),
            i: 0,
        };
        let v = p.value()?;
        p.ws();
        (p.i == p.s.len()).then_some(v)
    }

    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Object(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Json::String(s) => Some(s),
            _ => None,
        }
    }
}

struct JsonParser<'a> {
    s: &'a [u8],
    i: usize,
}

impl JsonParser<'_> {
    fn ws(&mut self) {
        while self.i < self.s.len() && matches!(self.s[self.i], b' ' | b'\t' | b'\n' | b'\r') {
            self.i += 1;
        }
    }

    fn eat(&mut self, c: u8) -> bool {
        self.ws();
        if self.s.get(self.i) == Some(&c) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    fn value(&mut self) -> Option<Json> {
        self.ws();
        match *self.s.get(self.i)? {
            b'{' => {
                self.i += 1;
                let mut entries = Vec::new();
                if self.eat(b'}') {
                    return Some(Json::Object(entries));
                }
                loop {
                    self.ws();
                    let key = self.string()?;
                    if !self.eat(b':') {
                        return None;
                    }
                    let value = self.value()?;
                    entries.push((key, value));
                    if self.eat(b',') {
                        continue;
                    }
                    return self.eat(b'}').then_some(Json::Object(entries));
                }
            }
            b'[' => {
                self.i += 1;
                let mut items = Vec::new();
                if self.eat(b']') {
                    return Some(Json::Array(items));
                }
                loop {
                    items.push(self.value()?);
                    if self.eat(b',') {
                        continue;
                    }
                    return self.eat(b']').then_some(Json::Array(items));
                }
            }
            b'"' => self.string().map(Json::String),
            b't' => self.word("true", Json::Bool(true)),
            b'f' => self.word("false", Json::Bool(false)),
            b'n' => self.word("null", Json::Null),
            _ => {
                let start = self.i;
                while self.i < self.s.len()
                    && matches!(
                        self.s[self.i],
                        b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9'
                    )
                {
                    self.i += 1;
                }
                std::str::from_utf8(&self.s[start..self.i])
                    .ok()?
                    .parse()
                    .ok()
                    .map(Json::Number)
            }
        }
    }

    fn word(&mut self, word: &str, value: Json) -> Option<Json> {
        if self.s[self.i..].starts_with(word.as_bytes()) {
            self.i += word.len();
            Some(value)
        } else {
            None
        }
    }

    fn string(&mut self) -> Option<String> {
        if self.s.get(self.i) != Some(&b'"') {
            return None;
        }
        let start = self.i;
        self.i += 1;
        while self.i < self.s.len() {
            match self.s[self.i] {
                b'\\' => self.i += 2,
                b'"' => {
                    self.i += 1;
                    let raw = std::str::from_utf8(&self.s[start..self.i]).ok()?;
                    return serde_json::from_str(raw).ok();
                }
                _ => self.i += 1,
            }
        }
        None
    }
}

// ---------------------------------------------------------------------------
// Files

/// Where a script may read and write files — `fs` and the modules it
/// loads (`require`, `import`, `createRequire`): the collection's folder
/// and the extra roots its `scripts.additionalContextRoots` names. A
/// package in a `node_modules` inside them reads its own files and its
/// dependencies, which are there too; nothing outside, whatever it asks.
///
/// Every check is on the real path: links are followed (dangling ones too,
/// through `read_link`) and the operation then works on that path, so a
/// link in the collection can not lead out of it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sandbox {
    pub roots: Vec<PathBuf>,
}

impl Sandbox {
    /// The real path of `path` (absolute, or from the first root) when it
    /// is inside a root: what reads, writes and loads use.
    pub fn check(&self, path: &str) -> Result<PathBuf, String> {
        let full = self.full(path)?;
        let real = real_path(&full).map_err(|e| io_error(&e, "open", path))?;
        self.inside(&real, path)
    }

    /// Like [`check`](Self::check), for the entry itself (`lstat`, `rm`,
    /// `rename`): the folder is followed, a link at the end is not — it is
    /// the link that is removed or moved.
    pub fn check_entry(&self, path: &str) -> Result<PathBuf, String> {
        let full = self.full(path)?;
        let real = match (full.parent(), full.file_name()) {
            (Some(parent), Some(name)) => real_path(parent)
                .map(|p| p.join(name))
                .map_err(|e| io_error(&e, "open", path))?,
            _ => real_path(&full).map_err(|e| io_error(&e, "open", path))?,
        };
        self.inside(&real, path)
    }

    /// A module file `require` or `import` resolved.
    pub fn check_module(&self, path: &Path, request: &str) -> Result<PathBuf, String> {
        self.check(&path.to_string_lossy()).map_err(|_| {
            format!(
                "Cannot load '{request}' ({}): it is outside of the collection's folders \
                 (scripts and their packages load files only from the collection and from \
                 scripts.additionalContextRoots)",
                path.display()
            )
        })
    }

    fn full(&self, path: &str) -> Result<PathBuf, String> {
        let Some(first) = self.roots.first() else {
            return Err(format!(
                "EACCES: scripts may not use files outside a collection, '{path}'"
            ));
        };
        let p = Path::new(path);
        Ok(normalize(&if p.is_absolute() {
            p.to_path_buf()
        } else {
            first.join(p)
        }))
    }

    fn inside(&self, real: &Path, path: &str) -> Result<PathBuf, String> {
        let inside = self.roots.iter().any(|root| {
            let root = real_path(&normalize(root)).unwrap_or_else(|_| normalize(root));
            real.starts_with(&root)
        });
        if inside {
            Ok(real.to_path_buf())
        } else {
            Err(format!(
                "EACCES: scripts may only use files in the collection's folder ({}), not '{path}'",
                self.roots
                    .first()
                    .map(|r| r.display().to_string())
                    .unwrap_or_default()
            ))
        }
    }
}

/// The path the system would reach: every link on the way replaced by its
/// target (read with `read_link`, so a dangling one too), `..` after a link
/// applied to the target; missing parts kept as they are.
pub fn real_path(path: &Path) -> std::io::Result<PathBuf> {
    use std::collections::VecDeque;
    let mut out = PathBuf::new();
    let mut pending: VecDeque<std::ffi::OsString> = VecDeque::new();
    // The root (and drive) into `out`, the rest before what is pending.
    fn start(p: &Path, out: &mut PathBuf, pending: &mut VecDeque<std::ffi::OsString>) {
        let mut rest = Vec::new();
        for c in p.components() {
            match c {
                Component::Prefix(_) | Component::RootDir => {
                    if rest.is_empty() {
                        out.push(c.as_os_str());
                    }
                }
                other => rest.push(other.as_os_str().to_os_string()),
            }
        }
        for part in rest.into_iter().rev() {
            pending.push_front(part);
        }
    }
    start(path, &mut out, &mut pending);
    let mut hops = 0;
    while let Some(part) = pending.pop_front() {
        if part == "." {
            continue;
        }
        if part == ".." {
            out.pop();
            continue;
        }
        let candidate = out.join(&part);
        match std::fs::symlink_metadata(&candidate) {
            Ok(meta) if meta.file_type().is_symlink() => {
                hops += 1;
                if hops > 40 {
                    return Err(std::io::Error::other("too many levels of symbolic links"));
                }
                let target = std::fs::read_link(&candidate)?;
                if target.has_root() {
                    out = PathBuf::new();
                    start(&target, &mut out, &mut pending);
                } else {
                    let parts: Vec<_> = target
                        .components()
                        .map(|c| c.as_os_str().to_os_string())
                        .collect();
                    for p in parts.into_iter().rev() {
                        pending.push_front(p);
                    }
                }
            }
            _ => out.push(&part),
        }
    }
    Ok(out)
}

/// Writes (or appends) without following a link at the end (`O_NOFOLLOW`
/// on Unix): `path` is a [`Sandbox::check`]ed real path, and a link put
/// there since is refused rather than followed.
pub fn write_file(path: &Path, bytes: &[u8], append: bool) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true);
    if append {
        options.append(true);
    } else {
        options.truncate(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    options.open(path)?.write_all(bytes)
}

/// An `io::Error` as Node words it (`ENOENT: no such file or directory,
/// open 'x'`); the shim reads the code from it.
pub fn io_error(e: &std::io::Error, syscall: &str, path: &str) -> String {
    use std::io::ErrorKind::*;
    let (code, text) = match e.kind() {
        NotFound => ("ENOENT", "no such file or directory"),
        PermissionDenied => ("EACCES", "permission denied"),
        AlreadyExists => ("EEXIST", "file already exists"),
        DirectoryNotEmpty => ("ENOTEMPTY", "directory not empty"),
        IsADirectory => ("EISDIR", "illegal operation on a directory"),
        NotADirectory => ("ENOTDIR", "not a directory"),
        _ => ("EIO", "i/o error"),
    };
    format!("{code}: {text}, {syscall} '{path}'")
}

/// `fs.statSync` as JSON (`null` when missing).
pub fn stat(path: &Path, follow: bool) -> serde_json::Value {
    let meta = if follow {
        std::fs::metadata(path)
    } else {
        std::fs::symlink_metadata(path)
    };
    let Ok(meta) = meta else {
        return serde_json::Value::Null;
    };
    let ms = |t: std::io::Result<std::time::SystemTime>| {
        t.ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs_f64() * 1000.0)
            .unwrap_or(0.0)
    };
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode()
    };
    #[cfg(not(unix))]
    let mode = if meta.is_dir() { 0o40755 } else { 0o100644 };
    serde_json::json!({
        "file": meta.is_file(),
        "dir": meta.is_dir(),
        "link": meta.file_type().is_symlink(),
        "size": meta.len(),
        "mode": mode,
        "mtimeMs": ms(meta.modified()),
        "atimeMs": ms(meta.accessed()),
        "birthtimeMs": ms(meta.created()),
    })
}

// ---------------------------------------------------------------------------
// Bytes, hashes, random, URLs

/// A Latin-1 string (one char per byte) as bytes.
pub fn bytes(binary: &str) -> Vec<u8> {
    binary.chars().map(|c| c as u32 as u8).collect()
}

/// Node's digest names without their spellings: `SHA-256`, `sha2-256`,
/// `RSA-SHA256`, `sha512/224`, `ripemd` → `sha256`, `sha512224`,
/// `ripemd160`.
pub fn hash_name(algorithm: &str) -> String {
    let lower = algorithm.to_ascii_lowercase();
    let lower = lower
        .strip_prefix("rsa-")
        .or_else(|| lower.strip_prefix("ssl3-"))
        .unwrap_or(&lower);
    let lower = lower.strip_suffix("withrsaencryption").unwrap_or(lower);
    let lower = lower
        .strip_prefix("sha2-")
        .map_or(lower.to_string(), |r| format!("sha{r}"));
    let name: String = lower.chars().filter(|c| *c != '-' && *c != '/').collect();
    match name.as_str() {
        "ripemd" | "rmd160" => "ripemd160".into(),
        _ => name,
    }
}

/// The digest of `data` with Node's algorithm name; SHAKE takes its
/// output length after a colon (`shake256:64`; 16 and 32 bytes by default).
pub fn hash(algorithm: &str, data: &[u8]) -> Result<Vec<u8>, String> {
    use sha3::digest::{ExtendableOutput, Update, XofReader};
    let (name, xof_len) = match algorithm.split_once(':') {
        Some((n, len)) => (n, len.parse::<usize>().ok()),
        None => (algorithm, None),
    };
    macro_rules! xof {
        ($h:ty, $default:expr) => {{
            let mut out = vec![0; xof_len.unwrap_or($default)];
            let mut h = <$h>::default();
            h.update(data);
            h.finalize_xof().read(&mut out);
            out
        }};
    }
    Ok(match hash_name(name).as_str() {
        "md5" => md5::Md5::digest(data).to_vec(),
        "sha1" => sha1::Sha1::digest(data).to_vec(),
        "sha224" => sha2::Sha224::digest(data).to_vec(),
        "sha256" => sha2::Sha256::digest(data).to_vec(),
        "sha384" => sha2::Sha384::digest(data).to_vec(),
        "sha512" => sha2::Sha512::digest(data).to_vec(),
        "sha512224" => sha2::Sha512_224::digest(data).to_vec(),
        "sha512256" => sha2::Sha512_256::digest(data).to_vec(),
        "sha3224" => <sha3::Sha3_224 as sha3::Digest>::digest(data).to_vec(),
        "sha3256" => <sha3::Sha3_256 as sha3::Digest>::digest(data).to_vec(),
        "sha3384" => <sha3::Sha3_384 as sha3::Digest>::digest(data).to_vec(),
        "sha3512" => <sha3::Sha3_512 as sha3::Digest>::digest(data).to_vec(),
        "keccak224" => <sha3::Keccak224 as sha3::Digest>::digest(data).to_vec(),
        "keccak256" => <sha3::Keccak256 as sha3::Digest>::digest(data).to_vec(),
        "keccak384" => <sha3::Keccak384 as sha3::Digest>::digest(data).to_vec(),
        "keccak512" => <sha3::Keccak512 as sha3::Digest>::digest(data).to_vec(),
        "shake128" => xof!(sha3::Shake128, 16),
        "shake256" => xof!(sha3::Shake256, 32),
        "blake2b512" => <blake2::Blake2b512 as blake2::Digest>::digest(data).to_vec(),
        "blake2s256" => <blake2::Blake2s256 as blake2::Digest>::digest(data).to_vec(),
        "ripemd160" => <ripemd::Ripemd160 as ripemd::Digest>::digest(data).to_vec(),
        "sm3" => <sm3::Sm3 as sm3::Digest>::digest(data).to_vec(),
        "md5sha1" => [
            md5::Md5::digest(data).to_vec(),
            sha1::Sha1::digest(data).to_vec(),
        ]
        .concat(),
        _ => return Err(format!("Digest method not supported: {algorithm}")),
    })
}

/// The HMAC block size of a digest.
fn block_size(algorithm: &str) -> usize {
    match hash_name(algorithm).as_str() {
        "sha384" | "sha512" | "sha512224" | "sha512256" | "blake2b512" => 128,
        "sha3224" | "keccak224" => 144,
        "sha3256" | "keccak256" => 136,
        "sha3384" | "keccak384" => 104,
        "sha3512" | "keccak512" => 72,
        _ => 64,
    }
}

/// HMAC (RFC 2104) over [`hash`].
pub fn hmac(algorithm: &str, key: &[u8], data: &[u8]) -> Result<Vec<u8>, String> {
    let block = block_size(algorithm);
    let mut key = if key.len() > block {
        hash(algorithm, key)?
    } else {
        key.to_vec()
    };
    key.resize(block, 0);
    let mut inner: Vec<u8> = key.iter().map(|b| b ^ 0x36).collect();
    inner.extend_from_slice(data);
    let inner = hash(algorithm, &inner)?;
    let mut outer: Vec<u8> = key.iter().map(|b| b ^ 0x5c).collect();
    outer.extend_from_slice(&inner);
    hash(algorithm, &outer)
}

/// PBKDF2 (RFC 8018) with HMAC.
pub fn pbkdf2(
    algorithm: &str,
    password: &[u8],
    salt: &[u8],
    iterations: u32,
    length: usize,
) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(length);
    let mut block = 1u32;
    while out.len() < length {
        let mut s = salt.to_vec();
        s.extend_from_slice(&block.to_be_bytes());
        let mut u = hmac(algorithm, password, &s)?;
        let mut t = u.clone();
        for _ in 1..iterations.max(1) {
            u = hmac(algorithm, password, &u)?;
            for (a, b) in t.iter_mut().zip(&u) {
                *a ^= b;
            }
        }
        out.extend_from_slice(&t);
        block += 1;
    }
    out.truncate(length);
    Ok(out)
}

pub fn random(n: usize) -> Vec<u8> {
    let mut buf = vec![0u8; n];
    let _ = getrandom::fill(&mut buf);
    buf
}

/// A URL's parts (WHATWG, as the `url` crate parses), or `None`.
pub fn url_parts(input: &str, base: Option<&str>) -> Option<serde_json::Value> {
    let url = match base {
        Some(base) => url::Url::parse(base).ok()?.join(input).ok()?,
        None => url::Url::parse(input).ok()?,
    };
    let host = url.host_str().unwrap_or_default().to_string();
    let port = url.port().map(|p| p.to_string()).unwrap_or_default();
    let special = matches!(url.scheme(), "http" | "https" | "ws" | "wss" | "ftp");
    let origin = if special {
        url.origin().ascii_serialization()
    } else {
        "null".into()
    };
    Some(serde_json::json!({
        "href": url.as_str(),
        "protocol": format!("{}:", url.scheme()),
        "username": url.username(),
        "password": url.password().unwrap_or_default(),
        "hostname": host,
        "port": port,
        "host": if port.is_empty() { host.clone() } else { format!("{host}:{port}") },
        "pathname": url.path(),
        "search": url.query().filter(|q| !q.is_empty()).map(|q| format!("?{q}")).unwrap_or_default(),
        "hash": url.fragment().filter(|f| !f.is_empty()).map(|f| format!("#{f}")).unwrap_or_default(),
        "origin": origin,
    }))
}

/// Sets a part of a URL (`URL`'s setters).
pub fn url_set(href: &str, part: &str, value: &str) -> Option<String> {
    let mut url = url::Url::parse(href).ok()?;
    match part {
        "protocol" => {
            let _ = url.set_scheme(value.trim_end_matches(':'));
        }
        "username" => {
            let _ = url.set_username(value);
        }
        "password" => {
            let _ = url.set_password(Some(value).filter(|v| !v.is_empty()));
        }
        "hostname" => {
            let _ = url.set_host(Some(value));
        }
        "host" => {
            let (h, p) = match value.rsplit_once(':') {
                Some((h, p))
                    if !p.is_empty()
                        && p.chars().all(|c| c.is_ascii_digit())
                        && (!h.contains(':') || h.ends_with(']')) =>
                {
                    (h, Some(p))
                }
                _ => (value, None),
            };
            let _ = url.set_host(Some(h));
            if let Some(p) = p {
                let _ = url.set_port(p.parse().ok());
            }
        }
        "port" => {
            let _ = url.set_port(value.parse().ok());
        }
        "pathname" => url.set_path(value),
        "search" => {
            let q = value.trim_start_matches('?');
            url.set_query(Some(q).filter(|q| !q.is_empty()));
        }
        "hash" => {
            let f = value.trim_start_matches('#');
            url.set_fragment(Some(f).filter(|f| !f.is_empty()));
        }
        "href" => url = url::Url::parse(value).ok()?,
        _ => return None,
    }
    Some(url.into())
}

/// A host name in ASCII (punycode), for `url.domainToASCII`.
pub fn domain_to_ascii(domain: &str) -> String {
    url::Url::parse(&format!("http://{domain}/"))
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// The `v` regular expression flag

/// QuickJS rejects a `-` outside a character class under the `v` flag
/// (`/(-?\d+)/v`, as jsonpath-plus writes): regular expression literals
/// with `v` whose classes use none of its own syntax (`--`, `&&`, nested
/// classes, `\q{}`) mean the same with `u`, and are written so.
pub fn fix_v_flag(source: &str) -> std::borrow::Cow<'_, str> {
    if !source.contains('/') {
        return std::borrow::Cow::Borrowed(source);
    }
    let b = source.as_bytes();
    let mut edits: Vec<usize> = Vec::new();
    let mut i = 0;
    // Whether a `/` here starts a regular expression.
    let mut regex_ok = true;
    let mut templates: Vec<usize> = Vec::new();
    let mut braces = 0usize;
    while i < b.len() {
        let c = b[i];
        match c {
            b'/' if b.get(i + 1) == Some(&b'/') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                    i += 1;
                }
                i += 2;
                continue;
            }
            b'\'' | b'"' => {
                i += 1;
                while i < b.len() && b[i] != c && b[i] != b'\n' {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
                i += 1;
                regex_ok = false;
                continue;
            }
            b'`' => {
                (i, regex_ok) = template(b, i + 1, &mut templates, braces);
                continue;
            }
            b'}' if templates.last() == Some(&braces) => {
                templates.pop();
                (i, regex_ok) = template(b, i + 1, &mut templates, braces);
                continue;
            }
            b'/' if regex_ok => {
                // A regular expression literal: its body, then its flags.
                let start = i + 1;
                let mut j = start;
                let mut class = false;
                let mut v_syntax = false;
                while j < b.len() && b[j] != b'\n' {
                    match b[j] {
                        b'\\' => {
                            if class && b.get(j + 1) == Some(&b'q') {
                                v_syntax = true;
                            }
                            j += 2;
                            continue;
                        }
                        b'[' if class => v_syntax = true,
                        b'[' => class = true,
                        b']' => class = false,
                        b'-' | b'&' if class && b.get(j + 1) == Some(&b[j]) => v_syntax = true,
                        b'/' if !class => break,
                        _ => {}
                    }
                    j += 1;
                }
                let mut k = j + 1;
                while k < b.len() && b[k].is_ascii_alphabetic() {
                    if b[k] == b'v' && !v_syntax && !b[j + 1..k].contains(&b'u') {
                        edits.push(k);
                    }
                    k += 1;
                }
                i = k;
                regex_ok = false;
                continue;
            }
            b'{' => {
                braces += 1;
                regex_ok = true;
            }
            b'}' => {
                braces = braces.saturating_sub(1);
                regex_ok = true;
            }
            b')' | b']' => regex_ok = false,
            c if c.is_ascii_whitespace() => {}
            c if c.is_ascii_alphanumeric() || c == b'_' || c == b'$' || c >= 0x80 => {
                let start = i;
                while i < b.len()
                    && (b[i].is_ascii_alphanumeric()
                        || b[i] == b'_'
                        || b[i] == b'$'
                        || b[i] >= 0x80)
                {
                    i += 1;
                }
                let word = &source[start..i];
                regex_ok = matches!(
                    word,
                    "return"
                        | "typeof"
                        | "case"
                        | "do"
                        | "else"
                        | "in"
                        | "of"
                        | "new"
                        | "delete"
                        | "void"
                        | "throw"
                        | "yield"
                        | "await"
                        | "instanceof"
                );
                continue;
            }
            _ => regex_ok = true,
        }
        i += 1;
    }
    if edits.is_empty() {
        return std::borrow::Cow::Borrowed(source);
    }
    let mut out = source.as_bytes().to_vec();
    for at in edits {
        out[at] = b'u';
    }
    std::borrow::Cow::Owned(String::from_utf8(out).unwrap_or_else(|_| source.to_string()))
}

/// Skips a template literal's text from `i`: past its closing backtick, or
/// into a `${` (remembered at brace depth `braces`). Returns where it
/// stopped and whether a regular expression may start there (in a `${`).
fn template(b: &[u8], mut i: usize, templates: &mut Vec<usize>, braces: usize) -> (usize, bool) {
    while i < b.len() {
        match b[i] {
            b'\\' => i += 2,
            b'`' => return (i + 1, false),
            b'$' if b.get(i + 1) == Some(&b'{') => {
                templates.push(braces);
                return (i + 2, true);
            }
            _ => i += 1,
        }
    }
    (i, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn resolution_follows_node() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("coll");
        let nm = dir.path().join("node_modules");
        // A package with main, one with exports (conditions in order), a
        // scoped one with an index, an ESM-only one, and one with imports.
        write(&nm.join("plain/package.json"), r#"{"main": "lib/main"}"#);
        write(&nm.join("plain/lib/main.js"), "");
        write(&nm.join("plain/extra.js"), "");
        write(
            &nm.join("cond/package.json"),
            r#"{"exports": {".": {"import": "./esm/i.mjs", "require": "./cjs/i.cjs"},
                "./feature/*": {"default": "./lib/f-*.js"}, "./package.json": "./package.json"}}"#,
        );
        write(&nm.join("cond/esm/i.mjs"), "");
        write(&nm.join("cond/cjs/i.cjs"), "");
        write(&nm.join("cond/lib/f-x.js"), "");
        write(&nm.join("cond/hidden.js"), "");
        write(&nm.join("@s/p/index.js"), "");
        write(
            &nm.join("esmonly/package.json"),
            r#"{"type": "module", "exports": {"import": "./index.js"}}"#,
        );
        write(&nm.join("esmonly/index.js"), "");
        write(
            &root.join("package.json"),
            r##"{"imports": {"#util": {"node": "./lib/util.js"}}}"##,
        );
        write(&root.join("lib/util.js"), "");
        write(&root.join("lib/data.json"), "{}");
        write(&root.join("lib/dir/index.js"), "");
        // A nearer node_modules wins.
        write(&root.join("node_modules/plain/index.js"), "");

        let r = |req: &str| resolve(req, &root, false);
        assert_eq!(
            r("plain"),
            Ok(Resolved::Cjs(root.join("node_modules/plain/index.js")))
        );
        let deeper = dir.path().join("other");
        std::fs::create_dir_all(&deeper).unwrap();
        assert_eq!(
            resolve("plain", &deeper, false),
            Ok(Resolved::Cjs(nm.join("plain/lib/main.js")))
        );
        assert_eq!(
            resolve("plain/extra", &deeper, false),
            Ok(Resolved::Cjs(nm.join("plain/extra.js")))
        );
        assert_eq!(r("cond"), Ok(Resolved::Cjs(nm.join("cond/cjs/i.cjs"))));
        assert_eq!(
            resolve("cond", &root, true),
            Ok(Resolved::Esm(nm.join("cond/esm/i.mjs")))
        );
        assert_eq!(
            r("cond/feature/x"),
            Ok(Resolved::Cjs(nm.join("cond/lib/f-x.js")))
        );
        assert!(r("cond/hidden.js").is_err(), "not exported");
        assert_eq!(r("@s/p"), Ok(Resolved::Cjs(nm.join("@s/p/index.js"))));
        assert_eq!(r("esmonly"), Ok(Resolved::Esm(nm.join("esmonly/index.js"))));
        assert_eq!(r("#util"), Ok(Resolved::Cjs(root.join("lib/util.js"))));
        assert_eq!(r("./lib/util"), Ok(Resolved::Cjs(root.join("lib/util.js"))));
        assert_eq!(
            r("./lib/data"),
            Ok(Resolved::Json(root.join("lib/data.json")))
        );
        assert_eq!(
            r("./lib/dir"),
            Ok(Resolved::Cjs(root.join("lib/dir/index.js")))
        );
        assert_eq!(r("node:fs"), Ok(Resolved::Builtin("fs".into())));
        assert_eq!(r("crypto"), Ok(Resolved::Builtin("crypto".into())));
        assert_eq!(r("axios"), Ok(Resolved::Builtin("axios".into())));
        let missing = r("left-pad").unwrap_err();
        assert!(missing.contains("npm install left-pad"), "{missing}");
        assert!(r("node:nope").is_err());
    }

    #[test]
    fn package_json_keys_keep_their_order() {
        let j = Json::parse(r#"{"b": 1, "a": [true, null, "x\"y"], "c": {"z": -1.5e2}}"#).unwrap();
        let Json::Object(entries) = &j else { panic!() };
        let keys: Vec<&str> = entries.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, ["b", "a", "c"]);
        assert_eq!(
            j.get("a"),
            Some(&Json::Array(vec![
                Json::Bool(true),
                Json::Null,
                Json::String("x\"y".into())
            ]))
        );
        assert_eq!(j.get("c").unwrap().get("z"), Some(&Json::Number(-150.0)));
        assert!(Json::parse("{").is_none());
    }

    #[test]
    fn the_sandbox_keeps_files_to_the_collection() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("coll");
        std::fs::create_dir_all(&root).unwrap();
        let sandbox = Sandbox {
            roots: vec![root.clone()],
        };
        assert_eq!(
            sandbox.check("data/x.json"),
            Ok(real_path(&root).unwrap().join("data/x.json"))
        );
        assert!(sandbox.check("../secret").is_err());
        assert!(sandbox.check("/etc/passwd").is_err());
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink(dir.path(), root.join("up")).unwrap();
            assert!(sandbox.check("up/escape.txt").is_err(), "a link out");
            // A dangling link: its target, not its folder, decides.
            symlink(dir.path().join("authorized_keys"), root.join("out")).unwrap();
            assert!(sandbox.check("out").is_err(), "a dangling link out");
            // `..` after a link goes up from the target.
            std::fs::create_dir_all(root.join("a/b")).unwrap();
            symlink(root.join("a/b"), root.join("deep")).unwrap();
            assert_eq!(
                real_path(&root.join("deep/../x")).unwrap(),
                real_path(&root.join("a/x")).unwrap()
            );
            // A link inside, to a file inside, is fine; the entry itself too.
            symlink("inside.txt", root.join("alias")).unwrap();
            assert_eq!(
                sandbox.check("alias"),
                Ok(real_path(&root.join("inside.txt")).unwrap())
            );
            assert_eq!(
                sandbox.check_entry("up"),
                Ok(real_path(&root).unwrap().join("up"))
            );
            // Loops end.
            symlink(root.join("loop"), root.join("loop")).unwrap();
            assert!(sandbox.check("loop").is_err());
        }
        assert!(Sandbox::default().check("x").is_err());
    }

    #[test]
    fn hashes_hmacs_and_pbkdf2_match_known_values() {
        let hex = |b: Vec<u8>| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
        assert_eq!(
            hex(hash("md5", b"abc").unwrap()),
            "900150983cd24fb0d6963f7d28e17f72"
        );
        assert_eq!(
            hex(hash("sha1", b"abc").unwrap()),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        // RFC 4231 test case 2.
        assert_eq!(
            hex(hmac("sha256", b"Jefe", b"what do ya want for nothing?").unwrap()),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        assert_eq!(
            hex(hmac("sha512", b"Jefe", b"what do ya want for nothing?").unwrap())[..32],
            *"164b7a7bfcf819e2e395fbe73b56e0a3"
        );
        // RFC 6070.
        assert_eq!(
            hex(pbkdf2("sha1", b"password", b"salt", 2, 20).unwrap()),
            "ea6c014dc72d6f8ccd1ed92ace1d41f0d8de8957"
        );
        assert!(hash("whirlpool", b"").is_err());
        assert_eq!(bytes("\u{0}\u{ff}a"), vec![0, 255, b'a']);
    }

    #[test]
    fn v_flag_literals_become_u_when_they_mean_the_same() {
        let src = r#"if (/^(-?\d*):(-?\d*)$/v.test(x)) a = b / c / v; const s = "/x/v"; // /y/v
const t = `/${ /-/v.source }/v`; const k = /[\p{L}--[a-z]]/v; const g = /a-b/gv; return /-/v;"#;
        let fixed = fix_v_flag(src);
        assert_eq!(
            fixed,
            r#"if (/^(-?\d*):(-?\d*)$/u.test(x)) a = b / c / v; const s = "/x/v"; // /y/v
const t = `/${ /-/u.source }/v`; const k = /[\p{L}--[a-z]]/v; const g = /a-b/gu; return /-/u;"#
        );
        assert!(matches!(fix_v_flag("a / b"), std::borrow::Cow::Borrowed(_)));
    }

    #[test]
    fn urls() {
        let u = url_parts("/b?x=1#h", Some("https://user:pw@example.com:8443/a/")).unwrap();
        assert_eq!(u["href"], "https://user:pw@example.com:8443/b?x=1#h");
        assert_eq!(u["host"], "example.com:8443");
        assert_eq!(u["search"], "?x=1");
        assert_eq!(u["origin"], "https://example.com:8443");
        assert!(url_parts("not a url", None).is_none());
        assert_eq!(
            url_set("http://a.com/x", "pathname", "/y z").as_deref(),
            Some("http://a.com/y%20z")
        );
        assert_eq!(domain_to_ascii("münchen.de"), "xn--mnchen-3ya.de");
    }
}
