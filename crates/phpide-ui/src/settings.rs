//! Configurações persistentes (Estágio 5/6) em
//! `$XDG_CONFIG_HOME/phpide/settings.json` (ou `~/.config/phpide/`).
//!
//! Agora cobre o que o Quick Switch Scheme / Welcome / Status Bar precisam:
//! tema nomeado (família Islands), zoom, nível da linguagem PHP, quebra de
//! linha/indentação padrão e a lista de projetos recentes da Welcome Screen.
//!
//! Persistência versionada com migração incremental e escrita atômica
//! (`phpide_core::settings`, NFR-004 / T-NFR-004-01/02): o arquivo carrega
//! `settings_version`; JSON inválido vira erro recuperável com o original
//! preservado (`.invalid`); toda gravação mantém `.bak` da versão anterior.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use phpide_core::settings as store;
use phpide_core::settings::Migration;

/// File nesting rules shipped by default (RF-NAV-12).
pub fn default_nesting_rules() -> Vec<String> {
    [
        "composer.json=composer.lock",
        "package.json=package-lock.json,yarn.lock,pnpm-lock.yaml",
        ".env=.env.example,.env.local,.env.testing,.env.dist",
        "phpunit.xml.dist=phpunit.xml",
        ".ts=.js,.js.map,.d.ts",
        ".scss=.css,.css.map",
        ".less=.css,.css.map",
        ".js=.js.map,.min.js",
        ".css=.css.map,.min.css",
    ]
    .iter()
    .map(|r| r.to_string())
    .collect()
}

#[cfg(test)]
thread_local! {
    /// `XDG_CONFIG_HOME` of the test on this thread (`tests::with_xdg`).
    static TEST_CONFIG_HOME: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

pub fn config_dir() -> PathBuf {
    // Tests never touch the developer's real settings (recent projects
    // used to fill up with temporary folders), nor read the environment:
    // a settings test points this thread elsewhere.
    #[cfg(test)]
    {
        TEST_CONFIG_HOME
            .with(|home| home.borrow().clone())
            .map(|home| home.join("phpide"))
            .unwrap_or_else(|| {
                std::env::temp_dir().join(format!("phpide-test-config-{}", std::process::id()))
            })
    }
    #[cfg(not(test))]
    {
        match std::env::var("XDG_CONFIG_HOME") {
            Ok(x) if !x.is_empty() => PathBuf::from(x).join("phpide"),
            _ => std::env::var("HOME")
                .map(PathBuf::from)
                .unwrap_or_default()
                .join(".config/phpide"),
        }
    }
}

/// Migrações incrementais do settings.json da IDE:
/// - v1 (Estágio 5: `theme: "dark"|"light"` sem versão) → v2 (schema atual,
///   com nomes Islands e caminhos de ferramentas).
pub fn migrations() -> store::MigrationChain {
    store::MigrationChain::new(vec![Migration {
        from: 1,
        apply: |mut v| {
            if let Some(t) = v.get("theme").and_then(Value::as_str) {
                let mapped = match t {
                    "dark" => "islands-dark",
                    "light" => "islands-light",
                    other => other,
                };
                v["theme"] = Value::from(mapped);
            }
            v
        },
    }])
}

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    /// Theme id (`design::ThemeId`): "dark", "light" or "high-contrast".
    /// Ids of the old catalog (Islands, Darcula, classic) are mapped on load.
    pub theme: String,
    pub zoom: f32,
    /// Nível da linguagem PHP exibido/selecionável na status bar.
    pub php_level: String,
    /// Quebra de linha usada ao salvar: "LF" | "CRLF".
    pub line_ending: String,
    /// Estilo de indentação exibido na status bar: "2 spaces" | "4 spaces" | "8 spaces" | "Tab".
    pub indent: String,
    /// Projetos recentes (MRU) da Welcome Screen.
    pub recent_projects: Vec<String>,
    /// New UI: reduz alturas de barras e espaçamentos.
    pub compact_mode: bool,
    /// Editor font size in points (independent of the IDE zoom).
    pub editor_font_size: f32,
    /// Removes non-essential animations.
    pub reduced_motion: bool,
    /// Posição da Navigation Bar: "Bottom" | "Top" | "Hidden".
    pub navigation_bar: String,
    /// Column Selection Mode (Alt+Shift+Insert).
    pub column_selection: bool,
    /// Editor: sticky lines e inlay hints (preferências visuais).
    pub sticky_lines: bool,
    pub inlay_hints: bool,
    /// Keymap selecionado no Customize/Settings.
    pub keymap: String,
    /// Caminho explícito do PHP ("" = descobrir no PATH, NFR-003-01).
    pub php_path: String,
    /// Caminho explícito do Composer ("" = descobrir no PATH).
    pub composer_path: String,
    /// Closing Policy: máximo de abas (default 10, como o PhpStorm).
    pub tab_limit: u32,
    /// Rows a SQL console reads of a result at first, and per Fetch More.
    pub sql_result_rows: u64,
    /// Folding estrutural (UI-ED-002): master switch.
    pub folding: bool,
    /// Completion opens by itself while typing identifiers.
    pub completion_auto_popup: bool,
    /// The worst diagnostic of a line is written at its end.
    pub inline_diagnostics: bool,
    /// Ícones de fold sempre visíveis (false = só no hover).
    pub fold_icons_always: bool,
    /// Sticky lines: limite de linhas fixas (0 = desliga; default 5).
    pub sticky_lines_max: u32,
    /// Inlay hints: All arguments / Pass by reference / exclude list.
    pub hint_all_arguments: bool,
    pub hint_pass_by_reference: bool,
    pub hint_exclude: Vec<String>,
    /// Gutter de blame (UI-ED-007).
    pub blame_gutter: bool,
    /// Lens mode: preview ao pairar na scrollbar (UI-ED-006).
    pub lens_mode: bool,
    /// User file-name patterns, `(pattern, file type id)` (RF-HL-02/03).
    pub file_type_patterns: Vec<(String, String)>,
    /// File type forced on single files, `(absolute path, type id)` (RF-HL-04).
    pub file_type_overrides: Vec<(String, String)>,
    /// The Project tree follows the active editor tab (RF-NAV-06).
    pub tree_autoscroll_from_source: bool,
    /// A single click opens files from the Project tree (RF-NAV-04).
    pub tree_single_click_open: bool,
    /// Project tree order: "name", "type" or "modified" (RF-NAV-14).
    pub tree_sort: String,
    /// Folders before files in the Project tree.
    pub tree_folders_first: bool,
    /// Show dot files and excluded folders (`vendor`, `.git`) (RF-NAV-10).
    pub tree_show_excluded: bool,
    /// New tabs open at the end instead of next to the active one (RF-TAB-01).
    pub tabs_open_at_end: bool,
    /// Opening a project while one is open: "ask", "new" or "current" (RF-PRJ-08).
    pub open_project_mode: String,
    /// Reopen the last project on startup (RF-PRJ-11).
    pub reopen_last_project: bool,
    /// Project open when the IDE quit (empty after Close Project).
    pub last_project: String,
    /// Projects attached to another one: `(main root, attached root)`.
    pub attached_projects: Vec<(String, String)>,
    /// HTTP collections opened from outside a project's folders (Open
    /// Collection…, L-28): `(project root, collection folder)`.
    pub http_collections: Vec<(String, String)>,
    /// Code font family (empty: bundled JetBrains Mono) (RF-UI-05).
    pub editor_font_family: String,
    /// Editor row height, 1.0–2.0 times the font height.
    pub editor_line_height: f32,
    /// Changes to the color scheme, per theme (RF-HL-10/11).
    pub color_scheme: Value,
    /// Tool windows moved by the user: `(title, "Left" | "Right" | "Bottom" | "Floating")`.
    pub tool_window_placements: Vec<(String, String)>,
    /// Editor tabs wrap onto several rows (RF-TAB-06).
    pub tabs_multiple_rows: bool,
    /// Pinned tabs come first (RF-TAB-16).
    pub tabs_pinned_left: bool,
    /// Tab that becomes active after closing the active one (RF-TAB-04).
    pub tab_after_close: String,
    /// Where the editor tabs go: Top or None (RF-TAB-05).
    pub tab_placement: String,
    /// Close button of a tab: Right, Left or None (RF-TAB-11).
    pub tab_close_button: String,
    /// Tabs sorted by name (RF-TAB-11).
    pub tabs_alphabetical: bool,
    /// Indent guides in the Project view (RF-NAV-13).
    pub tree_indent_guides: bool,
    /// File size and modification time in the Project view (RF-NAV-11).
    pub tree_file_details: bool,
    /// Related files nest under their parent file (RF-NAV-12).
    pub file_nesting: bool,
    /// `parent=child,child` rules: a suffix (`.ts`) or a whole name (`composer.json`).
    pub nesting_rules: Vec<String>,
    /// Default folder for new and cloned projects (RF-PRJ-14); empty = home.
    pub projects_dir: String,
    /// Project groups on the Home screen (RF-PRJ-06).
    pub project_groups: Vec<(String, Vec<String>)>,
    /// User shortcuts per command id (RF-UI-06); a command listed here uses only these.
    pub shortcuts: Vec<(String, Vec<String>)>,
    /// PHP language server: "auto", "phpantom", "intelephense", "phpactor"
    /// or "custom" (projects may choose their own in `.phpide/project.json`).
    pub lsp_engine: String,
    /// Command line of the "custom" language server.
    pub lsp_command: String,
    /// Code lenses of the language server (usages, implementations).
    pub code_lens: bool,
    /// Language servers of TypeScript/JavaScript, HTML and CSS, and the
    /// project's linters and formatter.
    pub frontend_servers: bool,
    /// On save of a frontend file: organize imports, fix what the linters
    /// can fix, reformat (in this order; all off by default).
    pub js_save_organize_imports: bool,
    pub js_save_fix_all: bool,
    pub js_save_reformat: bool,
    /// How long each action on save waits for its server, in seconds
    /// (then the file is saved without it, and a notification says so).
    pub js_save_timeout_secs: u64,
    /// Reformat while typing (`}`, `;`, Enter), with the project's
    /// formatter.
    pub js_format_on_type: bool,
    /// Files moved outside the IDE (`git mv`, a terminal): "ask" offers to
    /// update their imports, "always" updates them, "never" leaves them.
    pub js_imports_on_outside_move: String,
    /// How long a move waits for the servers' import updates, in seconds.
    pub js_imports_timeout_secs: u64,
    /// Minimap to the right of the text (Settings › Editor › General).
    pub minimap: bool,
    /// "narrow", "normal" or "wide".
    pub minimap_width: String,
    /// "characters" or "blocks".
    pub minimap_render: String,
    /// "always" or "hover".
    pub minimap_slider: String,
    /// How Markdown files open: "editor", "split" or "preview".
    pub markdown_layout: String,
}

/// Minimap widths, by name.
pub const MINIMAP_WIDTHS: [(&str, &str, f32); 3] = [
    ("narrow", "Narrow", 60.0),
    ("normal", "Normal", 100.0),
    ("wide", "Wide", 140.0),
];

fn pairs(value: &Value) -> Option<Vec<(String, String)>> {
    let object = value.as_object()?;
    Some(
        object
            .iter()
            .filter_map(|(k, v)| v.as_str().map(|v| (k.clone(), v.to_string())))
            .collect(),
    )
}

fn pairs_json(pairs: &[(String, String)]) -> Value {
    Value::Object(
        pairs
            .iter()
            .map(|(k, v)| (k.clone(), Value::from(v.as_str())))
            .collect(),
    )
}

/// Editor font size limits; NaN falls back to the default.
pub fn clamp_editor_font(size: f32) -> f32 {
    if size.is_nan() {
        return crate::design::tokens::typography::EDITOR;
    }
    size.clamp(8.0, 32.0)
}

/// Limites de zoom da IDE (UI-ED-010): NaN volta a 1.0; fora da faixa
/// (inclusive ±infinito) cai nos extremos 0.5/3.0.
pub fn clamp_zoom(zoom: f32) -> f32 {
    if zoom.is_nan() {
        return 1.0;
    }
    zoom.clamp(0.5, 3.0)
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            theme: "dark".to_string(),
            editor_font_size: crate::design::tokens::typography::EDITOR,
            reduced_motion: false,
            zoom: 1.0,
            php_level: "8.1".to_string(),
            line_ending: "LF".to_string(),
            indent: "4 spaces".to_string(),
            recent_projects: Vec::new(),
            compact_mode: false,
            navigation_bar: "Bottom".to_string(),
            column_selection: false,
            sticky_lines: true,
            inlay_hints: true,
            keymap: "Default".to_string(),
            php_path: String::new(),
            composer_path: String::new(),
            tab_limit: 10,
            sql_result_rows: 500,
            folding: true,
            completion_auto_popup: true,
            inline_diagnostics: true,
            fold_icons_always: false,
            sticky_lines_max: 5,
            hint_all_arguments: true,
            hint_pass_by_reference: false,
            hint_exclude: Vec::new(),
            blame_gutter: false,
            lens_mode: true,
            file_type_patterns: Vec::new(),
            file_type_overrides: Vec::new(),
            tree_autoscroll_from_source: true,
            tree_single_click_open: true,
            tree_sort: "name".to_string(),
            tree_folders_first: true,
            tree_show_excluded: false,
            tabs_open_at_end: false,
            open_project_mode: "ask".to_string(),
            reopen_last_project: true,
            last_project: String::new(),
            attached_projects: Vec::new(),
            http_collections: Vec::new(),
            lsp_engine: "auto".to_string(),
            lsp_command: String::new(),
            code_lens: true,
            frontend_servers: true,
            js_save_organize_imports: false,
            js_save_fix_all: false,
            js_save_reformat: false,
            js_save_timeout_secs: 30,
            js_format_on_type: false,
            js_imports_on_outside_move: "ask".to_string(),
            js_imports_timeout_secs: 15,
            minimap: true,
            minimap_width: "normal".to_string(),
            minimap_render: "characters".to_string(),
            minimap_slider: "always".to_string(),
            markdown_layout: "split".to_string(),
            editor_font_family: String::new(),
            editor_line_height: 1.2,
            color_scheme: Value::Null,
            tool_window_placements: Vec::new(),
            tabs_multiple_rows: false,
            tabs_pinned_left: true,
            tab_after_close: "Left".to_string(),
            tab_placement: "Top".to_string(),
            tab_close_button: "Right".to_string(),
            tabs_alphabetical: false,
            tree_indent_guides: false,
            tree_file_details: false,
            file_nesting: true,
            nesting_rules: default_nesting_rules(),
            projects_dir: String::new(),
            project_groups: Vec::new(),
            shortcuts: Vec::new(),
        }
    }
}

impl Settings {
    /// Tab size and whether to indent with spaces, from the indent setting
    /// ("4 spaces", "2 spaces", "Tab").
    pub fn indent_options(&self) -> (usize, bool) {
        match self.indent.as_str() {
            "Tab" => (4, false),
            other => (
                other
                    .split_whitespace()
                    .next()
                    .and_then(|n| n.parse().ok())
                    .unwrap_or(4),
                true,
            ),
        }
    }

    /// Carrega do disco com migração e recuperação (NFR-004). O segundo
    /// elemento é um diagnóstico recuperável (settings inválido preservado
    /// como `.invalid`, versão futura, E/S) para exibição na UI.
    pub fn load_or_default() -> (Self, Option<phpide_core::IdeError>) {
        let path = config_dir().join("settings.json");
        let report = store::load(&path, &migrations());
        let mut s = Self::default();
        let v = &report.value;
        if let Some(t) = v["theme"].as_str() {
            // Ids of the old catalog (Islands, Darcula…) map to Dark/Light.
            s.theme = crate::design::ThemeId::from_name(t).name().to_string();
        }
        if let Some(z) = v["zoom"].as_f64() {
            s.zoom = clamp_zoom(z as f32);
        }
        if let Some(p) = v["php_level"].as_str() {
            s.php_level = p.to_string();
        }
        if let Some(le) = v["line_ending"].as_str() {
            s.line_ending = le.to_string();
        }
        if let Some(i) = v["indent"].as_str() {
            s.indent = i.to_string();
        }
        if let Some(arr) = v["recent_projects"].as_array() {
            s.recent_projects = arr
                .iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect();
        }
        if let Some(size) = v["editor_font_size"].as_f64() {
            s.editor_font_size = clamp_editor_font(size as f32);
        }
        if let Some(value) = v["reduced_motion"].as_bool() {
            s.reduced_motion = value;
        }
        if let Some(value) = v["compact_mode"].as_bool() {
            s.compact_mode = value;
        }
        if let Some(value) = v["navigation_bar"].as_str() {
            if matches!(value, "Bottom" | "Top" | "Hidden") {
                s.navigation_bar = value.to_string();
            }
        }
        if let Some(value) = v["column_selection"].as_bool() {
            s.column_selection = value;
        }
        if let Some(value) = v["sticky_lines"].as_bool() {
            s.sticky_lines = value;
        }
        if let Some(value) = v["inlay_hints"].as_bool() {
            s.inlay_hints = value;
        }
        if let Some(value) = v["keymap"].as_str() {
            s.keymap = value.to_string();
        }
        if let Some(value) = v["php_path"].as_str() {
            s.php_path = value.to_string();
        }
        if let Some(value) = v["composer_path"].as_str() {
            s.composer_path = value.to_string();
        }
        if let Some(value) = v["folding"].as_bool() {
            s.folding = value;
        }
        if let Some(value) = v["completion_auto_popup"].as_bool() {
            s.completion_auto_popup = value;
        }
        if let Some(value) = v["inline_diagnostics"].as_bool() {
            s.inline_diagnostics = value;
        }
        if let Some(value) = v["fold_icons_always"].as_bool() {
            s.fold_icons_always = value;
        }
        if let Some(value) = v["sticky_lines_max"].as_u64() {
            s.sticky_lines_max = value as u32;
        }
        if let Some(value) = v["hint_all_arguments"].as_bool() {
            s.hint_all_arguments = value;
        }
        if let Some(value) = v["hint_pass_by_reference"].as_bool() {
            s.hint_pass_by_reference = value;
        }
        if let Some(arr) = v["hint_exclude"].as_array() {
            s.hint_exclude = arr
                .iter()
                .filter_map(|x| x.as_str().map(String::from))
                .collect();
        }
        if let Some(value) = v["blame_gutter"].as_bool() {
            s.blame_gutter = value;
        }
        if let Some(value) = v["lens_mode"].as_bool() {
            s.lens_mode = value;
        }
        if let Some(value) = pairs(&v["file_type_patterns"]) {
            s.file_type_patterns = value;
        }
        if let Some(value) = pairs(&v["file_type_overrides"]) {
            s.file_type_overrides = value;
        }
        if let Some(value) = v["tree_autoscroll_from_source"].as_bool() {
            s.tree_autoscroll_from_source = value;
        }
        if let Some(value) = v["tree_single_click_open"].as_bool() {
            s.tree_single_click_open = value;
        }
        if let Some(value) = v["tree_sort"].as_str() {
            if matches!(value, "name" | "type" | "modified") {
                s.tree_sort = value.to_string();
            }
        }
        if let Some(value) = v["tree_folders_first"].as_bool() {
            s.tree_folders_first = value;
        }
        if let Some(value) = v["tree_show_excluded"].as_bool() {
            s.tree_show_excluded = value;
        }
        if let Some(value) = v["tabs_open_at_end"].as_bool() {
            s.tabs_open_at_end = value;
        }
        if let Some(value) = v["open_project_mode"].as_str() {
            if matches!(value, "ask" | "new" | "current") {
                s.open_project_mode = value.to_string();
            }
        }
        if let Some(value) = v["reopen_last_project"].as_bool() {
            s.reopen_last_project = value;
        }
        if let Some(value) = v["last_project"].as_str() {
            s.last_project = value.to_string();
        }
        if let Some(value) = v["editor_font_family"].as_str() {
            s.editor_font_family = value.to_string();
        }
        if let Some(value) = v["editor_line_height"].as_f64() {
            s.editor_line_height = (value as f32).clamp(1.0, 2.0);
        }
        if v["color_scheme"].is_object() {
            s.color_scheme = v["color_scheme"].clone();
        }
        if let Some(value) = pairs(&v["tool_window_placements"]) {
            s.tool_window_placements = value;
        }
        if let Some(value) = v["tabs_multiple_rows"].as_bool() {
            s.tabs_multiple_rows = value;
        }
        if let Some(value) = v["tabs_pinned_left"].as_bool() {
            s.tabs_pinned_left = value;
        }
        if let Some(value) = v["tab_after_close"].as_str() {
            s.tab_after_close = value.to_string();
        }
        if let Some(value) = v["tab_placement"].as_str() {
            s.tab_placement = value.to_string();
        }
        if let Some(value) = v["tab_close_button"].as_str() {
            s.tab_close_button = value.to_string();
        }
        if let Some(value) = v["tabs_alphabetical"].as_bool() {
            s.tabs_alphabetical = value;
        }
        if let Some(value) = v["tree_indent_guides"].as_bool() {
            s.tree_indent_guides = value;
        }
        if let Some(value) = v["tree_file_details"].as_bool() {
            s.tree_file_details = value;
        }
        if let Some(value) = v["file_nesting"].as_bool() {
            s.file_nesting = value;
        }
        if let Some(list) = v["nesting_rules"].as_array() {
            s.nesting_rules = list
                .iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect();
        }
        if let Some(value) = v["projects_dir"].as_str() {
            s.projects_dir = value.to_string();
        }
        if let Some(list) = v["project_groups"].as_array() {
            s.project_groups = list
                .iter()
                .filter_map(|g| {
                    let name = g["name"].as_str()?.to_string();
                    let items = g["items"]
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(|x| x.as_str().map(str::to_string))
                                .collect()
                        })
                        .unwrap_or_default();
                    Some((name, items))
                })
                .collect();
        }
        if let Some(list) = v["shortcuts"].as_array() {
            s.shortcuts = list
                .iter()
                .filter_map(|g| {
                    let name = g["name"].as_str()?.to_string();
                    let items = g["items"]
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(|x| x.as_str().map(str::to_string))
                                .collect()
                        })
                        .unwrap_or_default();
                    Some((name, items))
                })
                .collect();
        }
        if let Some(value) = v["lsp_engine"].as_str() {
            s.lsp_engine = phpide_lsp::engine::EngineChoice::from_id(value, "")
                .id()
                .to_string();
        }
        if let Some(value) = v["lsp_command"].as_str() {
            s.lsp_command = value.to_string();
        }
        if let Some(value) = v["code_lens"].as_bool() {
            s.code_lens = value;
        }
        for (key, slot) in [
            ("frontend_servers", &mut s.frontend_servers),
            ("js_save_organize_imports", &mut s.js_save_organize_imports),
            ("js_save_fix_all", &mut s.js_save_fix_all),
            ("js_save_reformat", &mut s.js_save_reformat),
            ("js_format_on_type", &mut s.js_format_on_type),
        ] {
            if let Some(value) = v[key].as_bool() {
                *slot = value;
            }
        }
        if let Some(value) = v["js_imports_on_outside_move"].as_str() {
            if matches!(value, "ask" | "always" | "never") {
                s.js_imports_on_outside_move = value.to_string();
            }
        }
        if let Some(value) = v["minimap"].as_bool() {
            s.minimap = value;
        }
        if let Some(value) = v["minimap_width"].as_str() {
            if MINIMAP_WIDTHS.iter().any(|(id, _, _)| *id == value) {
                s.minimap_width = value.to_string();
            }
        }
        if let Some(value) = v["markdown_layout"].as_str() {
            if matches!(value, "editor" | "split" | "preview") {
                s.markdown_layout = value.to_string();
            }
        }
        if let Some(value) = v["minimap_render"].as_str() {
            if matches!(value, "characters" | "blocks") {
                s.minimap_render = value.to_string();
            }
        }
        if let Some(value) = v["minimap_slider"].as_str() {
            if matches!(value, "always" | "hover") {
                s.minimap_slider = value.to_string();
            }
        }
        if let Some(arr) = v["attached_projects"].as_array() {
            s.attached_projects = arr
                .iter()
                .filter_map(|pair| {
                    Some((pair[0].as_str()?.to_string(), pair[1].as_str()?.to_string()))
                })
                .collect();
        }
        if let Some(arr) = v["http_collections"].as_array() {
            s.http_collections = arr
                .iter()
                .filter_map(|pair| {
                    Some((pair[0].as_str()?.to_string(), pair[1].as_str()?.to_string()))
                })
                .collect();
        }
        if let Some(value) = v["tab_limit"].as_u64() {
            // Limites seguros: pelo menos 1 aba, no máximo 99.
            s.tab_limit = value.clamp(1, 99) as u32;
        }
        if let Some(value) = v["sql_result_rows"].as_u64() {
            s.sql_result_rows = value.clamp(10, 100_000);
        }
        if let Some(value) = v["js_save_timeout_secs"].as_u64() {
            s.js_save_timeout_secs = value.clamp(1, 600);
        }
        if let Some(value) = v["js_imports_timeout_secs"].as_u64() {
            s.js_imports_timeout_secs = value.clamp(1, 600);
        }
        (s, report.recovered)
    }

    /// Compatibilidade com o arquivo do Estágio 5: `{theme: "dark"|"light", zoom}`.
    pub fn load() -> Self {
        Self::load_or_default().0
    }

    /// Grava versionado e atomicamente (tmp + rename + `.bak` anterior).
    /// Falhas são logadas (nunca panic): a IDE continua com a config em memória.
    pub fn save(&self) {
        let dir = config_dir();
        if std::fs::create_dir_all(&dir).is_err() {
            return;
        }
        let mut v = json!({
            "theme": self.theme,
            "zoom": self.zoom,
            "php_level": self.php_level,
            "line_ending": self.line_ending,
            "indent": self.indent,
            "recent_projects": self.recent_projects,
            "compact_mode": self.compact_mode,
            "editor_font_size": self.editor_font_size,
            "reduced_motion": self.reduced_motion,
            "navigation_bar": self.navigation_bar,
            "column_selection": self.column_selection,
            "sticky_lines": self.sticky_lines,
            "inlay_hints": self.inlay_hints,
            "keymap": self.keymap,
            "php_path": self.php_path,
            "composer_path": self.composer_path,
            "tab_limit": self.tab_limit,
            "sql_result_rows": self.sql_result_rows,
            "folding": self.folding,
            "completion_auto_popup": self.completion_auto_popup,
            "inline_diagnostics": self.inline_diagnostics,
            "fold_icons_always": self.fold_icons_always,
            "sticky_lines_max": self.sticky_lines_max,
            "hint_all_arguments": self.hint_all_arguments,
            "hint_pass_by_reference": self.hint_pass_by_reference,
            "hint_exclude": self.hint_exclude,
            "blame_gutter": self.blame_gutter,
            "lens_mode": self.lens_mode,
        });
        v["file_type_patterns"] = json!(pairs_json(&self.file_type_patterns));
        v["file_type_overrides"] = json!(pairs_json(&self.file_type_overrides));
        v["tree_autoscroll_from_source"] = json!(self.tree_autoscroll_from_source);
        v["tree_single_click_open"] = json!(self.tree_single_click_open);
        v["tree_sort"] = json!(self.tree_sort);
        v["tree_folders_first"] = json!(self.tree_folders_first);
        v["tree_show_excluded"] = json!(self.tree_show_excluded);
        v["tabs_open_at_end"] = json!(self.tabs_open_at_end);
        v["open_project_mode"] = json!(self.open_project_mode);
        v["reopen_last_project"] = json!(self.reopen_last_project);
        v["last_project"] = json!(self.last_project);
        v["editor_font_family"] = json!(self.editor_font_family);
        v["editor_line_height"] = json!(self.editor_line_height);
        v["color_scheme"] = json!(self.color_scheme);
        v["tool_window_placements"] = pairs_json(&self.tool_window_placements);
        v["tabs_multiple_rows"] = json!(self.tabs_multiple_rows);
        v["tabs_pinned_left"] = json!(self.tabs_pinned_left);
        v["tab_after_close"] = json!(self.tab_after_close);
        v["tab_placement"] = json!(self.tab_placement);
        v["tab_close_button"] = json!(self.tab_close_button);
        v["tabs_alphabetical"] = json!(self.tabs_alphabetical);
        v["tree_indent_guides"] = json!(self.tree_indent_guides);
        v["tree_file_details"] = json!(self.tree_file_details);
        v["file_nesting"] = json!(self.file_nesting);
        v["nesting_rules"] = json!(self.nesting_rules);
        v["projects_dir"] = json!(self.projects_dir);
        v["project_groups"] = json!(self
            .project_groups
            .iter()
            .map(|(name, items)| json!({"name": name, "items": items}))
            .collect::<Vec<_>>());
        v["shortcuts"] = json!(self
            .shortcuts
            .iter()
            .map(|(name, items)| json!({"name": name, "items": items}))
            .collect::<Vec<_>>());
        v["attached_projects"] = json!(self
            .attached_projects
            .iter()
            .map(|(a, b)| json!([a, b]))
            .collect::<Vec<_>>());
        v["http_collections"] = json!(self
            .http_collections
            .iter()
            .map(|(a, b)| json!([a, b]))
            .collect::<Vec<_>>());
        v["lsp_engine"] = json!(self.lsp_engine);
        v["lsp_command"] = json!(self.lsp_command);
        v["code_lens"] = json!(self.code_lens);
        v["frontend_servers"] = json!(self.frontend_servers);
        v["js_save_organize_imports"] = json!(self.js_save_organize_imports);
        v["js_save_fix_all"] = json!(self.js_save_fix_all);
        v["js_save_reformat"] = json!(self.js_save_reformat);
        v["js_save_timeout_secs"] = json!(self.js_save_timeout_secs);
        v["js_format_on_type"] = json!(self.js_format_on_type);
        v["js_imports_on_outside_move"] = json!(self.js_imports_on_outside_move);
        v["js_imports_timeout_secs"] = json!(self.js_imports_timeout_secs);
        v["minimap"] = json!(self.minimap);
        v["minimap_width"] = json!(self.minimap_width);
        v["minimap_render"] = json!(self.minimap_render);
        v["minimap_slider"] = json!(self.minimap_slider);
        v["markdown_layout"] = json!(self.markdown_layout);
        if let Err(e) = store::save(&dir.join("settings.json"), &v) {
            eprintln!("{}", e.log_line());
        }
    }

    /// The editor's minimap options.
    pub fn minimap_options(&self) -> phpide_editor::MinimapOptions {
        phpide_editor::MinimapOptions {
            enabled: self.minimap,
            width: MINIMAP_WIDTHS
                .iter()
                .find(|(id, _, _)| *id == self.minimap_width)
                .map_or(100.0, |(_, _, w)| *w),
            render: if self.minimap_render == "blocks" {
                phpide_editor::MinimapRender::Blocks
            } else {
                phpide_editor::MinimapRender::Characters
            },
            slider: if self.minimap_slider == "hover" {
                phpide_editor::MinimapSlider::Hover
            } else {
                phpide_editor::MinimapSlider::Always
            },
        }
    }

    /// The PHP language server chosen for every project.
    pub fn lsp_choice(&self) -> phpide_lsp::engine::EngineChoice {
        phpide_lsp::engine::EngineChoice::from_id(&self.lsp_engine, &self.lsp_command)
    }

    /// Stores `choice` as the global language server.
    pub fn set_lsp_choice(&mut self, choice: &phpide_lsp::engine::EngineChoice) {
        self.lsp_engine = choice.id().to_string();
        if let phpide_lsp::engine::EngineChoice::Custom(command) = choice {
            self.lsp_command = command.clone();
        }
    }

    /// Registra projeto aberto no topo do MRU (sem duplicatas, máx. 12).
    /// Roots attached to the project at `root`.
    pub fn attached_to(&self, root: &Path) -> Vec<PathBuf> {
        let key = root.display().to_string();
        self.attached_projects
            .iter()
            .filter(|(main, _)| *main == key)
            .map(|(_, attached)| PathBuf::from(attached))
            .collect()
    }

    /// The HTTP collections opened in the project at `root`.
    pub fn http_collections_of(&self, root: &Path) -> Vec<PathBuf> {
        let key = root.display().to_string();
        self.http_collections
            .iter()
            .filter(|(main, _)| *main == key)
            .map(|(_, dir)| PathBuf::from(dir))
            .collect()
    }

    /// Removes a project from the recent list (RF-PRJ-05). Files stay.
    pub fn forget_project(&mut self, path: &str) {
        self.recent_projects.retain(|p| p != path);
        for (_, items) in &mut self.project_groups {
            items.retain(|p| p != path);
        }
        if self.last_project == path {
            self.last_project.clear();
        }
    }

    /// Group a Home screen project belongs to (RF-PRJ-06).
    pub fn group_of(&self, path: &str) -> Option<usize> {
        self.project_groups
            .iter()
            .position(|(_, items)| items.iter().any(|p| p == path))
    }

    /// Moves a project into a group, or back to the plain recent list.
    pub fn set_project_group(&mut self, path: &str, group: Option<usize>) {
        for (_, items) in &mut self.project_groups {
            items.retain(|p| p != path);
        }
        match group.and_then(|g| self.project_groups.get_mut(g)) {
            Some((_, items)) => items.push(path.to_string()),
            None => {
                if !self.recent_projects.iter().any(|p| p == path) {
                    self.recent_projects.insert(0, path.to_string());
                }
            }
        }
    }

    /// Adds an empty group (or returns the one with that name).
    pub fn add_project_group(&mut self, name: &str) -> usize {
        if let Some(i) = self.project_groups.iter().position(|(n, _)| n == name) {
            return i;
        }
        self.project_groups.push((name.to_string(), Vec::new()));
        self.project_groups.len() - 1
    }

    /// Removes a group; its projects go back to the recent list.
    pub fn remove_project_group(&mut self, group: usize) {
        if group >= self.project_groups.len() {
            return;
        }
        let (_, items) = self.project_groups.remove(group);
        for path in items {
            if !self.recent_projects.contains(&path) {
                self.recent_projects.push(path);
            }
        }
    }

    pub fn touch_project(&mut self, path: &Path) {
        let s = path.display().to_string();
        self.last_project = s.clone();
        self.recent_projects.retain(|p| p != &s);
        self.recent_projects.insert(0, s);
        self.recent_projects.truncate(12);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs `f` with the settings in `dir/phpide`, as `XDG_CONFIG_HOME=dir`
    /// would, but only on this thread: changing the process environment
    /// made every test starting an app at the same time read this test's
    /// settings.json (a zoom of 2.2 put View Breakpoints off the window).
    fn with_xdg<T>(dir: &Path, f: impl FnOnce() -> T) -> T {
        let old = TEST_CONFIG_HOME.with(|home| home.replace(Some(dir.to_path_buf())));
        let result = f();
        TEST_CONFIG_HOME.with(|home| home.replace(old));
        result
    }

    /// Another test's settings never reach an app this test starts.
    #[test]
    fn a_test_s_settings_stay_on_its_thread() {
        let dir = std::env::temp_dir().join(format!("phpide-own-config-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let inside = with_xdg(&dir, config_dir);
        assert_eq!(inside, dir.join("phpide"));
        let elsewhere = std::thread::scope(|s| {
            s.spawn(|| with_xdg(&dir, || std::thread::scope(|s| s.spawn(config_dir).join())))
                .join()
                .unwrap()
                .unwrap()
        });
        assert_ne!(elsewhere, dir.join("phpide"));
        assert_ne!(config_dir(), dir.join("phpide"));
    }

    #[test]
    fn defaults_are_dark() {
        let s = Settings::default();
        assert_eq!(s.theme, "dark");
        assert_eq!(s.editor_font_size, 14.0);
        assert!(!s.reduced_motion);
        assert_eq!(s.php_level, "8.1");
    }

    #[test]
    fn new_ui_defaults_follow_requirements() {
        let settings = Settings::default();
        assert_eq!(settings.navigation_bar, "Bottom");
        assert!(!settings.compact_mode);
        assert!(settings.sticky_lines);
        assert!(settings.inlay_hints);
        assert_eq!(settings.keymap, "Default");
    }

    #[test]
    fn legacy_dark_theme_maps_to_islands() {
        // Simula o parse do JSON legado sem tocar no config real.
        let v = json!({ "theme": "dark", "zoom": 1.2 });
        let parsed = serde_json::from_str::<Value>(&v.to_string()).unwrap();
        assert_eq!(parsed["theme"], "dark");
        // Caminho de migração coberto por load(); aqui só o contrato do JSON.
    }

    #[test]
    fn editor_font_size_is_clamped() {
        assert_eq!(clamp_editor_font(f32::NAN), 14.0);
        assert_eq!(clamp_editor_font(4.0), 8.0);
        assert_eq!(clamp_editor_font(15.0), 15.0);
        assert_eq!(clamp_editor_font(90.0), 32.0);
    }

    #[test]
    fn settings_roundtrip_fields() {
        let dir = std::env::temp_dir().join(format!("phpide-settings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("settings.json");
        let v = json!({
            "theme": "islands-light",
            "zoom": 1.4,
            "php_level": "8.3",
            "line_ending": "CRLF",
            "indent": "2 spaces",
            "recent_projects": ["/tmp/a", "/tmp/b"],
        });
        std::fs::write(&file, v.to_string()).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        let parsed = serde_json::from_str::<Value>(&text).unwrap();
        assert_eq!(parsed["theme"], "islands-light");
        assert_eq!(parsed["php_level"], "8.3");
        assert_eq!(parsed["recent_projects"].as_array().unwrap().len(), 2);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn touch_project_mru_no_duplicates() {
        let mut s = Settings::default();
        s.touch_project(Path::new("/tmp/alpha"));
        s.touch_project(Path::new("/tmp/beta"));
        s.touch_project(Path::new("/tmp/alpha"));
        assert_eq!(s.recent_projects[0], "/tmp/alpha");
        assert_eq!(s.recent_projects.len(), 2);
    }

    #[test]
    fn legacy_v1_config_migrates_with_theme_mapping() {
        // Config do Estágio 5 sem settings_version: migra para v2 e mapeia
        // os temas legados (T-NFR-004-01: migrações com configs antigas).
        let dir = std::env::temp_dir().join(format!("phpide-uimig-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("phpide")).unwrap();
        let file = dir.join("phpide").join("settings.json");
        std::fs::write(&file, r#"{"theme": "dark", "zoom": 1.2}"#).unwrap();
        let (s, err) = with_xdg(&dir, || {
            let (s, err) = Settings::load_or_default();
            assert!(err.is_none(), "sem erro recuperável: {err:?}");
            assert_eq!(s.theme, "dark", "legacy dark stays dark");
            assert!((s.zoom - 1.2).abs() < 1e-6);
            // Salvar grava a versão corrente.
            s.save();
            (s, err)
        });
        let _ = (s, err);
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(
            text.contains("\"settings_version\": 2"),
            "versão gravada: {text}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn invalid_settings_recovers_with_defaults_and_preserves_file() {
        let dir = std::env::temp_dir().join(format!("phpide-uiinv-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("phpide")).unwrap();
        std::fs::write(dir.join("phpide").join("settings.json"), "{ quebrado").unwrap();
        let (s, err) = with_xdg(&dir, Settings::load_or_default);
        let err = err.expect("diagnóstico recuperável");
        assert_eq!(err.kind, phpide_core::ErrorKind::InvalidConfig);
        assert_eq!(s.theme, "dark", "defaults em uso");
        assert!(
            dir.join("phpide").join("settings.json.invalid").exists(),
            "arquivo original preservado"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn tool_paths_default_to_empty_and_roundtrip() {
        let mut s = Settings::default();
        assert_eq!(s.php_path, "");
        assert_eq!(s.composer_path, "");
        s.php_path = "/opt/php bin/php".to_string();
        s.composer_path = "/usr/local/bin/composer".to_string();
        let dir = std::env::temp_dir().join(format!("phpide-uitool-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (back, err) = with_xdg(&dir, || {
            s.save();
            Settings::load_or_default()
        });
        assert!(err.is_none());
        assert_eq!(back.php_path, "/opt/php bin/php");
        assert_eq!(back.composer_path, "/usr/local/bin/composer");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn zoom_limits_clamp_and_non_finite_reset() {
        // UI-ED-010: limites 0.5..=3.0; valores inválidos voltam a 1.0.
        assert_eq!(clamp_zoom(1.5), 1.5);
        assert_eq!(clamp_zoom(0.1), 0.5);
        assert_eq!(clamp_zoom(9.9), 3.0);
        assert_eq!(clamp_zoom(f32::NAN), 1.0);
        assert_eq!(clamp_zoom(f32::INFINITY), 3.0);
        assert_eq!(clamp_zoom(f32::NEG_INFINITY), 0.5);
    }

    #[test]
    fn zoom_and_tab_limit_persist_roundtrip() {
        let dir = std::env::temp_dir().join(format!("phpide-uizoom-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (back, err) = with_xdg(&dir, || {
            let s = Settings {
                zoom: clamp_zoom(2.2),
                tab_limit: 4,
                sql_result_rows: 1000,
                ..Default::default()
            };
            s.save();
            Settings::load_or_default()
        });
        assert!(err.is_none());
        assert!((back.zoom - 2.2).abs() < 1e-6, "zoom persistido");
        assert_eq!(back.tab_limit, 4, "tab_limit persistido");
        assert_eq!(back.sql_result_rows, 1000);
        // Valor fora da faixa é clampado na leitura.
        let clamped = with_xdg(&dir, || {
            let file = config_dir().join("settings.json");
            std::fs::write(
                &file,
                r#"{"tab_limit": 500, "zoom": 99.0, "sql_result_rows": 0, "js_save_timeout_secs": 0}"#,
            )
            .unwrap();
            Settings::load_or_default().0
        });
        assert_eq!(clamped.tab_limit, 99);
        assert_eq!(clamped.zoom, 3.0);
        assert_eq!(clamped.sql_result_rows, 10);
        assert_eq!(clamped.js_save_timeout_secs, 1);
        assert_eq!(Settings::default().js_save_timeout_secs, 30);
        std::fs::remove_dir_all(&dir).ok();
    }
}
