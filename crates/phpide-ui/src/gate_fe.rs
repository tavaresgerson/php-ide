//! Frontend gates: TypeScript/JavaScript, HTML and CSS projects edited,
//! diagnosed and navigated by the real servers — typescript-language-server
//! (TypeScript 6 and older), TypeScript 7's own server, the vscode HTML/CSS
//! servers — with the project's linters (ESLint, Biome) beside them.
//!
//! The servers come from `third_party` (`npm ci --prefix third_party`); a
//! fixture project links its `node_modules` there. Without them a gate
//! skips and says so: skipped is not verified (CONTRIBUTING). With
//! `PHPIDE_REQUIRE_FRONTEND` (CI) or `PHPIDE_REQUIRE_INTEGRATIONS` set, a
//! missing server fails the gate instead.

use std::path::{Path, PathBuf};
use std::time::Duration;

use phpide_lsp::LspStatus;

use crate::app_lsp::ServerRef;
use crate::fe_servers::{FeKind, Formatter};
use crate::routing::{LspOrigin, RequestOperation};

pub(crate) fn third_party() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../third_party/node_modules")
}

pub(crate) fn have(bin: &str) -> bool {
    third_party().join(".bin").join(bin).is_file()
}

/// A server the gate needs is missing: skip and say so, or fail where the
/// servers are required (CI), so a skip never passes for a check.
pub(crate) fn skip(reason: &str) {
    if std::env::var_os("PHPIDE_REQUIRE_FRONTEND").is_some()
        || std::env::var_os("PHPIDE_REQUIRE_INTEGRATIONS").is_some()
    {
        panic!("frontend servers are required: {reason}");
    }
    eprintln!("GATE SKIP: {reason}");
}

/// Writes `files` under a new project whose `node_modules` holds the
/// packages named in `modules` (links into `third_party`, under the name
/// the project imports them by).
pub(crate) fn project(
    files: &[(&str, &str)],
    modules: &[(&str, &str)],
) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("app");
    for (name, text) in files {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    std::fs::create_dir_all(root.join("node_modules/.bin")).unwrap();
    #[cfg(unix)]
    for (name, target) in modules {
        let link = root.join("node_modules").join(name);
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(third_party().join(target), link).unwrap();
    }
    (dir, root)
}

pub(crate) fn pump_app(app: &mut crate::PhpIdeApp) {
    app.poll_lsp();
    app.handle_lsp_refreshes();
    app.poll_code_lenses();
    app.poll_selection_ranges();
    app.poll_hierarchy();
    app.poll_fe();
    app.poll_active_file();
    app.poll_routed_requests();
    app.poll_hints();
    app.poll_completion();
    app.poll_intel();
    app.poll_save_actions();
    app.poll_moves();
}

pub(crate) fn wait_app(
    label: &str,
    timeout: Duration,
    app: &mut crate::PhpIdeApp,
    mut ready: impl FnMut(&mut crate::PhpIdeApp) -> bool,
) {
    let started = std::time::Instant::now();
    while started.elapsed() < timeout {
        pump_app(app);
        if ready(app) {
            return;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    let servers: Vec<String> = app
        .fe
        .iter()
        .map(|s| {
            format!(
                "{} {:?} {:?}",
                s.launch.label,
                s.client.status(),
                s.client.log().last()
            )
        })
        .collect();
    panic!(
        "timeout waiting for {label} (message: {}; servers: {servers:?}; missing: {:?})",
        app.ws.message, app.fe.plan.missing
    );
}

/// Opens the project with its frontend servers and no PHP server.
pub(crate) fn open(root: &Path, files: Vec<PathBuf>) -> crate::PhpIdeApp {
    let mut app = crate::PhpIdeApp::new(root.to_path_buf(), false, files);
    if let Some(lsp) = app.lsp.take() {
        lsp.stop();
    }
    app.lsp_init = None;
    wait_app("the servers", Duration::from_secs(60), &mut app, |app| {
        !app.fe.is_empty() && app.fe.iter().all(|s| s.running())
    });
    app
}

pub(crate) fn text_of(app: &crate::PhpIdeApp, path: &Path) -> String {
    app.ws
        .buffers
        .iter()
        .find(|b| b.path.as_deref() == Some(path))
        .map(|b| b.document.text())
        .unwrap_or_default()
}

pub(crate) fn caret_at(app: &mut crate::PhpIdeApp, path: &Path, needle: &str, offset: usize) {
    app.ws.open_file(path);
    let text = text_of(app, path);
    let byte = text
        .find(needle)
        .unwrap_or_else(|| panic!("{needle} in {text}"));
    app.cursor_char = text[..byte].chars().count() + offset;
    app.editors.set_caret(&mut app.ws, app.cursor_char);
}

fn diagnostics_of<'a>(
    app: &'a crate::PhpIdeApp,
    path: &'a Path,
) -> impl Iterator<Item = &'a phpide_core::Diagnostic> {
    app.ws.diagnostics.iter().filter(move |d| d.path == path)
}

#[test]
fn gate_vite_project_html_css_and_typescript_servers() {
    if !have("typescript-language-server") || !have("vscode-html-language-server") {
        skip("frontend servers missing (npm ci --prefix third_party)");
        return;
    }
    let (_dir, root) = project(
        &[
            (
                "package.json",
                r#"{"name":"vite-demo","scripts":{"dev":"vite"}}"#,
            ),
            (
                "tsconfig.json",
                r#"{"compilerOptions":{"strict":true,"target":"ES2020","module":"ESNext"}}"#,
            ),
            (
                "index.html",
                "<!doctype html>\n<html><body>\n  <div>oi\n</body></html>\n",
            ),
            (
                "src/math.ts",
                "export function soma(a: number, b: number): number {\n  return a + b;\n}\n",
            ),
            (
                "src/main.ts",
                "import { soma } from './math';\nconst total: number = soma(1, 'x');\n",
            ),
            (
                "src/style.css",
                "body { color: #ff8800; background: rgb(0, 0, 0); }\n",
            ),
        ],
        &[("typescript", "typescript")],
    );
    // FE-001-04: node_modules is not part of the project tree.
    let entries = phpide_core::scan(&root);
    assert!(!entries.iter().any(|e| e.path.ends_with("node_modules")));

    let main = root.join("src/main.ts");
    let css = root.join("src/style.css");
    let mut app = open(
        &root,
        vec![main.clone(), css.clone(), root.join("index.html")],
    );
    let ts = app
        .fe
        .for_origin(LspOrigin::TypeScript)
        .expect("TypeScript");
    assert_eq!(ts.launch.label, "TypeScript 5.9.3", "{:?}", ts.launch);
    assert!(app.fe.for_origin(LspOrigin::Css).is_some());
    assert!(app.fe.for_origin(LspOrigin::Html).is_some());

    // The type error of main.ts, published by typescript-language-server.
    wait_app("the type error", Duration::from_secs(30), &mut app, |app| {
        diagnostics_of(app, &main).any(|d| d.message.contains("not assignable"))
    });

    // CSS colors (FE-001-03): the server's documentColor.
    let rx = app.fe.for_origin(LspOrigin::Css).unwrap().client.request(
        "textDocument/documentColor",
        serde_json::json!({ "textDocument": { "uri": phpide_lsp::path_to_uri(&css) } }),
    );
    let colors = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(
        colors.as_array().map(Vec::len).unwrap_or(0) >= 2,
        "{colors}"
    );
}

#[test]
fn gate_typescript_language_server_completion_navigation_and_hints() {
    if !have("typescript-language-server") {
        skip("typescript-language-server missing");
        return;
    }
    let (_dir, root) = project(
        &[
            ("package.json", r#"{"name":"routing-gate"}"#),
            (
                "tsconfig.json",
                r#"{"compilerOptions":{"strict":true,"target":"ES2020","module":"ESNext"}}"#,
            ),
            (
                "math.ts",
                "export function soma(a: number, b: number): number { return a + b; }\n",
            ),
            (
                "main.ts",
                "import { soma } from './math';\nconst total: number = soma(1, 2);\n",
            ),
        ],
        &[("typescript", "typescript")],
    );
    let (main, math) = (root.join("main.ts"), root.join("math.ts"));
    let mut app = open(&root, vec![main.clone()]);

    // `import { s|oma }`: tsserver answers the first requests before it
    // has loaded the project, so the request is repeated until `soma` is
    // offered, as typing would.
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        app.cursor_char = 10;
        app.trigger_completion();
        assert_eq!(app.completion.origin, LspOrigin::TypeScript);
        wait_app("completion", Duration::from_secs(15), &mut app, |app| {
            !app.completion.loading()
        });
        if app
            .completion
            .visible()
            .iter()
            .any(|item| item.label == "soma")
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "completion offers soma"
        );
        app.close_completion();
        std::thread::sleep(Duration::from_millis(250));
    }
    app.close_completion();

    // An edit and a request in the same frame: the edit reaches the
    // server first.
    let end = {
        let buffer = app.ws.active_buffer_mut().unwrap();
        let end = buffer.document.len_chars();
        buffer.insert(end, "soma.");
        buffer.document.len_chars()
    };
    app.cursor_char = end;
    app.trigger_completion();
    wait_app(
        "completion after an edit",
        Duration::from_secs(15),
        &mut app,
        |app| !app.completion.loading(),
    );
    let labels: Vec<String> = app
        .completion
        .visible()
        .iter()
        .map(|item| item.label.clone())
        .collect();
    assert!(labels.iter().any(|label| label == "bind"), "{labels:?}");
    app.close_completion();

    caret_at(&mut app, &main, "./math", 3);
    app.request_definition();
    assert!(app
        .pending_requests
        .has_operation(RequestOperation::Definition));
    wait_app("definition", Duration::from_secs(15), &mut app, |app| {
        app.ws.active_buffer().and_then(|b| b.path.as_deref()) == Some(math.as_path())
    });

    caret_at(&mut app, &main, "total", 0);
    app.request_type_definition();
    wait_app("typeDefinition", Duration::from_secs(15), &mut app, |app| {
        !app.pending_requests
            .has_operation(RequestOperation::TypeDefinition)
    });
    let revision = app.ws.active_buffer().unwrap().document.revision();
    wait_app("hints", Duration::from_secs(15), &mut app, |app| {
        app.hints_path.as_deref() == Some(main.as_path())
            && app.hints.current == Some(crate::hints::Revision(revision))
    });

    // A stale answer does not navigate.
    app.request_definition();
    app.ws
        .active_buffer_mut()
        .unwrap()
        .insert(0, "// local edit\n");
    std::thread::sleep(Duration::from_millis(200));
    pump_app(&mut app);
    assert_eq!(
        app.ws.active_buffer().and_then(|b| b.path.as_deref()),
        Some(main.as_path()),
        "a stale definition must not navigate"
    );
}

/// TypeScript 7's own server, and every feature of the list.
#[test]
fn gate_typescript_7_every_feature() {
    if !third_party().join("typescript7/package.json").is_file() {
        skip("TypeScript 7 missing (npm ci --prefix third_party)");
        return;
    }
    let (_dir, root) = project(
        &[
            ("package.json", r#"{"name":"ts7","type":"module"}"#),
            (
                "tsconfig.json",
                r#"{"compilerOptions":{"strict":true,"target":"es2022","module":"esnext","moduleResolution":"bundler","jsx":"react-jsx","noEmit":true}}"#,
            ),
            (
                "src/math.ts",
                "/** Adds two numbers. */\nexport function soma(left: number, right: number): number {\n  return left + right;\n}\n\nexport function dobro(n: number): number {\n  return soma(n, n);\n}\n",
            ),
            (
                "src/main.ts",
                "import { dobro } from './math';\nimport { soma } from './math';\nconst total: number = soma(1, 'x');\nconsole.log(total, dobro(2));\n",
            ),
            ("src/view.tsx", "export const View = () => <div>hi</div>;\n"),
            ("src/fmt.ts", "export const a = 1\n"),
        ],
        &[("typescript", "typescript7"), ("@typescript", "@typescript")],
    );
    let main = root.join("src/main.ts");
    let math = root.join("src/math.ts");
    let mut app = open(&root, vec![math.clone(), main.clone()]);
    let ts = app
        .fe
        .for_origin(LspOrigin::TypeScript)
        .expect("TypeScript 7");
    assert!(
        ts.launch.label.starts_with("TypeScript 7"),
        "{:?}",
        ts.launch
    );
    assert_eq!(ts.launch.args, ["--lsp", "--stdio"]);

    // Diagnostics: TypeScript 7 only answers when asked (pull).
    wait_app(
        "the pulled type error",
        Duration::from_secs(30),
        &mut app,
        |app| diagnostics_of(app, &main).any(|d| d.message.contains("not assignable")),
    );

    // Structure, semantic highlighting, folding, code lenses.
    wait_app("the structure", Duration::from_secs(15), &mut app, |app| {
        app.ws.outline.iter().any(|e| e.name == "total")
    });
    wait_app(
        "semantic tokens",
        Duration::from_secs(15),
        &mut app,
        |app| {
            app.semantic
                .as_ref()
                .is_some_and(|(p, _, tokens, _)| *p == main && !tokens.is_empty())
        },
    );
    caret_at(&mut app, &math, "soma", 0);
    wait_app("folding", Duration::from_secs(15), &mut app, |app| {
        app.folding_revision
            .as_ref()
            .is_some_and(|(p, _)| *p == math)
    });
    {
        let buf = app.ws.active_buffer().unwrap();
        let structure = app
            .editors
            .syntax(buf)
            .structure(&buf.document)
            .expect("folds");
        assert!(
            structure.folds.iter().any(|f| f.start_line0 == 1),
            "{:?}",
            structure.folds
        );
    }
    // The lines in view, as the editor draws them: lenses are resolved
    // near the view only.
    app.editors.visible = Some((math.clone(), 0, 40));
    wait_app("code lenses", Duration::from_secs(15), &mut app, |app| {
        app.code_lens
            .current
            .as_ref()
            .is_some_and(|(p, _, lenses)| {
                *p == math && lenses.iter().any(|l| l.title.contains("reference"))
            })
    });

    // Quick Documentation and Parameter Info.
    app.quick_documentation();
    wait_app("hover", Duration::from_secs(15), &mut app, |app| {
        app.intel
            .hover
            .shown
            .as_ref()
            .and_then(|s| s.text.as_ref())
            .is_some_and(|t| t.contains("Adds two numbers"))
    });
    app.intel.hover.shown = None;
    caret_at(&mut app, &main, "soma(1", 5);
    app.start_signature_help(None, false);
    wait_app("parameter info", Duration::from_secs(15), &mut app, |app| {
        app.intel.signature.help.is_some()
    });

    // Alt+Enter: quick fixes and the source actions.
    app.show_context_actions();
    wait_app(
        "context actions",
        Duration::from_secs(15),
        &mut app,
        |app| {
            app.intel.actions.as_ref().is_some_and(|a| {
                a.items.iter().any(|(_, action)| {
                    action["kind"]
                        .as_str()
                        .is_some_and(|k| k.starts_with("source.organizeImports"))
                })
            })
        },
    );
    app.intel.actions = None;

    // Optimize Imports joins the two imports of './math'.
    app.optimize_imports();
    wait_app(
        "optimize imports",
        Duration::from_secs(15),
        &mut app,
        |app| text_of(app, &main).matches("from './math'").count() == 1,
    );

    // Go to Source Definition.
    caret_at(&mut app, &main, "dobro", 0);
    app.request_source_definition();
    wait_app(
        "source definition",
        Duration::from_secs(15),
        &mut app,
        |app| app.ws.active_buffer().and_then(|b| b.path.as_deref()) == Some(math.as_path()),
    );

    // Call Hierarchy: soma is called by dobro.
    caret_at(&mut app, &math, "soma", 0);
    app.request_hierarchy(crate::hierarchy::HierarchyKind::Call);
    wait_app("call hierarchy", Duration::from_secs(15), &mut app, |app| {
        app.hierarchy.nodes.len() >= 2
    });

    // Extend Selection.
    caret_at(&mut app, &math, "left + right", 1);
    app.select_range(true);
    wait_app(
        "selection ranges",
        Duration::from_secs(15),
        &mut app,
        |app| app.selection_ranges_cached(),
    );

    // Rename soma → add: every use, in both files.
    caret_at(&mut app, &math, "soma", 0);
    app.rename_symbol();
    wait_app(
        "rename prepared",
        Duration::from_secs(15),
        &mut app,
        |app| app.rename_ready("add"),
    );
    app.submit_rename();
    wait_app("rename", Duration::from_secs(15), &mut app, |app| {
        app.intel.rename.is_none()
    });
    assert!(
        text_of(&app, &math).contains("function add("),
        "{}",
        text_of(&app, &math)
    );
    assert!(
        text_of(&app, &main).contains("add(1"),
        "{}",
        text_of(&app, &main)
    );

    // Format on type: `;` formats the statement.
    let fmt = root.join("src/fmt.ts");
    app.ws.open_file(&fmt);
    app.settings.js_format_on_type = true;
    let end = {
        let buffer = app.ws.active_buffer_mut().unwrap();
        buffer.insert(buffer.document.len_chars(), "let   b  =  2;");
        buffer.document.len_chars()
    };
    app.cursor_char = end;
    app.editors.set_caret(&mut app.ws, end);
    app.on_typed(";");
    wait_app("format on type", Duration::from_secs(15), &mut app, |app| {
        text_of(app, &fmt).contains("let b = 2;")
    });

    // JSX: the closing tag follows the opening one.
    let view = root.join("src/view.tsx");
    caret_at(&mut app, &view, "<div>", 2);
    wait_app("linked ranges", Duration::from_secs(15), &mut app, |app| {
        app.linked_ranges() == 2
    });
    app.cursor_char = app.editors.type_text(&mut app.ws, "x");
    assert!(
        text_of(&app, &view).contains("<dxiv>hi</dxiv>"),
        "{}",
        text_of(&app, &view)
    );

    // Moving math.ts updates the import of main.ts (in the background,
    // after the move; more in gate_fe_edit).
    let moved = root.join("src/lib/math.ts");
    std::fs::create_dir_all(moved.parent().unwrap()).unwrap();
    app.ws.open_file(&main);
    std::fs::rename(&math, &moved).unwrap();
    app.on_path_moved(&math, &moved);
    app.update_imports_after_move(vec![(math.clone(), moved.clone())]);
    wait_app(
        "the moved import",
        Duration::from_secs(15),
        &mut app,
        |app| text_of(app, &main).contains("'./lib/math'"),
    );
}

/// ESLint and Biome beside TypeScript: every server's problems are shown
/// together, each one's fixes are offered, and Biome formats.
#[test]
fn gate_linters_and_formatter_with_typescript() {
    if !have("vscode-eslint-language-server")
        || !have("biome")
        || !third_party().join("eslint/package.json").is_file()
    {
        skip("ESLint or Biome missing (npm ci --prefix third_party)");
        return;
    }
    let (_dir, root) = project(
        &[
            ("package.json", r#"{"name":"lint","type":"module"}"#),
            (
                "eslint.config.mjs",
                "export default [{ rules: { \"prefer-const\": \"error\" } }];\n",
            ),
            (
                "biome.json",
                r#"{ "formatter": { "indentStyle": "space", "indentWidth": 2 }, "linter": { "enabled": true } }"#,
            ),
            // JavaScript checked by TypeScript (`@ts-check`), linted by
            // ESLint (flat configs lint .js by default) and Biome.
            (
                "src/a.js",
                "// @ts-check\n/** @type {number} */\nlet x = 'one';\nexport { x };\n",
            ),
        ],
        &[
            ("typescript", "typescript"),
            ("eslint", "eslint"),
            ("@biomejs", "@biomejs"),
        ],
    );
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        third_party().join(".bin/biome"),
        root.join("node_modules/.bin/biome"),
    )
    .unwrap();
    let file = root.join("src/a.js");
    let mut app = open(&root, vec![file.clone()]);
    let kinds: Vec<FeKind> = app.fe.iter().map(|s| s.kind).collect();
    assert!(
        kinds.contains(&FeKind::Eslint) && kinds.contains(&FeKind::Biome),
        "{kinds:?}"
    );
    assert_eq!(app.fe.plan.formatter, Formatter::Tool(FeKind::Biome));

    // TypeScript's error and ESLint's: one does not erase the other.
    wait_app(
        "both servers' problems",
        Duration::from_secs(40),
        &mut app,
        |app| {
            let all: Vec<&phpide_core::Diagnostic> = diagnostics_of(app, &file).collect();
            all.iter().any(|d| d.message.contains("not assignable"))
                && all.iter().any(|d| d.source == "eslint")
        },
    );

    // Alt+Enter on `let x`: ESLint's fix is among the actions.
    caret_at(&mut app, &file, "x =", 0);
    app.show_context_actions();
    wait_app("ESLint's fix", Duration::from_secs(15), &mut app, |app| {
        app.intel.actions.as_ref().is_some_and(|a| {
            a.items
                .iter()
                .any(|(server, _)| *server == ServerRef::Fe(FeKind::Eslint))
        })
    });
    app.intel.actions = None;

    // Reformat Code goes to Biome.
    app.ws
        .active_buffer_mut()
        .unwrap()
        .insert(0, "const   y=1\n");
    app.reformat_code();
    wait_app(
        "Biome's formatting",
        Duration::from_secs(15),
        &mut app,
        |app| app.intel.formatting.is_none() && text_of(app, &file).starts_with("const y = 1;"),
    );

    // Actions on save: ESLint fixes `let` → `const`, then the file is saved.
    app.settings.js_save_fix_all = true;
    app.save_command();
    wait_app("the save", Duration::from_secs(20), &mut app, |_| {
        std::fs::read_to_string(&file).unwrap().contains("const x")
    });
    assert!(app
        .fe
        .iter()
        .all(|s| matches!(s.client.status(), LspStatus::Running(_))));
}

/// A project formatted by Prettier, without Prettier installed, is not
/// formatted another way (that would fight its formatting): the IDE says
/// so and offers to add Prettier (installed, it formats: `gate_fe_format`).
#[test]
fn gate_prettier_projects_without_prettier_are_not_reformatted() {
    if !have("typescript-language-server") {
        skip("typescript-language-server missing");
        return;
    }
    let (_dir, root) = project(
        &[
            ("package.json", r#"{"name":"p","prettier":{"semi":false}}"#),
            ("a.ts", "const   a=1\n"),
        ],
        &[("typescript", "typescript")],
    );
    let file = root.join("a.ts");
    let mut app = open(&root, vec![file.clone()]);
    assert_eq!(app.fe.plan.formatter, Formatter::Prettier);
    assert!(app
        .fe
        .plan
        .installs()
        .contains(&crate::fe_install::Install::Project("prettier")));
    app.reformat_code();
    assert!(
        app.ws
            .message
            .contains("Prettier is configured but not installed"),
        "{}",
        app.ws.message
    );
    assert!(app.intel.formatting.is_none());
    assert_eq!(text_of(&app, &file), "const   a=1\n");
}

#[test]
fn gate_php_and_typescript_requests_stay_on_their_clients() {
    if !have("typescript-language-server") || !have("intelephense") {
        skip("intelephense or typescript-language-server missing");
        return;
    }
    let (_dir, root) = project(
        &[
            ("tsconfig.json", r#"{"compilerOptions":{"strict":true}}"#),
            (
                "math.ts",
                "export function soma(a: number, b: number): number { return a + b; }\n",
            ),
            ("main.ts", "import { soma } from './math';\nconst total: number = soma(1, 2);\n"),
            (
                "a.php",
                "<?php\nclass Greeter { public function greet(): void {} }\n$g = new Greeter();\n$g->greet();\n",
            ),
        ],
        &[("typescript", "typescript")],
    );
    #[cfg(unix)]
    std::os::unix::fs::symlink(third_party().join(".."), root.join("third_party")).unwrap();
    let (main, math, php) = (
        root.join("main.ts"),
        root.join("math.ts"),
        root.join("a.php"),
    );
    let mut app = crate::PhpIdeApp::new(root, false, vec![main.clone(), php.clone()]);
    wait_app("both servers", Duration::from_secs(40), &mut app, |app| {
        app.lsp
            .as_ref()
            .is_some_and(|client| matches!(client.status(), LspStatus::Running(_)))
            && app
                .fe
                .for_origin(LspOrigin::TypeScript)
                .is_some_and(|s| s.running())
    });

    app.ws.open_file_ex(&main, false);
    app.ws.active_buffer_mut().unwrap().preview = false;
    pump_app(&mut app);
    caret_at(&mut app, &main, "./math", 3);
    app.request_definition();
    app.ws.open_file_ex(&php, false);
    app.ws.active_buffer_mut().unwrap().preview = false;
    pump_app(&mut app);
    app.cursor_char = std::fs::read_to_string(&php)
        .unwrap()
        .rfind("greet")
        .unwrap();
    app.request_definition();
    assert!(
        app.pending_requests.len() >= 2,
        "PHP and TS pending together"
    );
    wait_app(
        "both definitions",
        Duration::from_secs(20),
        &mut app,
        |app| {
            !app.pending_requests
                .has_operation(RequestOperation::Definition)
        },
    );
    let open: Vec<_> = app.ws.buffers.iter().map(|b| b.path.clone()).collect();
    assert!(open.contains(&Some(math)), "TS answer: {open:?}");
    assert!(open.contains(&Some(php)), "PHP answer: {open:?}");
}

/// Review images: a TypeScript 7 file with its problems and the status bar
/// item, the Services tool window and the JavaScript and TypeScript
/// settings, in the three themes (`target/snapshots/frontend-*.png`).
#[test]
#[ignore = "writes review images"]
fn frontend_screenshots() {
    use crate::design::{install, snapshot, Density, Theme, ThemeId};
    use crate::toolwindows::ToolWindow;
    use eframe::egui;
    use egui_kittest::Harness;

    if !third_party().join("typescript7/package.json").is_file() || !have("biome") {
        eprintln!("SKIP: TypeScript 7 or Biome missing");
        return;
    }
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/snapshots");
    std::fs::create_dir_all(&out).unwrap();
    let shoot = |h: &mut Harness<'static, crate::PhpIdeApp>, name: &str| {
        for (theme, label) in [
            (ThemeId::Dark, "dark"),
            (ThemeId::Light, "light"),
            (ThemeId::HighContrast, "high-contrast"),
        ] {
            let ctx = h.ctx.clone();
            install(&ctx, Theme::new(theme, Density::Comfortable));
            h.state_mut().editors.clear_layouts();
            let image = snapshot::render(&ctx, egui::vec2(1280.0, 800.0), 12, |ui| {
                h.state_mut().frame_ui(ui)
            });
            image.write_png(&out.join(format!("frontend-{name}-{label}.png")));
        }
        install(&h.ctx, Theme::default());
        h.state_mut().editors.clear_layouts();
    };
    let (_dir, root) = project(
        &[
            ("package.json", r#"{"name":"shop","type":"module"}"#),
            ("biome.json", r#"{ "linter": { "enabled": true } }"#),
            (
                "tsconfig.json",
                r#"{"compilerOptions":{"strict":true,"target":"es2022","module":"esnext","moduleResolution":"bundler","noEmit":true}}"#,
            ),
            (
                "src/cart.ts",
                "/** A line of the cart. */\nexport interface Line {\n  sku: string;\n  quantity: number;\n  price: number;\n}\n\n/** Total of the cart, in cents. */\nexport function total(lines: Line[]): number {\n  let sum = 0;\n  for (const line of lines) {\n    sum += line.quantity * line.price;\n  }\n  return sum;\n}\n\nexport const empty: number = total([{ sku: 'A1', quantity: 1, price: '9' }]);\n",
            ),
        ],
        &[
            ("typescript", "typescript7"),
            ("@typescript", "@typescript"),
            ("@biomejs", "@biomejs"),
        ],
    );
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        third_party().join(".bin/biome"),
        root.join("node_modules/.bin/biome"),
    )
    .unwrap();
    let file = root.join("src/cart.ts");
    let mut h = crate::ui_tests::harness(&root, vec![file.clone()]);
    crate::ui_tests::step_until(&mut h, "the problems", |h| {
        h.state()
            .ws
            .diagnostics
            .iter()
            .any(|d| d.path == file && d.message.contains("not assignable"))
    });
    crate::ui_tests::step_until(&mut h, "the code lenses", |h| {
        h.state().code_lens.current.is_some()
    });
    h.run_steps(10);
    shoot(&mut h, "editor");

    h.state_mut().tw.set_visible(ToolWindow::Services, true);
    h.run_steps(5);
    shoot(&mut h, "services");
    h.state_mut().tw.set_visible(ToolWindow::Services, false);

    h.state_mut()
        .settings_dialog
        .open(crate::settings_dialog::SettingsPage::JavaScript);
    h.run_steps(5);
    shoot(&mut h, "settings");
}
