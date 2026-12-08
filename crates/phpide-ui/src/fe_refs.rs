//! References between files that no language server updates when a file
//! moves (L-44), updated by the IDE itself:
//!
//! - CSS, SCSS, Sass and Less: `@import`, `@use`, `@forward` and `url(…)`;
//! - HTML: `src`, `href` and `srcset` of `script`, `link`, `img`, `a`,
//!   `source` (and `iframe`, `video`, `audio`, `embed`);
//! - Vue, Svelte and Astro components (the TypeScript server does not read
//!   them): their imports, styles and markup;
//! - JavaScript and TypeScript: imports of files TypeScript does not
//!   resolve (`import './x.css'`, `import logo from './logo.svg'`, a
//!   `.vue` component) — the imports of code are the server's.
//!
//! Both sides of a move are covered: the files that point to what moved,
//! and the paths inside what moved. Only paths that are relative or start
//! at the project's root, and that named an existing file before the move,
//! are touched (URLs, `data:`, `//host`, `sass:math`, packages are not).
//! The result is a `WorkspaceEdit` that joins the servers' edits in one
//! offer and one undo step.

use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

use regex::Regex;
use serde_json::{json, Value};

use crate::fe_moves::moved_to;

/// What kind of reference a file holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Syntax {
    /// `import … from '…'`, `import('…')`, `require('…')`.
    Script,
    /// `@import`, `@use`, `@forward`, `url(…)`.
    Style,
    /// `src`, `href`, `srcset` attributes.
    Markup,
}

const STYLE_EXTS: &[&str] = &["css", "scss", "sass", "less"];
const MARKUP_EXTS: &[&str] = &["html", "htm"];
const COMPONENT_EXTS: &[&str] = &["vue", "svelte", "astro"];
/// What a script import may leave out.
const SCRIPT_EXTS: &[&str] = &[
    "ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs", "vue", "svelte", "astro", "json",
];

fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

/// The references a file can hold.
pub fn syntaxes(path: &Path) -> &'static [Syntax] {
    let ext = extension(path);
    let ext = ext.as_str();
    if crate::fe_servers::TS_EXTS.contains(&ext) {
        &[Syntax::Script]
    } else if STYLE_EXTS.contains(&ext) {
        &[Syntax::Style]
    } else if MARKUP_EXTS.contains(&ext) || COMPONENT_EXTS.contains(&ext) {
        &[Syntax::Markup, Syntax::Style, Syntax::Script]
    } else {
        &[]
    }
}

/// A path written in a file: chars `start..end` (the path, without its
/// `?query` or `#hash`).
#[derive(Debug, Clone, PartialEq)]
pub struct Ref {
    pub start: usize,
    pub end: usize,
    pub path: String,
    pub syntax: Syntax,
}

fn regex(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("a valid pattern"))
}

/// The first non-empty capture group of a match: (byte start, text).
fn quoted(caps: &regex::Captures) -> Option<(usize, String)> {
    caps.iter()
        .skip(1)
        .flatten()
        .next()
        .map(|m| (m.start(), m.as_str().to_string()))
}

/// Byte ranges of the paths written in `text`.
fn raw_refs(text: &str, syntaxes: &[Syntax]) -> Vec<(usize, usize, Syntax)> {
    static FROM: OnceLock<Regex> = OnceLock::new();
    static CALL: OnceLock<Regex> = OnceLock::new();
    static AT_RULE: OnceLock<Regex> = OnceLock::new();
    static QUOTED: OnceLock<Regex> = OnceLock::new();
    static URL: OnceLock<Regex> = OnceLock::new();
    static TAG: OnceLock<Regex> = OnceLock::new();
    static ATTR: OnceLock<Regex> = OnceLock::new();
    let mut out = Vec::new();
    let mut push = |start: usize, value: &str, syntax: Syntax| {
        out.push((start, start + value.len(), syntax));
    };
    for syntax in syntaxes {
        match syntax {
            Syntax::Script => {
                let from = regex(&FROM, r#"\b(?:from|import)\s*(?:'([^'\n]*)'|"([^"\n]*)")"#);
                let call = regex(
                    &CALL,
                    r#"\b(?:import|require)\s*\(\s*(?:'([^'\n]*)'|"([^"\n]*)")\s*\)"#,
                );
                for re in [from, call] {
                    for caps in re.captures_iter(text) {
                        if let Some((start, value)) = quoted(&caps) {
                            push(start, &value, Syntax::Script);
                        }
                    }
                }
            }
            Syntax::Style => {
                let at_rule = regex(&AT_RULE, r"@(?:import|use|forward)\b([^;\n{]*)");
                let quote = regex(&QUOTED, r#"'([^'\n]*)'|"([^"\n]*)""#);
                for caps in at_rule.captures_iter(text) {
                    let Some(rest) = caps.get(1) else { continue };
                    for q in quote.captures_iter(rest.as_str()) {
                        if let Some((start, value)) = quoted(&q) {
                            push(rest.start() + start, &value, Syntax::Style);
                        }
                    }
                }
                let url = regex(
                    &URL,
                    r#"\burl\(\s*(?:'([^'\n]*)'|"([^"\n]*)"|([^)'"\s]+))\s*\)"#,
                );
                for caps in url.captures_iter(text) {
                    if let Some((start, value)) = quoted(&caps) {
                        push(start, &value, Syntax::Style);
                    }
                }
            }
            Syntax::Markup => {
                let tag = regex(
                    &TAG,
                    r"(?is)<(?:script|link|img|a|source|iframe|video|audio|embed)\b[^>]*>",
                );
                let attr = regex(
                    &ATTR,
                    r#"(?i)\s(src|href|srcset)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'>]+))"#,
                );
                for t in tag.find_iter(text) {
                    for caps in attr.captures_iter(t.as_str()) {
                        let name = caps[1].to_ascii_lowercase();
                        let Some(value) = caps.iter().skip(2).flatten().next() else {
                            continue;
                        };
                        let base = t.start() + value.start();
                        if name == "srcset" {
                            // "a.png 1x, b.png 2x": the first word of each item.
                            let mut offset = 0;
                            for item in value.as_str().split(',') {
                                let lead = item.len() - item.trim_start().len();
                                let url = item.split_whitespace().next().unwrap_or("");
                                if !url.is_empty() {
                                    push(base + offset + lead, url, Syntax::Markup);
                                }
                                offset += item.len() + 1;
                            }
                        } else {
                            push(base, value.as_str(), Syntax::Markup);
                        }
                    }
                }
            }
        }
    }
    out.sort_by_key(|(s, e, _)| (*s, *e));
    out.dedup_by_key(|(s, _, _)| *s);
    out
}

/// The paths written in `text` that may name a file of the project.
pub fn refs(text: &str, syntaxes: &[Syntax]) -> Vec<Ref> {
    let raw = raw_refs(text, syntaxes);
    // Bytes to chars, in one walk.
    let mut marks: Vec<usize> = raw.iter().flat_map(|(s, e, _)| [*s, *e]).collect();
    marks.sort_unstable();
    marks.dedup();
    let mut chars = std::collections::HashMap::new();
    let mut count = 0;
    let mut walk = text.char_indices().peekable();
    for mark in marks {
        while walk.peek().is_some_and(|(b, _)| *b < mark) {
            walk.next();
            count += 1;
        }
        chars.insert(mark, count);
    }
    raw.into_iter()
        .filter_map(|(start, end, syntax)| {
            let value = &text[start..end];
            let path_len = value.find(['?', '#']).unwrap_or(value.len());
            let path = &value[..path_len];
            is_path(path, syntax).then(|| Ref {
                start: chars[&start],
                end: chars[&start] + path.chars().count(),
                path: path.to_string(),
                syntax,
            })
        })
        .collect()
}

/// A path to a file, not a URL, a package or a template expression.
fn is_path(path: &str, syntax: Syntax) -> bool {
    static SCHEME: OnceLock<Regex> = OnceLock::new();
    let lower = path.to_ascii_lowercase();
    let not_a_path = path.trim().is_empty()
        || path.trim() != path
        || lower.starts_with("//")
        || ["${", "{{", "{%", "<?", "{"]
            .iter()
            .any(|t| lower.contains(t))
        || regex(&SCHEME, r"^[a-z][a-z0-9+.\-]*:").is_match(&lower);
    if not_a_path {
        return false;
    }
    match syntax {
        Syntax::Script => {
            path.starts_with("./") || path.starts_with("../") || path.starts_with('/')
        }
        _ => true,
    }
}

fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

/// `to` written from the folder `dir`, with `/`.
fn relative(dir: &Path, to: &Path) -> String {
    let a: Vec<_> = dir.components().collect();
    let b: Vec<_> = to.components().collect();
    let common = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let mut parts: Vec<String> = vec!["..".to_string(); a.len() - common];
    parts.extend(
        b[common..]
            .iter()
            .map(|c| c.as_os_str().to_string_lossy().into_owned()),
    );
    parts.join("/")
}

/// How a written path names its file, to write the new one the same way.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Form {
    /// The extension is left out (`./util` for `util.ts`).
    no_ext: bool,
    /// A Sass partial written without its `_`.
    partial: bool,
    /// A folder's index (`./components` for `components/index.ts`).
    index: bool,
}

const EXACT: Form = Form {
    no_ext: false,
    partial: false,
    index: false,
};

/// Whether a path was a file (`Some(false)`), a folder (`Some(true)`) or
/// nothing before the moves.
pub type OldWorld<'a> = &'a dyn Fn(&Path) -> Option<bool>;

/// The file a written path named before the moves, and how it was written.
fn resolve(base: &Path, syntax: Syntax, old: OldWorld) -> Option<(PathBuf, Form)> {
    let with_ext = |p: &Path, ext: &str| PathBuf::from(format!("{}.{ext}", p.display()));
    match old(base) {
        Some(false) => return Some((base.to_path_buf(), EXACT)),
        Some(true) if syntax == Syntax::Markup => return Some((base.to_path_buf(), EXACT)),
        _ => {}
    }
    let (exts, index_names): (&[&str], &[&str]) = match syntax {
        Syntax::Script => (SCRIPT_EXTS, &["index"]),
        Syntax::Style => (&["scss", "sass", "css", "less"], &["_index", "index"]),
        Syntax::Markup => return None,
    };
    let no_ext = Form {
        no_ext: true,
        ..EXACT
    };
    for ext in exts {
        let file = with_ext(base, ext);
        if old(&file) == Some(false) {
            return Some((file, no_ext));
        }
    }
    if syntax == Syntax::Style {
        let name = base.file_name()?.to_string_lossy().into_owned();
        let partial = base.with_file_name(format!("_{name}"));
        if old(&partial) == Some(false) {
            return Some((
                partial,
                Form {
                    partial: true,
                    ..EXACT
                },
            ));
        }
        for ext in exts {
            let file = with_ext(&partial, ext);
            if old(&file) == Some(false) {
                return Some((
                    file,
                    Form {
                        no_ext: true,
                        partial: true,
                        index: false,
                    },
                ));
            }
        }
    }
    if old(base) == Some(true) {
        for name in index_names {
            for ext in exts {
                let file = base.join(format!("{name}.{ext}"));
                if old(&file) == Some(false) {
                    return Some((
                        file,
                        Form {
                            index: true,
                            ..EXACT
                        },
                    ));
                }
            }
        }
    }
    None
}

/// The new way to write a reference, `None` when it stays as it is.
fn rewrite(
    root: &Path,
    old_file: &Path,
    new_file: &Path,
    r: &Ref,
    renames: &[(PathBuf, PathBuf)],
    old: OldWorld,
) -> Option<String> {
    let at_root = r.path.starts_with('/');
    let written = r.path.trim_start_matches('/');
    let base = if at_root {
        normalize(&root.join(written))
    } else {
        normalize(&old_file.parent()?.join(written))
    };
    let (target, form) = resolve(&base, r.syntax, old)?;
    let moved = moved_to(&target, renames);
    if moved.is_none() && old_file == new_file {
        return None;
    }
    // Code imported by code is the TypeScript server's.
    if crate::fe_moves::moves_code(new_file)
        && crate::fe_moves::moves_code(&target)
        && r.syntax == Syntax::Script
    {
        return None;
    }
    let target_now = moved.unwrap_or_else(|| target.clone());
    let mut written_now = if form.index {
        target_now.parent()?.to_path_buf()
    } else {
        target_now.clone()
    };
    if form.no_ext && !form.index && extension(&target_now) == extension(&target) {
        written_now = written_now.with_extension("");
    }
    if form.partial {
        let name = written_now.file_name()?.to_string_lossy().into_owned();
        if let Some(stripped) = name.strip_prefix('_') {
            written_now = written_now.with_file_name(stripped);
        }
    }
    let mut text = if at_root {
        format!("/{}", relative(root, &written_now))
    } else {
        let rel = relative(new_file.parent()?, &written_now);
        let dotted = r.path.starts_with("./") || r.syntax == Syntax::Script;
        if dotted && !rel.starts_with("../") {
            format!("./{rel}")
        } else if rel.is_empty() {
            ".".to_string()
        } else {
            rel
        }
    };
    if r.path.ends_with('/') && !text.ends_with('/') {
        text.push('/');
    }
    (text != r.path).then_some(text)
}

/// Where a file now at `path` was before the moves.
fn moved_from(path: &Path, renames: &[(PathBuf, PathBuf)]) -> Option<PathBuf> {
    renames.iter().find_map(|(from, to)| {
        let rest = path.strip_prefix(to).ok()?;
        Some(if rest.as_os_str().is_empty() {
            from.clone()
        } else {
            from.join(rest)
        })
    })
}

/// Whether the text can name something that moved (a cheap test before
/// parsing).
fn mentions(text: &str, renames: &[(PathBuf, PathBuf)]) -> bool {
    renames.iter().any(|(from, _)| {
        from.file_stem()
            .map(|s| s.to_string_lossy())
            .is_some_and(|stem| text.contains(stem.trim_start_matches('_')))
    })
}

/// The edits that keep the references of `files` (each at its path now,
/// with its text) right after `renames`; `old` says what existed before.
pub fn edits(
    root: &Path,
    renames: &[(PathBuf, PathBuf)],
    files: &[(PathBuf, String)],
    old: OldWorld,
) -> Value {
    let mut changes = serde_json::Map::new();
    for (path, text) in files {
        let wanted = syntaxes(path);
        if wanted.is_empty() {
            continue;
        }
        let before = moved_from(path, renames);
        if before.is_none() && !mentions(text, renames) {
            continue;
        }
        let old_file = before.unwrap_or_else(|| path.clone());
        let mut doc_edits = Vec::new();
        let mut doc = None;
        for r in refs(text, wanted) {
            let Some(new_text) = rewrite(root, &old_file, path, &r, renames, old) else {
                continue;
            };
            let doc = doc.get_or_insert_with(|| phpide_core::Document::new(text));
            let enc = phpide_core::PositionEncoding::Utf16;
            doc_edits.push(json!({
                "range": phpide_lsp::lsp_range(
                    doc.line_col_encoded(r.start, enc),
                    doc.line_col_encoded(r.end, enc)
                ),
                "newText": new_text
            }));
        }
        if !doc_edits.is_empty() {
            changes.insert(phpide_lsp::path_to_uri(path), Value::Array(doc_edits));
        }
    }
    json!({ "changes": changes })
}

/// What existed before `renames`, from the disk as it is now.
pub fn old_world_on_disk(path: &Path, renames: &[(PathBuf, PathBuf)]) -> Option<bool> {
    let now = moved_to(path, renames).unwrap_or_else(|| path.to_path_buf());
    // Something now inside a moved item's new place was not there before
    // unless it came with the move.
    if moved_to(path, renames).is_none()
        && renames
            .iter()
            .any(|(from, to)| path.starts_with(to) && !path.starts_with(from))
    {
        return None;
    }
    let meta = std::fs::metadata(now).ok()?;
    Some(meta.is_dir())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in files {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
        }
        dir
    }

    /// Applies the edits for `renames` (already done on disk) and returns
    /// the new text of each file.
    fn after(root: &Path, renames: &[(&str, &str)], files: &[&str]) -> Vec<String> {
        let renames: Vec<(PathBuf, PathBuf)> = renames
            .iter()
            .map(|(a, b)| (root.join(a), root.join(b)))
            .collect();
        let texts: Vec<(PathBuf, String)> = files
            .iter()
            .map(|f| (root.join(f), std::fs::read_to_string(root.join(f)).unwrap()))
            .collect();
        let old = |p: &Path| old_world_on_disk(p, &renames);
        let edit = edits(root, &renames, &texts, &old);
        let parsed = phpide_lsp::edits::parse_workspace_edit(&edit).unwrap();
        texts
            .iter()
            .map(|(path, text)| {
                phpide_lsp::edits::apply_to_text(text, &parsed, path).unwrap_or(text.clone())
            })
            .collect()
    }

    #[test]
    fn paths_urls_and_packages_are_told_apart() {
        let text = "@import 'a.css', url(\"b.css?v=1#x\");\n@use 'sass:math';\nbody { background: url(data:image/png;base64,xx) url(//cdn/x.png) url(img/p.png); }";
        let found: Vec<String> = refs(text, &[Syntax::Style])
            .into_iter()
            .map(|r| r.path)
            .collect();
        assert_eq!(found, ["a.css", "b.css", "img/p.png"]);
        let js = "import a from './a';\nimport b from 'react';\nimport './s.css';\nconst c = import(\"../c.js\");\nrequire('/abs');";
        let found: Vec<String> = refs(js, &[Syntax::Script])
            .into_iter()
            .map(|r| r.path)
            .collect();
        assert_eq!(found, ["./a", "./s.css", "../c.js", "/abs"]);
        let html = "<img src=\"a.png\" srcset=\"a.png 1x, b@2x.png 2x\"><a href='https://x.y/'>x</a><a href=\"#top\">t</a><link rel=stylesheet href=s.css>";
        let found: Vec<String> = refs(html, &[Syntax::Markup])
            .into_iter()
            .map(|r| r.path)
            .collect();
        assert_eq!(found, ["a.png", "a.png", "b@2x.png", "s.css"]);
        // Char offsets, not bytes.
        let r = &refs("/* é */ @import 'x.css';", &[Syntax::Style])[0];
        assert_eq!((r.start, r.end), (17, 22));
    }

    #[test]
    fn styles_markup_and_components_follow_a_moved_file() {
        let dir = tree(&[
            ("src/styles/theme.css", "body { background: url(../img/bg.png); }\n"),
            ("src/img/bg.png", "png"),
            ("src/styles/_colors.scss", "$c: red;\n"),
            ("src/app.scss", "@use 'styles/colors';\n@import \"styles/theme.css\";\n"),
            (
                "index.html",
                "<link href=\"src/styles/theme.css\" rel=\"stylesheet\">\n<img src=\"/src/img/bg.png\" srcset=\"src/img/bg.png 2x\">\n",
            ),
            ("src/main.ts", "import './styles/theme.css';\nimport { x } from './x';\n"),
            (
                "src/App.vue",
                "<script setup>\nimport T from './styles/theme.css';\n</script>\n<style>@import './styles/theme.css';</style>\n",
            ),
            ("src/x.ts", "export const x = 1;\n"),
        ]);
        let root = dir.path();
        // Moved, as on disk: theme.css into css/, bg.png renamed.
        std::fs::create_dir_all(root.join("src/css")).unwrap();
        std::fs::rename(
            root.join("src/styles/theme.css"),
            root.join("src/css/theme.css"),
        )
        .unwrap();
        std::fs::rename(root.join("src/img/bg.png"), root.join("src/img/back.png")).unwrap();
        let texts = after(
            root,
            &[
                ("src/styles/theme.css", "src/css/theme.css"),
                ("src/img/bg.png", "src/img/back.png"),
            ],
            &[
                "src/css/theme.css",
                "src/app.scss",
                "index.html",
                "src/main.ts",
                "src/App.vue",
            ],
        );
        assert_eq!(
            texts[0], "body { background: url(../img/back.png); }\n",
            "inside the moved file"
        );
        assert_eq!(
            texts[1],
            "@use 'styles/colors';\n@import \"css/theme.css\";\n"
        );
        assert_eq!(
            texts[2],
            "<link href=\"src/css/theme.css\" rel=\"stylesheet\">\n<img src=\"/src/img/back.png\" srcset=\"src/img/back.png 2x\">\n"
        );
        assert_eq!(
            texts[3],
            "import './css/theme.css';\nimport { x } from './x';\n"
        );
        assert_eq!(
            texts[4],
            "<script setup>\nimport T from './css/theme.css';\n</script>\n<style>@import './css/theme.css';</style>\n"
        );
    }

    #[test]
    fn partials_indexes_and_moved_folders_keep_their_form() {
        let dir = tree(&[
            ("src/app.scss", "@use 'base/colors';\n@forward 'base';\n"),
            ("src/base/_colors.scss", "$c: red;\n"),
            ("src/base/_index.scss", "@forward 'colors';\n"),
            (
                "src/Comp.vue",
                "<script>import { a } from './lib';\nimport B from './B.vue';</script>\n",
            ),
            ("src/lib/index.ts", "export const a = 1;\n"),
            (
                "src/B.vue",
                "<template><img src=\"../logo.svg\"></template>\n",
            ),
            ("logo.svg", "<svg/>"),
        ]);
        let root = dir.path();
        std::fs::create_dir_all(root.join("src/ui")).unwrap();
        std::fs::rename(root.join("src/base"), root.join("src/ui/base")).unwrap();
        std::fs::rename(root.join("src/lib"), root.join("src/ui/lib")).unwrap();
        std::fs::rename(root.join("src/B.vue"), root.join("src/ui/B.vue")).unwrap();
        let texts = after(
            root,
            &[
                ("src/base", "src/ui/base"),
                ("src/lib", "src/ui/lib"),
                ("src/B.vue", "src/ui/B.vue"),
            ],
            &[
                "src/app.scss",
                "src/Comp.vue",
                "src/ui/B.vue",
                "src/ui/base/_index.scss",
            ],
        );
        assert_eq!(texts[0], "@use 'ui/base/colors';\n@forward 'ui/base';\n");
        assert_eq!(
            texts[1],
            "<script>import { a } from './ui/lib';\nimport B from './ui/B.vue';</script>\n"
        );
        assert_eq!(
            texts[2],
            "<template><img src=\"../../logo.svg\"></template>\n"
        );
        assert_eq!(
            texts[3], "@forward 'colors';\n",
            "inside the moved folder: as it was"
        );
    }

    #[test]
    fn code_imported_by_code_is_left_to_the_server() {
        let dir = tree(&[
            ("src/main.ts", "import { x } from './x';\n"),
            ("src/lib/x.ts", ""),
        ]);
        let root = dir.path();
        let texts = after(root, &[("src/x.ts", "src/lib/x.ts")], &["src/main.ts"]);
        assert_eq!(texts[0], "import { x } from './x';\n");
    }
}
