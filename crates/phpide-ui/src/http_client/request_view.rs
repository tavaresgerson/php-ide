//! The request tab (19.3): method, URL with its variables highlighted (and
//! their values on hover), Send/Cancel, the environment, and the sections
//! — query and path parameters, body, headers, auth (inherited, Basic,
//! Bearer, Digest, API Key, OAuth 2, OAuth 1, AWS Signature v4, NTLM,
//! WSSE, Akamai EdgeGrid), variables, scripts, assertions, tests,
//! settings and docs. The response is on the right (`response_view`).

use eframe::egui::{self, Modifiers};
use phpide_http::convert;
use phpide_http::model::*;
use phpide_http::vars::{references, Vars};
use phpide_icons::IconId;

pub(crate) use super::highlight::Language;
use super::tabs::{RequestTab, Section};
use super::METHODS;
use crate::design::components::{
    menu_item, menu_separator, Button, ButtonKind, Checkbox, IconButton, Select, Spinner, TextInput,
};
use crate::design::tokens::{space, typography};
use crate::PhpIdeApp;

/// What the view asks for, done after drawing.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ViewAction {
    Send,
    Cancel,
    Save,
    Copy(CopyAs),
    Environment(Option<String>),
    Environments,
    /// The active global environment (`None`: none).
    GlobalEnvironment(Option<String>),
    GlobalEnvironments,
    /// "Verify TLS" of the request's collection.
    VerifyTls(bool),
    GetToken,
    ClearToken,
    Reveal,
    SaveResponse,
    /// Saves the response in the request ("Save as Example").
    SaveExample,
    RenameExample(usize, String),
    DeleteExample(usize),
    ClearCookies,
    ClearRuntime,
    FetchSchema,
    /// HTTP Client Preferences (proxy, CA, certificates, version).
    Preferences,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CopyAs {
    Curl,
    Guzzle,
    PhpCurl,
    Fetch,
    Python,
}

impl CopyAs {
    pub fn label(self) -> &'static str {
        match self {
            CopyAs::Curl => "Copy as cURL",
            CopyAs::Guzzle => "Copy as PHP (Guzzle)",
            CopyAs::PhpCurl => "Copy as PHP (ext-curl)",
            CopyAs::Fetch => "Copy as JavaScript (fetch)",
            CopyAs::Python => "Copy as Python (requests)",
        }
    }
}

const BODY_MODES: [(&str, BodyMode); 8] = [
    ("No Body", BodyMode::None),
    ("JSON", BodyMode::Json),
    ("Text", BodyMode::Text),
    ("XML", BodyMode::Xml),
    ("Form URL Encoded", BodyMode::FormUrlEncoded),
    ("Multipart Form", BodyMode::MultipartForm),
    ("GraphQL", BodyMode::GraphQl),
    ("File", BodyMode::File),
];

const AUTH_MODES: [(&str, AuthMode); 12] = [
    ("Inherit", AuthMode::Inherit),
    ("No Auth", AuthMode::None),
    ("Basic Auth", AuthMode::Basic),
    ("Bearer Token", AuthMode::Bearer),
    ("Digest Auth", AuthMode::Digest),
    ("API Key", AuthMode::ApiKey),
    ("OAuth 2.0", AuthMode::OAuth2),
    ("OAuth 1.0", AuthMode::OAuth1),
    ("AWS Sig v4", AuthMode::AwsV4),
    ("NTLM Auth", AuthMode::Ntlm),
    ("WSSE Auth", AuthMode::Wsse),
    ("Akamai EdgeGrid", AuthMode::EdgeGrid),
];

const OAUTH1_METHODS: [(&str, &str); 7] = [
    ("HMAC-SHA1", "HMAC-SHA1"),
    ("HMAC-SHA256", "HMAC-SHA256"),
    ("HMAC-SHA512", "HMAC-SHA512"),
    ("RSA-SHA1", "RSA-SHA1"),
    ("RSA-SHA256", "RSA-SHA256"),
    ("RSA-SHA512", "RSA-SHA512"),
    ("PLAINTEXT", "PLAINTEXT"),
];

const GRANTS: [(&str, &str); 3] = [
    ("Client Credentials", "client_credentials"),
    ("Password Credentials", "password"),
    ("Authorization Code", "authorization_code"),
];

/// Sets the accessible name of a control drawn without a visible label.
pub(crate) fn name(ui: &egui::Ui, response: &egui::Response, label: impl Into<String>) {
    let label = label.into();
    ui.ctx()
        .accesskit_node_builder(response.id, |node| node.set_label(label));
}

/// A checkbox without text (its name for screen readers only).
pub(crate) fn tick(ui: &mut egui::Ui, value: &mut bool, label: &str) -> bool {
    let response = Checkbox::new(value, "").show(ui);
    name(ui, &response, label);
    response.changed()
}

/// A code text area colored as `language`, with `{{variables}}` green or
/// red by whether `vars` has them (when given).
pub(crate) fn code_area(
    ui: &mut egui::Ui,
    text: &mut String,
    id: impl std::hash::Hash + std::fmt::Debug,
    label: &str,
    rows: usize,
    language: Language,
    vars: Option<&Vars>,
) -> bool {
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    let colors = super::highlight::Palette::of(ui.ctx(), font);
    let marks = super::highlight::Marks { vars, found: &[] };
    let mut layouter = super::highlight::layouter(language, marks, &colors, true);
    let response = ui.add(
        egui::TextEdit::multiline(text)
            .id_salt(id)
            .code_editor()
            .desired_rows(rows)
            .desired_width(f32::INFINITY)
            .lock_focus(true)
            .layouter(&mut layouter),
    );
    name(ui, &response, label);
    response.changed()
}

pub(crate) fn label(ui: &mut egui::Ui, text: &str) {
    let p = crate::design::current(ui.ctx()).palette;
    ui.label(
        egui::RichText::new(text)
            .size(typography::SMALL)
            .color(p.text_secondary),
    );
}

/// A binary example body (base64 in the file, as Bruno keeps it): its
/// size and type, and the image when it is one.
fn binary_example(ui: &mut egui::Ui, id: (u64, usize), response: &ExampleResponse) {
    use base64::Engine;
    let p = crate::design::current(ui.ctx()).palette;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(response.body.trim().replace(['\n', '\r', ' '], ""))
        .unwrap_or_default();
    let content_type = response
        .headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case("content-type"))
        .map(|(_, v)| v.as_str())
        .unwrap_or("");
    ui.label(
        egui::RichText::new(format!(
            "Binary body: {}{}",
            super::response_view::human_size(bytes.len()),
            if content_type.is_empty() {
                String::new()
            } else {
                format!(" ({content_type})")
            }
        ))
        .color(p.text_secondary),
    );
    let key = egui::Id::new(("http-example-image", id, bytes.len()));
    let texture = ui.data(|d| d.get_temp::<Option<egui::TextureHandle>>(key));
    let texture = match texture {
        Some(t) => t,
        None => {
            let t = super::body_view::decode_image(&content_type.to_ascii_lowercase(), &bytes)
                .ok()
                .map(|img| {
                    ui.ctx()
                        .load_texture("http-example-image", img, egui::TextureOptions::LINEAR)
                });
            ui.data_mut(|d| d.insert_temp(key, t.clone()));
            t
        }
    };
    if let Some(texture) = texture {
        let size = texture.size_vec2();
        let scale = (ui.available_width() / size.x)
            .clamp(0.01, 4.0)
            .min(320.0 / size.y);
        let shown = ui.add(egui::Image::new((texture.id(), size * scale)));
        name(ui, &shown, "Example response image");
    }
}

pub(crate) fn field(ui: &mut egui::Ui, text: &str, body: impl FnOnce(&mut egui::Ui)) {
    let theme = crate::design::current(ui.ctx());
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(
            egui::vec2(150.0, theme.metrics.control),
            egui::Sense::hover(),
        );
        ui.painter().text(
            rect.left_center(),
            egui::Align2::LEFT_CENTER,
            text,
            egui::FontId::proportional(typography::LABEL),
            theme.palette.text_secondary,
        );
        body(ui);
    });
    ui.add_space(space::S2);
}

fn text_field(
    ui: &mut egui::Ui,
    text: &str,
    value: &mut String,
    hint: &str,
    salt: (u64, &str),
) -> bool {
    let mut changed = false;
    field(ui, text, |ui| {
        changed = TextInput::new(value)
            .label(text)
            .hint(hint)
            .id_salt(("http-field", salt.0, salt.1))
            .show(ui)
            .changed();
    });
    changed
}

/// Ids of the name and value fields of row `row` of a table. The "add"
/// row uses the ids of the row it becomes, so typing goes on there.
pub(crate) fn row_ids(
    table: impl std::hash::Hash + std::fmt::Debug,
    row: usize,
) -> (egui::Id, egui::Id) {
    let table = egui::Id::new(table);
    (table.with(("name", row)), table.with(("value", row)))
}

/// Gap between the cells of a table row.
const CELL_GAP: f32 = space::S3;
/// Width of the enable column (a checkbox without text).
const CHECK_COLUMN: f32 = 16.0 + space::S3;

/// The columns of the editable tables (query and path parameters, headers,
/// form fields, variables, environments, assertions): an enable check, a
/// name, an optional fixed middle column (a type, an operator), a value
/// and icon buttons — the same widths and gaps in every row, the header
/// and the row that adds one.
#[derive(Clone, Copy)]
pub(crate) struct Columns {
    pub name: f32,
    pub middle: f32,
    pub value: f32,
}

impl Columns {
    /// Columns for the width left in `ui`; `actions` icon buttons per row.
    pub(crate) fn new(ui: &egui::Ui, name_max: f32, middle: f32, actions: usize) -> Columns {
        let m = crate::design::current(ui.ctx()).metrics;
        let width = ui.available_width();
        let actions_w = actions as f32 * (m.icon_button + CELL_GAP);
        let middle_w = if middle > 0.0 { middle + CELL_GAP } else { 0.0 };
        let name = (width * 0.34).clamp(110.0, name_max);
        let value =
            (width - CHECK_COLUMN - CELL_GAP - name - CELL_GAP - middle_w - actions_w).max(100.0);
        Columns {
            name,
            middle,
            value,
        }
    }

    /// A row: cells laid out left to right with the table's gap.
    pub(crate) fn row<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = CELL_GAP;
            add(ui)
        })
        .inner
    }

    /// The empty enable cell of the header and of the row that adds one.
    pub(crate) fn blank_check(ui: &mut egui::Ui) {
        let height = crate::design::current(ui.ctx()).metrics.min_target;
        ui.allocate_exact_size(egui::vec2(CHECK_COLUMN, height), egui::Sense::hover());
    }

    /// Column titles over the rows: name, middle (when there is one) and
    /// value.
    pub(crate) fn header(&self, ui: &mut egui::Ui, name: &str, middle: &str, value: &str) {
        let p = crate::design::current(ui.ctx()).palette;
        let title = |ui: &mut egui::Ui, text: &str, width: f32| {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 18.0), egui::Sense::hover());
            ui.painter().text(
                rect.left_center() + egui::vec2(space::S4, 0.0),
                egui::Align2::LEFT_CENTER,
                text,
                egui::FontId::proportional(typography::SMALL),
                p.text_secondary,
            );
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = CELL_GAP;
            ui.allocate_exact_size(egui::vec2(CHECK_COLUMN, 18.0), egui::Sense::hover());
            title(ui, name, self.name);
            if self.middle > 0.0 {
                title(ui, middle, self.middle);
            }
            title(ui, value, self.value);
        });
        ui.add_space(space::S1);
    }
}

/// Enabled / name / value rows, a delete button each, and an empty row
/// that adds one. Returns whether anything changed.
pub(crate) fn kv_table(
    ui: &mut egui::Ui,
    id: (u64, &str),
    rows: &mut Vec<KeyValue>,
    what: &str,
    fixed_names: bool,
) -> bool {
    let mut changed = false;
    let mut remove = None;
    let columns = Columns::new(ui, 320.0, 0.0, usize::from(!fixed_names));
    let ids = |i| row_ids(("http-kv", id.0, id.1), i);
    columns.header(ui, "Name", "", "Value");
    for (i, row) in rows.iter_mut().enumerate() {
        Columns::row(ui, |ui| {
            changed |= tick(ui, &mut row.enabled, &format!("Enable {what} {}", i + 1));
            if fixed_names {
                let (rect, _) = ui.allocate_exact_size(
                    egui::vec2(
                        columns.name,
                        crate::design::current(ui.ctx()).metrics.control,
                    ),
                    egui::Sense::hover(),
                );
                let p = crate::design::current(ui.ctx()).palette;
                ui.painter().text(
                    rect.left_center() + egui::vec2(space::S4, 0.0),
                    egui::Align2::LEFT_CENTER,
                    &row.name,
                    egui::FontId::monospace(typography::BODY),
                    p.text_primary,
                );
            } else {
                let response = TextInput::new(&mut row.name)
                    .label(format!("{what} {} name", i + 1))
                    .hint("Name")
                    .id(ids(i).0)
                    .width(columns.name)
                    .show(ui);
                changed |= response.changed();
            }
            let response = TextInput::new(&mut row.value)
                .label(format!("{what} {} value", i + 1))
                .hint("Value")
                .id(ids(i).1)
                .width(columns.value)
                .show(ui);
            changed |= response.changed();
            if !fixed_names
                && IconButton::new(IconId::Trash, format!("Remove {what} {}", i + 1))
                    .show(ui)
                    .clicked()
            {
                remove = Some(i);
            }
        });
    }
    if let Some(i) = remove {
        rows.remove(i);
        changed = true;
    }
    if !fixed_names {
        // The empty row: typing in it adds one.
        let mut name = String::new();
        let mut value = String::new();
        Columns::row(ui, |ui| {
            Columns::blank_check(ui);
            let n = TextInput::new(&mut name)
                .label(format!("New {what} name"))
                .hint(format!("Add {what}"))
                .id(ids(rows.len()).0)
                .width(columns.name)
                .show(ui);
            let v = TextInput::new(&mut value)
                .label(format!("New {what} value"))
                .hint("Value")
                .id(ids(rows.len()).1)
                .width(columns.value)
                .show(ui);
            if n.changed() || v.changed() {
                rows.push(KeyValue::new(name.clone(), value.clone()));
                changed = true;
                // The row keeps the keyboard: its fields have these ids.
            }
        });
    }
    changed
}

fn select_by<T: PartialEq + Clone>(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash + std::fmt::Debug,
    current: &mut T,
    options: &[(&str, T)],
    width: f32,
    unknown: &str,
) -> bool {
    let mut labels: Vec<&str> = options.iter().map(|(l, _)| *l).collect();
    let mut index = options.iter().position(|(_, v)| v == current);
    if index.is_none() {
        labels.push(unknown);
        index = Some(labels.len() - 1);
    }
    let mut index = index.unwrap_or(0);
    let changed = Select::new(id, &mut index, &labels)
        .width(width)
        .show(ui)
        .changed();
    if changed {
        if let Some((_, v)) = options.get(index) {
            *current = v.clone();
            return true;
        }
    }
    false
}

/// The URL field: variables colored (green known, red unknown) and their
/// values on hover.
fn url_field(
    ui: &mut egui::Ui,
    tab_id: u64,
    url: &mut String,
    vars: &Vars,
    width: f32,
) -> egui::Response {
    let theme = crate::design::current(ui.ctx());
    let p = theme.palette;
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    let (known, missing, plain) = (p.success, p.error, p.text_primary);
    let mut layouter = |ui: &egui::Ui, buf: &dyn egui::TextBuffer, _wrap: f32| {
        let text = buf.as_str();
        let mut job = egui::text::LayoutJob::default();
        let format = |color| egui::TextFormat {
            font_id: font.clone(),
            color,
            ..Default::default()
        };
        let mut last = 0;
        for (range, name) in references(text) {
            job.append(&text[last..range.start], 0.0, format(plain));
            let color = if vars.lookup(&name).is_some() {
                known
            } else {
                missing
            };
            job.append(&text[range.clone()], 0.0, format(color));
            last = range.end;
        }
        job.append(&text[last..], 0.0, format(plain));
        ui.ctx().fonts_mut(|f| f.layout_job(job))
    };
    let frame = egui::Frame::new()
        .fill(p.bg_inset)
        .stroke(egui::Stroke::new(1.0, p.border_strong))
        .corner_radius(egui::CornerRadius::same(
            crate::design::tokens::radius::CONTROL,
        ))
        .inner_margin(egui::Margin::symmetric(space::S4 as i8, 5));
    let response = frame
        .show(ui, |ui| {
            ui.add(
                egui::TextEdit::singleline(url)
                    .id_salt(("http-url", tab_id))
                    .frame(egui::Frame::NONE)
                    .hint_text("Enter a URL or paste a curl command")
                    .desired_width(width - 2.0 * space::S4)
                    .layouter(&mut layouter),
            )
        })
        .inner;
    name(ui, &response, "URL");
    let refs = references(url);
    if refs.is_empty() {
        return response;
    }
    response.on_hover_ui(|ui| {
        ui.set_max_width(480.0);
        for (_, var) in refs {
            let text = match vars.lookup(&var) {
                Some(_) if vars.is_secret(&var) => format!("{var} = •••••• (secret)"),
                Some((value, scope)) => format!("{var} = {value}   ({})", scope.label()),
                None => format!("{var}: no value in this environment"),
            };
            ui.label(egui::RichText::new(text).monospace());
        }
    })
}

/// Draws the active request tab.
pub(crate) fn show(app: &mut PhpIdeApp, ui: &mut egui::Ui) {
    let Some(index) = app.http.tabs.active else {
        return;
    };
    let ctx = ui.ctx().clone();
    let theme = crate::design::current(&ctx);
    let p = theme.palette;
    let mut actions = Vec::new();
    // Ctrl+Enter sends (also when a field has the keyboard).
    if ctx.input_mut(|i| i.consume_key(Modifiers::CTRL, egui::Key::Enter)) {
        actions.push(ViewAction::Send);
    }
    let path = app.http.tabs.tabs[index].path.clone();
    let collection = app.http.collection_of(&path).cloned();
    let environment = collection
        .as_ref()
        .and_then(|c| app.http.environments.get(&c.root).cloned());
    let env_names: Vec<String> = collection
        .as_ref()
        .map(|c| c.environments.iter().map(|(n, _)| n.clone()).collect())
        .unwrap_or_default();
    let crumbs = collection
        .as_ref()
        .map(|c| {
            let mut parts = vec![c.name.clone()];
            if let Ok(rel) = path.parent().unwrap_or(&path).strip_prefix(&c.root) {
                parts.extend(
                    rel.components()
                        .map(|c| c.as_os_str().to_string_lossy().into_owned()),
                );
            }
            parts.join(" › ")
        })
        .unwrap_or_default();
    let secrets = app.http.secrets.clone();
    let session = app.http.session.clone();
    let tokens = session.lock().map(|s| s.tokens.clone()).unwrap_or_default();
    let (global_names, global) = session
        .lock()
        .map(|s| {
            (
                s.globals
                    .environments
                    .iter()
                    .map(|e| e.name.clone())
                    .collect::<Vec<_>>(),
                s.globals.active.clone(),
            )
        })
        .unwrap_or_default();
    let root = collection.as_ref().map(|c| c.root.clone());
    let verify_before = root.as_deref().is_none_or(|r| app.http.verify_tls(r));
    let mut verify_tls = verify_before;
    // The collection's jar (kept between runs of the IDE).
    let jar: Vec<phpide_http::cookies::Cookie> = root
        .as_deref()
        .map(|r| app.http.jar(r))
        .and_then(|jar| {
            jar.lock()
                .ok()
                .map(|j| j.cookies().into_iter().cloned().collect())
        })
        .unwrap_or_default();
    let fetching_token = app.http.token_job.is_some();
    let tab = &mut app.http.tabs.tabs[index];
    let vars = match &collection {
        Some(c) => {
            let request = tab.file.value.clone();
            let mut ctx = tab.context(c, environment.as_deref(), &secrets).clone();
            if let Ok(session) = session.lock() {
                session.apply(
                    &mut ctx,
                    &c.root,
                    environment.as_deref().unwrap_or_default(),
                );
            }
            ctx.vars(&request)
        }
        None => Vars::new(),
    };

    ui.add_space(space::S3);
    // Where the request is, and the environment.
    ui.horizontal(|ui| {
        ui.add_space(space::S5);
        ui.label(
            egui::RichText::new(&crumbs)
                .size(typography::SMALL)
                .color(p.text_muted),
        );
        if tab.dirty() {
            ui.label(
                egui::RichText::new("● unsaved")
                    .size(typography::SMALL)
                    .color(p.warning),
            );
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(space::S4);
            if IconButton::new(IconId::Variable, "Global Environments…")
                .show(ui)
                .clicked()
            {
                actions.push(ViewAction::GlobalEnvironments);
            }
            if !global_names.is_empty() {
                let mut labels: Vec<&str> = vec!["No Global Environment"];
                labels.extend(global_names.iter().map(String::as_str));
                let mut selected = global
                    .as_ref()
                    .and_then(|g| global_names.iter().position(|n| n == g))
                    .map_or(0, |i| i + 1);
                let response = Select::new(("http-global-env", tab.id), &mut selected, &labels)
                    .width(170.0)
                    .show(ui);
                name(ui, &response, "Global environment");
                if response.changed() {
                    actions.push(ViewAction::GlobalEnvironment(
                        global_names.get(selected.wrapping_sub(1)).cloned(),
                    ));
                }
            }
            if IconButton::new(IconId::Settings, "Environments…")
                .show(ui)
                .clicked()
            {
                actions.push(ViewAction::Environments);
            }
            let mut labels: Vec<&str> = vec!["No Environment"];
            labels.extend(env_names.iter().map(String::as_str));
            let mut selected = environment
                .as_ref()
                .and_then(|e| env_names.iter().position(|n| n == e))
                .map_or(0, |i| i + 1);
            let response = Select::new(("http-env", tab.id), &mut selected, &labels)
                .width(180.0)
                .show(ui);
            name(ui, &response, "Environment");
            if response.changed() {
                actions.push(ViewAction::Environment(
                    env_names.get(selected.wrapping_sub(1)).cloned(),
                ));
            }
        });
    });
    ui.add_space(space::S2);

    // Method, URL, Send.
    let before_url = tab.file.value.url.clone();
    ui.horizontal(|ui| {
        ui.add_space(space::S5);
        let request = &mut tab.file.value;
        let mut methods: Vec<&str> = METHODS.to_vec();
        if !methods.contains(&request.method.as_str()) {
            methods.push(request.method.as_str());
        }
        let mut m = methods
            .iter()
            .position(|x| *x == request.method)
            .unwrap_or(0);
        let response = Select::new(("http-method", tab.id), &mut m, &methods)
            .width(104.0)
            .show(ui);
        name(ui, &response, "Method");
        if response.changed() {
            request.method = methods[m].to_string();
        }
        let width = (ui.available_width() - 150.0).max(200.0);
        url_field(ui, tab.id, &mut request.url, &vars, width);
        if tab.running.is_some() {
            if Button::new("Cancel")
                .kind(ButtonKind::Secondary)
                .show(ui)
                .clicked()
            {
                actions.push(ViewAction::Cancel);
            }
        } else if Button::primary("Send")
            .icon(IconId::HttpRequest)
            .show(ui)
            .clicked()
        {
            actions.push(ViewAction::Send);
        }
        let more = IconButton::new(IconId::More, "Request actions").show(ui);
        egui::Popup::menu(&more).show(|ui| {
            ui.set_min_width(240.0);
            if menu_item(ui, Some(IconId::Save), "Save Request", "Ctrl+S", true).clicked() {
                actions.push(ViewAction::Save);
                ui.close();
            }
            menu_separator(ui);
            for copy in [
                CopyAs::Curl,
                CopyAs::Guzzle,
                CopyAs::PhpCurl,
                CopyAs::Fetch,
                CopyAs::Python,
            ] {
                if menu_item(ui, Some(IconId::Copy), copy.label(), "", true).clicked() {
                    actions.push(ViewAction::Copy(copy));
                    ui.close();
                }
            }
            menu_separator(ui);
            if menu_item(ui, Some(IconId::Locate), "Reveal in HTTP Client", "", true).clicked() {
                actions.push(ViewAction::Reveal);
                ui.close();
            }
        });
    });
    // A pasted curl command becomes the request.
    let request = &mut tab.file.value;
    if request.url != before_url {
        let typed = request.url.trim_start();
        if typed.starts_with("curl ") || typed.starts_with("curl\t") {
            match convert::parse_curl(typed) {
                Ok(parsed) => {
                    request.method = parsed.method;
                    request.url = parsed.url;
                    request.query = parsed.query;
                    request.path = parsed.path;
                    request.headers = parsed.headers;
                    request.body = parsed.body;
                    request.auth = parsed.auth;
                    tab.status = "The curl command was turned into this request".into();
                }
                Err(e) => tab.status = e,
            }
        } else {
            request.query = convert::merge_query(&request.url, &request.query);
            request.path = convert::path_params(&request.url, &request.path);
        }
    }
    if !tab.status.is_empty() || !tab.warnings.is_empty() {
        ui.horizontal_wrapped(|ui| {
            ui.add_space(space::S5);
            for w in &tab.warnings {
                ui.label(
                    egui::RichText::new(w)
                        .size(typography::SMALL)
                        .color(p.warning),
                );
            }
            if !tab.status.is_empty() {
                ui.label(
                    egui::RichText::new(&tab.status)
                        .size(typography::SMALL)
                        .color(p.text_muted),
                );
            }
        });
    }
    ui.add_space(space::S3);
    let separator = ui.available_rect_before_wrap();
    ui.painter().hline(
        separator.x_range(),
        separator.top(),
        egui::Stroke::new(1.0, p.border_subtle),
    );

    // The response on the right.
    let half = (ui.available_width() / 2.0).max(300.0);
    egui::Panel::right(egui::Id::new(("http-response-panel", tab.id)))
        .resizable(true)
        .default_size(half)
        .min_size(260.0)
        .frame(
            egui::Frame::new()
                .fill(p.bg_editor)
                .inner_margin(egui::Margin::same(space::S4 as i8)),
        )
        .show(ui, |ui| {
            // The panel keeps its width when the response is short.
            ui.set_min_width(ui.available_width());
            super::response_view::show(ui, tab, &jar, &mut actions)
        });

    // The sections of the request.
    egui::CentralPanel::default()
        .frame(
            egui::Frame::new()
                .fill(p.bg_editor)
                .inner_margin(egui::Margin::symmetric(space::S5 as i8, space::S3 as i8)),
        )
        .show(ui, |ui| {
            // Wraps when the request pane is narrow: every section stays
            // in reach.
            ui.horizontal_wrapped(|ui| {
                for section in Section::ALL {
                    let count = match section {
                        Section::Params => {
                            tab.file.value.query.iter().filter(|q| q.enabled).count()
                                + tab.file.value.path.len()
                        }
                        Section::Headers => {
                            tab.file.value.headers.iter().filter(|h| h.enabled).count()
                        }
                        Section::Vars => {
                            let r = &tab.file.value;
                            r.vars_req.iter().filter(|v| v.enabled).count()
                                + r.vars_res.iter().filter(|v| v.enabled).count()
                        }
                        Section::Script => [&tab.file.value.script_req, &tab.file.value.script_res]
                            .iter()
                            .filter(|s| !s.trim().is_empty())
                            .count(),
                        Section::Assert => tab
                            .file
                            .value
                            .assertions
                            .iter()
                            .filter(|a| a.enabled)
                            .count(),
                        Section::Tests => tab.file.value.tests.matches("test(").count(),
                        Section::Examples => tab.file.value.examples.len(),
                        _ => 0,
                    };
                    let text = if count > 0 {
                        format!("{} {count}", section.label())
                    } else {
                        section.label().to_string()
                    };
                    if ui.selectable_label(tab.section == section, text).clicked() {
                        tab.section = section;
                    }
                }
            });
            ui.add_space(space::S3);
            egui::ScrollArea::vertical()
                .id_salt(("http-request-sections", tab.id))
                .auto_shrink([false, false])
                .show(ui, |ui| match tab.section {
                    Section::Params => params(ui, tab),
                    Section::Body => body(ui, tab, &vars, &mut actions),
                    Section::Headers => {
                        kv_table(
                            ui,
                            (tab.id, "headers"),
                            &mut tab.file.value.headers,
                            "header",
                            false,
                        );
                    }
                    Section::Auth => {
                        let place = AuthPlace {
                            id: tab.id,
                            vars: &vars,
                            root: root.as_deref(),
                            tokens: &tokens,
                            fetching: fetching_token,
                            token_actions: true,
                            inherit: true,
                        };
                        auth_editor(ui, &mut tab.file.value.auth, &place, &mut actions);
                    }
                    Section::Vars => variables(ui, tab, &vars, &mut actions),
                    Section::Script => scripts(ui, tab),
                    Section::Assert => assertions(ui, tab),
                    Section::Tests => tests(ui, tab),
                    Section::Settings => settings(ui, tab, &mut verify_tls, &mut actions),
                    Section::Examples => examples(ui, tab, &mut actions),
                    Section::Docs => {
                        label(ui, "Documentation (Markdown) kept in the request file");
                        code_area(
                            ui,
                            &mut tab.file.value.docs,
                            ("http-docs", tab.id),
                            "Docs",
                            16,
                            Language::Markdown,
                            None,
                        );
                    }
                });
        });
    if fetching_token || tab.running.is_some() {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }
    if verify_tls != verify_before {
        actions.push(ViewAction::VerifyTls(verify_tls));
    }
    for action in actions {
        apply(app, &ctx, index, action);
    }
}

fn params(ui: &mut egui::Ui, tab: &mut RequestTab) {
    label(ui, "Query parameters");
    let id = tab.id;
    let request = &mut tab.file.value;
    if kv_table(
        ui,
        (id, "query"),
        &mut request.query,
        "query parameter",
        false,
    ) {
        request.url = convert::with_query(&request.url, &request.query);
    }
    ui.add_space(space::S5);
    label(ui, "Path parameters (:name in the URL)");
    if request.path.is_empty() {
        let p = crate::design::current(ui.ctx()).palette;
        ui.label(
            egui::RichText::new("None. Write /users/:id in the URL to add one.")
                .color(p.text_muted),
        );
    } else {
        kv_table(ui, (id, "path"), &mut request.path, "path parameter", true);
    }
}

fn body(ui: &mut egui::Ui, tab: &mut RequestTab, vars: &Vars, actions: &mut Vec<ViewAction>) {
    let id = tab.id;
    let p = crate::design::current(ui.ctx()).palette;
    let fetching = tab.schema_job.is_some();
    let schema = tab.schema.clone();
    let body = &mut tab.file.value.body;
    ui.horizontal(|ui| {
        let unknown = format!("Other ({})", body.mode.bru_name());
        select_by(
            ui,
            ("http-body-mode", id),
            &mut body.mode,
            &BODY_MODES,
            200.0,
            &unknown,
        );
        if body.mode == BodyMode::Json
            && Button::new("Format")
                .kind(ButtonKind::Ghost)
                .show(ui)
                .clicked()
        {
            match phpide_http::json::pretty_text(&body.json) {
                Some(pretty) => body.json = pretty,
                None => {
                    tab.status =
                        "The JSON body is not valid JSON (variables outside strings?)".into()
                }
            }
        }
    });
    ui.add_space(space::S3);
    let body = &mut tab.file.value.body;
    match body.mode.clone() {
        BodyMode::None => {
            ui.label(egui::RichText::new("This request has no body.").color(p.text_muted));
        }
        BodyMode::Json => {
            code_area(
                ui,
                &mut body.json,
                ("http-json", id),
                "JSON body",
                18,
                Language::Json,
                Some(vars),
            );
        }
        BodyMode::Text => {
            code_area(
                ui,
                &mut body.text,
                ("http-text", id),
                "Text body",
                18,
                Language::Plain,
                Some(vars),
            );
        }
        BodyMode::Xml => {
            code_area(
                ui,
                &mut body.xml,
                ("http-xml", id),
                "XML body",
                18,
                Language::Xml,
                Some(vars),
            );
        }
        BodyMode::Sparql => {
            code_area(
                ui,
                &mut body.sparql,
                ("http-sparql", id),
                "SPARQL body",
                18,
                Language::Plain,
                Some(vars),
            );
        }
        BodyMode::FormUrlEncoded => {
            kv_table(ui, (id, "form"), &mut body.form_urlencoded, "field", false);
        }
        BodyMode::MultipartForm => multipart(ui, id, &mut body.multipart),
        BodyMode::GraphQl => {
            ui.horizontal(|ui| {
                label(ui, "Query");
                ui.add_space(space::S4);
                if fetching {
                    let _ = Spinner::show(ui, 14.0);
                } else if Button::new("Fetch Schema")
                    .icon(IconId::Refresh)
                    .kind(ButtonKind::Ghost)
                    .show(ui)
                    .clicked()
                {
                    actions.push(ViewAction::FetchSchema);
                }
                match &schema {
                    Some(Ok(s)) => {
                        ui.label(
                            egui::RichText::new(format!(
                                "Schema: {} types · Ctrl+Space completes",
                                s.types.len()
                            ))
                            .size(typography::SMALL)
                            .color(p.text_muted),
                        );
                    }
                    Some(Err(e)) => {
                        ui.label(
                            egui::RichText::new(e)
                                .size(typography::SMALL)
                                .color(p.error),
                        );
                    }
                    None => {}
                }
            });
            super::graphql_editor::show(
                ui,
                &mut body.graphql_query,
                egui::Id::new(("http-gql", id)),
                schema
                    .as_ref()
                    .and_then(|s| s.as_ref().ok())
                    .map(|s| s.as_ref()),
            );
            ui.add_space(space::S3);
            label(ui, "Variables (JSON)");
            code_area(
                ui,
                &mut body.graphql_variables,
                ("http-gql-vars", id),
                "GraphQL variables",
                6,
                Language::Json,
                Some(vars),
            );
        }
        BodyMode::File => {
            if body.files.is_empty() {
                body.files.push(FileBody {
                    selected: true,
                    ..FileBody::default()
                });
            }
            let index = body.files.iter().position(|f| f.selected).unwrap_or(0);
            let file = &mut body.files[index];
            text_field(
                ui,
                "File",
                &mut file.path,
                "Path, absolute or from the collection",
                (id, "file-path"),
            );
            text_field(
                ui,
                "Content type",
                &mut file.content_type,
                "From the extension",
                (id, "file-ct"),
            );
        }
        BodyMode::Other(mode) => {
            ui.label(
                egui::RichText::new(format!(
                    "The \"{mode}\" body is kept as it is; the IDE does not edit it."
                ))
                .color(p.text_muted),
            );
        }
    }
}

fn multipart(ui: &mut egui::Ui, id: u64, fields: &mut Vec<MultipartField>) {
    let columns = Columns::new(ui, 260.0, 80.0, 1);
    let mut remove = None;
    if !fields.is_empty() {
        columns.header(ui, "Name", "Type", "Value");
    }
    for (i, field) in fields.iter_mut().enumerate() {
        Columns::row(ui, |ui| {
            tick(ui, &mut field.enabled, &format!("Enable field {}", i + 1));
            TextInput::new(&mut field.name)
                .label(format!("Field {} name", i + 1))
                .hint("Name")
                .id_salt(("http-mp-name", id, i))
                .width(columns.name)
                .show(ui);
            let mut kind = usize::from(field.is_file);
            let response = Select::new(("http-mp-kind", id, i), &mut kind, &["Text", "File"])
                .width(columns.middle)
                .show(ui);
            name(ui, &response, format!("Field {} type", i + 1));
            if response.changed() {
                field.is_file = kind == 1;
            }
            if field.is_file {
                let mut path = field.files.first().cloned().unwrap_or_default();
                if TextInput::new(&mut path)
                    .label(format!("Field {} file", i + 1))
                    .hint("Path, absolute or from the collection")
                    .id_salt(("http-mp-file", id, i))
                    .width(columns.value)
                    .show(ui)
                    .changed()
                {
                    field.files = vec![path];
                }
            } else {
                TextInput::new(&mut field.value)
                    .label(format!("Field {} value", i + 1))
                    .hint("Value")
                    .id_salt(("http-mp-value", id, i))
                    .width(columns.value)
                    .show(ui);
            }
            if IconButton::new(IconId::Trash, format!("Remove field {}", i + 1))
                .show(ui)
                .clicked()
            {
                remove = Some(i);
            }
        });
    }
    if let Some(i) = remove {
        fields.remove(i);
    }
    ui.add_space(space::S2);
    ui.horizontal(|ui| {
        if Button::new("Add Text Field")
            .icon(IconId::Plus)
            .kind(ButtonKind::Ghost)
            .show(ui)
            .clicked()
        {
            fields.push(MultipartField {
                enabled: true,
                ..MultipartField::default()
            });
        }
        if Button::new("Add File Field")
            .icon(IconId::Plus)
            .kind(ButtonKind::Ghost)
            .show(ui)
            .clicked()
        {
            fields.push(MultipartField {
                enabled: true,
                is_file: true,
                ..MultipartField::default()
            });
        }
    });
}

/// Where an auth editor is and what it offers.
pub(crate) struct AuthPlace<'a> {
    pub id: u64,
    pub vars: &'a Vars,
    pub root: Option<&'a std::path::Path>,
    pub tokens: &'a std::collections::HashMap<String, phpide_http::oauth2::Token>,
    pub fetching: bool,
    /// Get Token / Clear Token (a request tab's).
    pub token_actions: bool,
    /// Inherit is offered (a request's or a folder's auth).
    pub inherit: bool,
}

/// The auth of a request, a folder or the collection.
pub(crate) fn auth_editor(
    ui: &mut egui::Ui,
    auth: &mut Auth,
    place: &AuthPlace,
    actions: &mut Vec<ViewAction>,
) {
    let (id, vars, root, tokens, fetching) = (
        place.id,
        place.vars,
        place.root,
        place.tokens,
        place.fetching,
    );
    let p = crate::design::current(ui.ctx()).palette;
    let modes: Vec<(&str, AuthMode)> = AUTH_MODES
        .iter()
        .filter(|(_, m)| place.inherit || *m != AuthMode::Inherit)
        .cloned()
        .collect();
    field(ui, "Type", |ui| {
        let unknown = format!("{} (not editable)", auth.mode.bru_name());
        if select_by(
            ui,
            ("http-auth-mode", id),
            &mut auth.mode,
            &modes,
            200.0,
            &unknown,
        ) {
            match auth.mode {
                AuthMode::Basic if auth.basic.is_none() => {
                    auth.basic = Some(Credentials::default())
                }
                AuthMode::Digest if auth.digest.is_none() => {
                    auth.digest = Some(Credentials::default())
                }
                AuthMode::Bearer if auth.bearer.is_none() => auth.bearer = Some(String::new()),
                AuthMode::ApiKey if auth.apikey.is_none() => {
                    auth.apikey = Some(ApiKey {
                        placement: "header".into(),
                        ..ApiKey::default()
                    })
                }
                AuthMode::OAuth2 if auth.oauth2.is_none() => {
                    auth.oauth2 = Some(OAuth2 {
                        grant_type: "client_credentials".into(),
                        credentials_placement: "body".into(),
                        token_placement: "header".into(),
                        token_header_prefix: "Bearer".into(),
                        auto_fetch_token: true,
                        auto_refresh_token: true,
                        ..OAuth2::default()
                    })
                }
                // Bruno's defaults for a new OAuth 1.
                AuthMode::OAuth1 if auth.oauth1.is_none() => {
                    auth.oauth1 = Some(OAuth1 {
                        signature_method: "HMAC-SHA1".into(),
                        version: "1.0".into(),
                        placement: "header".into(),
                        ..OAuth1::default()
                    })
                }
                AuthMode::AwsV4 if auth.awsv4.is_none() => auth.awsv4 = Some(AwsV4::default()),
                AuthMode::Ntlm if auth.ntlm.is_none() => auth.ntlm = Some(Ntlm::default()),
                AuthMode::Wsse if auth.wsse.is_none() => auth.wsse = Some(Credentials::default()),
                AuthMode::EdgeGrid if auth.edgegrid.is_none() => {
                    auth.edgegrid = Some(EdgeGrid::default())
                }
                _ => {}
            }
        }
    });
    match auth.mode.clone() {
        AuthMode::Inherit => {
            ui.label(
                egui::RichText::new("Uses the auth of the folder or the collection.")
                    .color(p.text_muted),
            );
        }
        AuthMode::None => {}
        AuthMode::Basic => {
            let c = auth.basic.get_or_insert_with(Credentials::default);
            text_field(ui, "Username", &mut c.username, "", (id, "basic-user"));
            text_field(ui, "Password", &mut c.password, "", (id, "basic-password"));
        }
        AuthMode::Bearer => {
            let t = auth.bearer.get_or_insert_with(String::new);
            text_field(ui, "Token", t, "{{token}}", (id, "bearer"));
        }
        AuthMode::Digest => {
            let c = auth.digest.get_or_insert_with(Credentials::default);
            text_field(ui, "Username", &mut c.username, "", (id, "digest-user"));
            text_field(ui, "Password", &mut c.password, "", (id, "digest-password"));
        }
        AuthMode::ApiKey => {
            let k = auth.apikey.get_or_insert_with(ApiKey::default);
            text_field(ui, "Key", &mut k.key, "X-API-Key", (id, "apikey-key"));
            text_field(
                ui,
                "Value",
                &mut k.value,
                "{{apiKey}}",
                (id, "apikey-value"),
            );
            field(ui, "Add to", |ui| {
                let mut placement = k.placement.clone();
                if select_by(
                    ui,
                    ("http-apikey-in", id),
                    &mut placement,
                    &[
                        ("Header", "header".to_string()),
                        ("Query Params", "queryparams".to_string()),
                    ],
                    160.0,
                    "Header",
                ) {
                    k.placement = placement;
                }
            });
        }
        AuthMode::OAuth2 => {
            let o = auth.oauth2.get_or_insert_with(OAuth2::default);
            field(ui, "Grant type", |ui| {
                let options: Vec<(&str, String)> =
                    GRANTS.iter().map(|(l, v)| (*l, v.to_string())).collect();
                let mut grant = o.grant_type.clone();
                if select_by(ui, ("http-grant", id), &mut grant, &options, 220.0, "Other") {
                    o.grant_type = grant;
                }
            });
            if o.grant_type == "authorization_code" {
                text_field(
                    ui,
                    "Authorization URL",
                    &mut o.authorization_url,
                    "https://…/authorize",
                    (id, "o-auth-url"),
                );
                text_field(
                    ui,
                    "Callback URL",
                    &mut o.callback_url,
                    "http://127.0.0.1:8765/callback",
                    (id, "o-callback"),
                );
            }
            text_field(
                ui,
                "Access token URL",
                &mut o.access_token_url,
                "https://…/token",
                (id, "o-token-url"),
            );
            text_field(ui, "Client ID", &mut o.client_id, "", (id, "o-client-id"));
            text_field(
                ui,
                "Client secret",
                &mut o.client_secret,
                "",
                (id, "o-client-secret"),
            );
            if o.grant_type == "password" {
                text_field(ui, "Username", &mut o.username, "", (id, "o-user"));
                text_field(ui, "Password", &mut o.password, "", (id, "o-password"));
            }
            text_field(ui, "Scope", &mut o.scope, "read write", (id, "o-scope"));
            if o.grant_type == "authorization_code" {
                field(ui, "PKCE", |ui| {
                    tick(ui, &mut o.pkce, "Use PKCE");
                });
            }
            field(ui, "Client credentials in", |ui| {
                let mut placement = if o.credentials_placement.is_empty() {
                    "body".to_string()
                } else {
                    o.credentials_placement.clone()
                };
                if select_by(
                    ui,
                    ("http-o-cred", id),
                    &mut placement,
                    &[
                        ("Request Body", "body".to_string()),
                        ("Basic Auth Header", "basic_auth_header".to_string()),
                    ],
                    200.0,
                    "Request Body",
                ) {
                    o.credentials_placement = placement;
                }
            });
            field(ui, "Token in", |ui| {
                let mut placement = if o.token_placement.is_empty() {
                    "header".to_string()
                } else {
                    o.token_placement.clone()
                };
                if select_by(
                    ui,
                    ("http-o-place", id),
                    &mut placement,
                    &[("Header", "header".to_string()), ("URL", "url".to_string())],
                    160.0,
                    "Header",
                ) {
                    o.token_placement = placement;
                }
            });
            if o.token_placement != "url" {
                text_field(
                    ui,
                    "Header prefix",
                    &mut o.token_header_prefix,
                    "Bearer",
                    (id, "o-prefix"),
                );
            }
            ui.add_space(space::S3);
            let cfg = phpide_http::prepare::interpolate_oauth2(o, vars);
            let current = root
                .and_then(|root| tokens.get(&phpide_http::oauth2::cache_key(root, &cfg)))
                .cloned();
            ui.horizontal(|ui| {
                ui.add_space(150.0);
                if !place.token_actions {
                    ui.label(
                        egui::RichText::new("Requests get the token when they are sent.")
                            .color(p.text_muted),
                    );
                } else if fetching {
                    let _ = Spinner::show(ui, 14.0);
                    ui.label("Getting a token…");
                } else if Button::new("Get Token")
                    .kind(ButtonKind::Secondary)
                    .show(ui)
                    .clicked()
                {
                    actions.push(ViewAction::GetToken);
                }
                if place.token_actions
                    && current.is_some()
                    && Button::new("Clear Token")
                        .kind(ButtonKind::Ghost)
                        .show(ui)
                        .clicked()
                {
                    actions.push(ViewAction::ClearToken);
                }
            });
            match current {
                Some(t) => {
                    let left = t
                        .expires_at
                        .and_then(|at| at.duration_since(std::time::SystemTime::now()).ok())
                        .map(|d| format!(", expires in {} min", d.as_secs() / 60))
                        .unwrap_or_default();
                    let shown: String = t.access_token.chars().take(24).collect();
                    ui.label(
                        egui::RichText::new(format!("Token: {shown}…{left}"))
                            .monospace()
                            .color(p.success),
                    );
                }
                None => {
                    ui.label(
                        egui::RichText::new("No token yet: Send gets one first.")
                            .color(p.text_muted),
                    );
                }
            }
        }
        AuthMode::OAuth1 => oauth1_editor(ui, auth.oauth1.get_or_insert_with(OAuth1::default), id),
        AuthMode::AwsV4 => {
            let a = auth.awsv4.get_or_insert_with(AwsV4::default);
            text_field(
                ui,
                "Access Key ID",
                &mut a.access_key_id,
                "",
                (id, "aws-key"),
            );
            text_field(
                ui,
                "Secret Access Key",
                &mut a.secret_access_key,
                "",
                (id, "aws-secret"),
            );
            text_field(
                ui,
                "Session Token",
                &mut a.session_token,
                "",
                (id, "aws-token"),
            );
            text_field(
                ui,
                "Service",
                &mut a.service,
                "s3, execute-api…",
                (id, "aws-service"),
            );
            text_field(ui, "Region", &mut a.region, "us-east-1", (id, "aws-region"));
            text_field(
                ui,
                "Profile Name",
                &mut a.profile_name,
                "",
                (id, "aws-profile"),
            );
            note(
                ui,
                "With a profile, the keys come from ~/.aws: its keys, a credential_process, \
                 a role assumed with STS (the MFA code asked for), SSO (after aws sso login), \
                 the container's or the instance's. Without keys nor profile: the environment, \
                 AWS_PROFILE, the container, the instance (as the AWS SDKs).",
            );
        }
        AuthMode::Ntlm => {
            let n = auth.ntlm.get_or_insert_with(Ntlm::default);
            text_field(
                ui,
                "Username",
                &mut n.username,
                "user or DOMAIN\\user",
                (id, "ntlm-user"),
            );
            text_field(ui, "Password", &mut n.password, "", (id, "ntlm-password"));
            text_field(ui, "Domain", &mut n.domain, "", (id, "ntlm-domain"));
            note(
                ui,
                "NTLM authenticates the connection: the request goes with HTTP/1.1. \
                 NTLMv1 only if allowed (HTTP Client Preferences).",
            );
        }
        AuthMode::Wsse => {
            let c = auth.wsse.get_or_insert_with(Credentials::default);
            text_field(ui, "Username", &mut c.username, "", (id, "wsse-user"));
            text_field(ui, "Password", &mut c.password, "", (id, "wsse-password"));
        }
        AuthMode::EdgeGrid => {
            let g = auth.edgegrid.get_or_insert_with(EdgeGrid::default);
            text_field(
                ui,
                "Access Token",
                &mut g.access_token,
                "",
                (id, "eg-access"),
            );
            text_field(
                ui,
                "Client Token",
                &mut g.client_token,
                "",
                (id, "eg-client"),
            );
            text_field(
                ui,
                "Client Secret",
                &mut g.client_secret,
                "",
                (id, "eg-secret"),
            );
            text_field(
                ui,
                "Base URL",
                &mut g.base_url,
                "https://akab-….luna.akamaiapis.net",
                (id, "eg-base"),
            );
            text_field(
                ui,
                "Headers to Sign",
                &mut g.headers_to_sign,
                "X-Header1, X-Header2",
                (id, "eg-headers"),
            );
            text_field(
                ui,
                "Max Body Size",
                &mut g.max_body_size,
                "131072",
                (id, "eg-max"),
            );
            text_field(ui, "Nonce", &mut g.nonce, "random", (id, "eg-nonce"));
            text_field(
                ui,
                "Timestamp",
                &mut g.timestamp,
                "now",
                (id, "eg-timestamp"),
            );
        }
        AuthMode::Other(_) => {
            ui.label(
                egui::RichText::new(
                    "The IDE does not know this auth: it is kept in the file and the request \
                     goes without it.",
                )
                .color(p.warning),
            );
        }
    }
}

/// A muted line under a form.
pub(crate) fn note(ui: &mut egui::Ui, text: &str) {
    let p = crate::design::current(ui.ctx()).palette;
    ui.horizontal(|ui| {
        ui.add_space(150.0);
        ui.label(
            egui::RichText::new(text)
                .size(typography::SMALL)
                .color(p.text_muted),
        );
    });
}

/// OAuth 1.0's fields, as Bruno has them.
fn oauth1_editor(ui: &mut egui::Ui, o: &mut OAuth1, id: u64) {
    text_field(ui, "Consumer Key", &mut o.consumer_key, "", (id, "o1-key"));
    field(ui, "Signature Method", |ui| {
        let options: Vec<(&str, String)> = OAUTH1_METHODS
            .iter()
            .map(|(l, v)| (*l, v.to_string()))
            .collect();
        let mut method = if o.signature_method.is_empty() {
            "HMAC-SHA1".to_string()
        } else {
            o.signature_method.clone()
        };
        if select_by(
            ui,
            ("http-o1-method", id),
            &mut method,
            &options,
            200.0,
            "HMAC-SHA1",
        ) {
            o.signature_method = method;
        }
    });
    if o.signature_method.starts_with("RSA-") {
        field(ui, "Private Key", |ui| {
            let mut file = o.private_key_file;
            if select_by(
                ui,
                ("http-o1-key-type", id),
                &mut file,
                &[("Text", false), ("File", true)],
                120.0,
                "Text",
            ) {
                o.private_key_file = file;
            }
        });
        if o.private_key_file {
            text_field(
                ui,
                "Key File",
                &mut o.private_key,
                "keys/private.pem (from the collection)",
                (id, "o1-key-file"),
            );
        } else {
            ui.horizontal(|ui| {
                ui.add_space(150.0);
                ui.vertical(|ui| {
                    code_area(
                        ui,
                        &mut o.private_key,
                        ("http-o1-pem", id),
                        "Private key (PEM)",
                        4,
                        Language::Plain,
                        None,
                    );
                });
            });
            ui.add_space(space::S2);
        }
        text_field(
            ui,
            "Key Passphrase",
            &mut o.private_key_passphrase,
            "for an encrypted key",
            (id, "o1-passphrase"),
        );
    } else {
        text_field(
            ui,
            "Consumer Secret",
            &mut o.consumer_secret,
            "",
            (id, "o1-secret"),
        );
    }
    text_field(
        ui,
        "Access Token",
        &mut o.access_token,
        "",
        (id, "o1-token"),
    );
    text_field(
        ui,
        "Token Secret",
        &mut o.token_secret,
        "",
        (id, "o1-token-secret"),
    );
    text_field(
        ui,
        "Callback URL",
        &mut o.callback_url,
        "",
        (id, "o1-callback"),
    );
    text_field(ui, "Verifier", &mut o.verifier, "", (id, "o1-verifier"));
    text_field(
        ui,
        "Timestamp",
        &mut o.timestamp,
        "now",
        (id, "o1-timestamp"),
    );
    text_field(ui, "Nonce", &mut o.nonce, "random", (id, "o1-nonce"));
    text_field(ui, "Version", &mut o.version, "1.0", (id, "o1-version"));
    text_field(ui, "Realm", &mut o.realm, "", (id, "o1-realm"));
    field(ui, "Add params to", |ui| {
        let mut placement = if o.placement.is_empty() {
            "header".to_string()
        } else {
            o.placement.clone()
        };
        if select_by(
            ui,
            ("http-o1-place", id),
            &mut placement,
            &[
                ("Header", "header".to_string()),
                ("Query Params", "query".to_string()),
                ("Body", "body".to_string()),
            ],
            160.0,
            "Header",
        ) {
            o.placement = placement;
        }
    });
    field(ui, "Body hash", |ui| {
        tick(ui, &mut o.include_body_hash, "Include body hash");
    });
}

/// A table of `vars` (name, value, enabled) edited as key/value rows.
pub(crate) fn var_table(ui: &mut egui::Ui, id: (u64, &str), vars: &mut Vec<Variable>, what: &str) {
    let mut rows: Vec<KeyValue> = vars
        .iter()
        .map(|v| KeyValue {
            name: v.name.clone(),
            value: v.value.clone(),
            enabled: v.enabled,
            ..KeyValue::default()
        })
        .collect();
    if kv_table(ui, id, &mut rows, what, false) {
        let old = std::mem::take(vars);
        *vars = rows
            .into_iter()
            .enumerate()
            .map(|(i, kv)| {
                let mut v = old.get(i).cloned().unwrap_or_default();
                v.name = kv.name;
                v.value = kv.value;
                v.enabled = kv.enabled;
                v
            })
            .collect();
    }
}

/// What scripts can use, under the script editors.
pub(crate) fn script_help(ui: &mut egui::Ui) {
    let p = crate::design::current(ui.ctx()).palette;
    ui.add_space(space::S2);
    ui.label(
        egui::RichText::new(
            "Bruno's script API: req, res, bru (getVar/setVar, getEnvVar/setEnvVar, sendRequest, runRequest, cookies, runner…), test, expect (Chai, with chai.use plugins), assert and console. require() loads npm packages from the collection's node_modules, its own .js files and Node's built-in modules (fs kept to the collection's folder); axios and fetch use the IDE's connection settings.",
        )
        .size(typography::SMALL)
        .color(p.text_muted),
    );
}

fn scripts(ui: &mut egui::Ui, tab: &mut RequestTab) {
    let id = tab.id;
    label(
        ui,
        "Pre-request — before the request is sent; req changes it",
    );
    code_area(
        ui,
        &mut tab.file.value.script_req,
        ("http-script-req", id),
        "Pre-request script",
        9,
        Language::JavaScript,
        None,
    );
    ui.add_space(space::S4);
    label(ui, "Post-response — after the response (res)");
    code_area(
        ui,
        &mut tab.file.value.script_res,
        ("http-script-res", id),
        "Post-response script",
        9,
        Language::JavaScript,
        None,
    );
    script_help(ui);
}

fn tests(ui: &mut egui::Ui, tab: &mut RequestTab) {
    let id = tab.id;
    label(
        ui,
        "Tests — test(name, fn) with expect, after the assertions",
    );
    code_area(
        ui,
        &mut tab.file.value.tests,
        ("http-tests", id),
        "Tests",
        16,
        Language::JavaScript,
        None,
    );
    script_help(ui);
}

/// Bruno's declarative assertions: expression, operator, value.
fn assertions(ui: &mut egui::Ui, tab: &mut RequestTab) {
    let id = tab.id;
    label(
        ui,
        "Assertions on the response: res.status, res.body.id, res('items[0].sku'), res.headers['content-type']…",
    );
    let columns = Columns::new(ui, 340.0, 130.0, 1);
    let (expr_w, op_w, value_w) = (columns.name, columns.middle, columns.value);
    let mut remove = None;
    let list = &mut tab.file.value.assertions;
    if !list.is_empty() {
        columns.header(ui, "Expression", "Operator", "Value");
    }
    for (i, a) in list.iter_mut().enumerate() {
        Columns::row(ui, |ui| {
            tick(ui, &mut a.enabled, &format!("Enable assertion {}", i + 1));
            TextInput::new(&mut a.expression)
                .label(format!("Assertion {} expression", i + 1))
                .hint("res.status")
                .id(row_ids(("http-assert", id), i).0)
                .width(expr_w)
                .show(ui);
            let (op, mut value) = {
                let (op, value) = a.operator();
                (op.to_string(), value.unwrap_or_default().to_string())
            };
            let mut index = ASSERT_OPERATORS.iter().position(|o| *o == op).unwrap_or(0);
            let response = Select::new(("http-assert-op", id, i), &mut index, &ASSERT_OPERATORS)
                .width(op_w)
                .show(ui);
            name(ui, &response, format!("Assertion {} operator", i + 1));
            let mut changed = response.changed();
            let operator = ASSERT_OPERATORS[index];
            if UNARY_ASSERT_OPERATORS.contains(&operator) {
                let height = crate::design::current(ui.ctx()).metrics.control;
                ui.allocate_exact_size(egui::vec2(value_w, height), egui::Sense::hover());
            } else {
                changed |= TextInput::new(&mut value)
                    .label(format!("Assertion {} value", i + 1))
                    .hint("200")
                    .id(row_ids(("http-assert", id), i).1)
                    .width(value_w)
                    .show(ui)
                    .changed();
            }
            if changed {
                a.value = Assertion::compose(operator, Some(&value))
                    .trim_end()
                    .to_string();
            }
            if IconButton::new(IconId::Trash, format!("Remove assertion {}", i + 1))
                .show(ui)
                .clicked()
            {
                remove = Some(i);
            }
        });
    }
    if let Some(i) = remove {
        list.remove(i);
    }
    ui.add_space(space::S2);
    if Button::new("Add Assertion")
        .icon(IconId::Plus)
        .kind(ButtonKind::Secondary)
        .show(ui)
        .clicked()
    {
        list.push(Assertion {
            expression: "res.status".into(),
            value: "eq 200".into(),
            enabled: true,
            ..Assertion::default()
        });
    }
}

fn variables(ui: &mut egui::Ui, tab: &mut RequestTab, vars: &Vars, actions: &mut Vec<ViewAction>) {
    let id = tab.id;
    let p = crate::design::current(ui.ctx()).palette;
    label(ui, "Request variables (before the request)");
    var_table(ui, (id, "vars"), &mut tab.file.value.vars_req, "variable");
    ui.add_space(space::S4);
    label(
        ui,
        "Post-response variables (expressions on res, set as runtime variables after the response)",
    );
    var_table(
        ui,
        (id, "vars-res"),
        &mut tab.file.value.vars_res,
        "post-response variable",
    );
    ui.add_space(space::S5);
    ui.horizontal(|ui| {
        label(ui, "Variables in force (by precedence)");
        let runtime = vars
            .all()
            .iter()
            .any(|(_, _, scope)| *scope == phpide_http::vars::Scope::Runtime);
        if runtime
            && Button::new("Clear Runtime Variables")
                .kind(ButtonKind::Ghost)
                .show(ui)
                .clicked()
        {
            actions.push(ViewAction::ClearRuntime);
        }
    });
    egui::Grid::new(("http-vars-grid", id))
        .num_columns(3)
        .spacing([space::S5, space::S2])
        .show(ui, |ui| {
            for (name, value, scope) in vars.all() {
                ui.label(egui::RichText::new(&name).monospace());
                let shown = if vars.is_secret(&name) {
                    "••••••".to_string()
                } else {
                    value
                };
                ui.label(
                    egui::RichText::new(shown)
                        .monospace()
                        .color(p.text_secondary),
                );
                ui.label(
                    egui::RichText::new(scope.label())
                        .size(typography::SMALL)
                        .color(p.text_muted),
                );
                ui.end_row();
            }
        });
}

/// The responses saved with the request ("Save as Example"): a list, and
/// the one open with the request that got it, its status, headers and body.
fn examples(ui: &mut egui::Ui, tab: &mut RequestTab, actions: &mut Vec<ViewAction>) {
    let theme = crate::design::current(ui.ctx());
    let p = theme.palette;
    let id = tab.id;
    let list = &tab.file.value.examples;
    if list.is_empty() {
        crate::design::components::EmptyState::new(IconId::Example, "No saved examples")
            .description(
                "Send the request, then Save as Example (the save button of the response) keeps the response here.",
            )
            .show(ui);
        return;
    }
    let open = tab.example.filter(|i| *i < list.len()).unwrap_or(0);
    let status_color = |status: Option<u16>| match status {
        Some(200..=299) => p.success,
        Some(300..=399) => p.warning,
        Some(_) => p.error,
        None => p.text_muted,
    };
    let mut chosen = None;
    for (i, e) in list.iter().enumerate() {
        let status = e
            .response
            .status
            .map(|s| format!("{s} {}", e.response.status_text))
            .unwrap_or_default();
        let row = crate::design::components::ListRow::new(&e.name)
            .icon(IconId::Example, status_color(e.response.status))
            .trailing(status.trim())
            .selected(i == open)
            .show(ui);
        if row.clicked() {
            chosen = Some(i);
        }
    }
    let open = chosen.unwrap_or(open);
    tab.example = Some(open);
    let Some(e) = tab.file.value.examples.get(open) else {
        return;
    };
    ui.add_space(space::S4);
    ui.separator();
    ui.add_space(space::S3);
    // The name, written to the file when the field is left.
    let key = egui::Id::new(("http-example-name", id, open));
    let mut name_text = ui
        .data(|d| d.get_temp::<String>(key))
        .unwrap_or_else(|| e.name.clone());
    ui.horizontal(|ui| {
        let response = TextInput::new(&mut name_text)
            .label("Example name")
            .id_salt(("http-example-name-field", id, open))
            .width((ui.available_width() - 250.0).max(160.0))
            .show(ui);
        if response.changed() {
            ui.data_mut(|d| d.insert_temp(key, name_text.clone()));
        }
        if response.lost_focus() {
            ui.data_mut(|d| d.remove::<String>(key));
            if name_text.trim() != e.name && !name_text.trim().is_empty() {
                actions.push(ViewAction::RenameExample(
                    open,
                    name_text.trim().to_string(),
                ));
            }
        }
        if Button::new("Copy Response")
            .icon(IconId::Copy)
            .kind(ButtonKind::Ghost)
            .show(ui)
            .clicked()
        {
            ui.ctx().copy_text(e.response.body.clone());
        }
        if Button::new("Delete")
            .icon(IconId::Trash)
            .kind(ButtonKind::Ghost)
            .show(ui)
            .clicked()
        {
            actions.push(ViewAction::DeleteExample(open));
        }
    });
    ui.add_space(space::S3);
    let mono = |text: &str, color| egui::RichText::new(text).monospace().color(color);
    ui.horizontal_wrapped(|ui| {
        ui.label(mono(
            &e.request.method,
            super::method_color(&theme, &e.request.method),
        ));
        ui.label(mono(&e.request.url, p.text_primary));
    });
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    let colors = super::highlight::Palette::of(ui.ctx(), font);
    let read_only = |ui: &mut egui::Ui, text: &str, language: Language, salt: &str, label: &str| {
        let mut layouter =
            super::highlight::layouter(language, super::highlight::Marks::default(), &colors, true);
        let mut shown = text;
        let response = ui.add(
            egui::TextEdit::multiline(&mut shown)
                .id_salt(("http-example", id, open, salt))
                .code_editor()
                .desired_width(f32::INFINITY)
                .desired_rows(1)
                .layouter(&mut layouter),
        );
        name(ui, &response, label);
    };
    let body_language = |mode: &BodyMode| match mode {
        BodyMode::Json | BodyMode::GraphQl => Language::Json,
        BodyMode::Xml => Language::Xml,
        _ => Language::Plain,
    };
    let request_body = match &e.request.body.mode {
        BodyMode::Json => e.request.body.json.clone(),
        BodyMode::Xml => e.request.body.xml.clone(),
        BodyMode::Text => e.request.body.text.clone(),
        BodyMode::Sparql => e.request.body.sparql.clone(),
        BodyMode::GraphQl => e.request.body.graphql_query.clone(),
        BodyMode::FormUrlEncoded => e
            .request
            .body
            .form_urlencoded
            .iter()
            .filter(|kv| kv.enabled)
            .map(|kv| format!("{}={}", kv.name, kv.value))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    };
    if !request_body.trim().is_empty() {
        ui.add_space(space::S2);
        label(ui, "Request body");
        read_only(
            ui,
            &request_body,
            body_language(&e.request.body.mode),
            "request",
            "Example request body",
        );
    }
    ui.add_space(space::S4);
    ui.horizontal(|ui| {
        label(ui, "Response");
        if let Some(status) = e.response.status {
            ui.label(
                egui::RichText::new(format!("{status} {}", e.response.status_text))
                    .strong()
                    .color(status_color(Some(status))),
            );
        }
    });
    if !e.response.headers.is_empty() {
        egui::Grid::new(("http-example-headers", id, open))
            .num_columns(2)
            .spacing([space::S5, space::S1])
            .show(ui, |ui| {
                for (k, v) in &e.response.headers {
                    ui.label(mono(k, p.text_secondary));
                    ui.label(mono(v, p.text_primary));
                    ui.end_row();
                }
            });
        ui.add_space(space::S3);
    }
    if e.response.body_type == "binary" {
        binary_example(ui, (id, open), &e.response);
    } else if !e.response.body.is_empty() {
        let language = match e.response.body_type.as_str() {
            "json" => Language::Json,
            "xml" => Language::Xml,
            "html" => Language::Html,
            _ => Language::Plain,
        };
        read_only(
            ui,
            &e.response.body,
            language,
            "response",
            "Example response body",
        );
    }
}

fn settings(
    ui: &mut egui::Ui,
    tab: &mut RequestTab,
    verify_tls: &mut bool,
    actions: &mut Vec<ViewAction>,
) {
    let id = tab.id;
    let s = &mut tab.file.value.settings;
    let mut timeout = s
        .timeout
        .filter(|t| *t > 0)
        .map(|t| t.to_string())
        .unwrap_or_default();
    if text_field(
        ui,
        "Timeout (ms)",
        &mut timeout,
        "No limit",
        (id, "timeout"),
    ) {
        s.timeout = timeout.trim().parse::<i64>().ok().or(Some(0));
    }
    field(ui, "Follow redirects", |ui| {
        let mut follow = s.follow_redirects.unwrap_or(true);
        if tick(ui, &mut follow, "Follow redirects") {
            s.follow_redirects = Some(follow);
        }
    });
    let mut max = s.max_redirects.unwrap_or(5).to_string();
    if text_field(ui, "Max redirects", &mut max, "5", (id, "max-redirects")) {
        if let Ok(n) = max.trim().parse::<i64>() {
            s.max_redirects = Some(n.clamp(0, 50));
        }
    }
    // The request's own HTTP version, over the collection's (L-22).
    field(ui, "HTTP version", |ui| {
        let mut version = s
            .http_version
            .as_deref()
            .and_then(phpide_http::client::HttpVersion::parse);
        if super::transport::version_select(
            ui,
            ("http-request-version", id),
            &mut version,
            Some("collection"),
        ) {
            s.http_version = version.map(|v| v.as_str().to_string());
        }
    });
    ui.add_space(space::S5);
    label(
        ui,
        "The collection's (every request of it, kept by the IDE)",
    );
    field(ui, "Verify TLS certificates", |ui| {
        tick(ui, verify_tls, "Verify TLS certificates");
    });
    let p = crate::design::current(ui.ctx()).palette;
    ui.horizontal_wrapped(|ui| {
        ui.label(
            egui::RichText::new(
                "The proxy, CA certificates and client certificates are the collection's \
                 (Collection Settings) or the HTTP Client's preferences.",
            )
            .size(typography::SMALL)
            .color(p.text_muted),
        );
        if Button::new("Preferences…")
            .kind(ButtonKind::Ghost)
            .show(ui)
            .clicked()
        {
            actions.push(ViewAction::Preferences);
        }
    });
}

fn apply(app: &mut PhpIdeApp, ctx: &egui::Context, index: usize, action: ViewAction) {
    match action {
        ViewAction::Send => super::send_tab(app, index),
        ViewAction::Cancel => {
            if let Some(tab) = app.http.tabs.tabs.get_mut(index) {
                tab.cancel();
            }
        }
        ViewAction::Save => super::save_tab(app, index),
        ViewAction::Copy(kind) => {
            let text = super::copy_as(app, index, kind);
            match text {
                Ok(text) => {
                    ctx.copy_text(text);
                    app.http.status =
                        format!("{} copied", kind.label().trim_start_matches("Copy as "));
                    if let Some(tab) = app.http.tabs.tabs.get_mut(index) {
                        tab.status = app.http.status.clone();
                    }
                }
                Err(e) => {
                    if let Some(tab) = app.http.tabs.tabs.get_mut(index) {
                        tab.status = e;
                    }
                }
            }
        }
        ViewAction::Environment(name) => {
            let Some(root) = app
                .http
                .tabs
                .tabs
                .get(index)
                .and_then(|t| app.http.collection_of(&t.path))
                .map(|c| c.root.clone())
            else {
                return;
            };
            match name {
                Some(n) => {
                    app.http.environments.insert(root, n);
                }
                None => {
                    app.http.environments.remove(&root);
                }
            }
            for tab in &mut app.http.tabs.tabs {
                tab.forget_context();
            }
        }
        ViewAction::Environments => {
            if let Some(root) = app
                .http
                .tabs
                .tabs
                .get(index)
                .and_then(|t| app.http.collection_of(&t.path))
                .map(|c| c.root.clone())
            {
                super::open_environments(app, &root);
            }
        }
        ViewAction::GetToken => super::get_token(app, index),
        ViewAction::ClearToken => super::clear_token(app, index),
        ViewAction::Reveal => {
            if let Some(path) = app.http.tabs.tabs.get(index).map(|t| t.path.clone()) {
                app.tw
                    .set_visible(crate::toolwindows::ToolWindow::HttpClient, true);
                app.http.select_revealed(&path);
            }
        }
        ViewAction::SaveResponse => super::dialogs::open_save_response(app, index),
        ViewAction::SaveExample => super::save_example(app, index),
        ViewAction::RenameExample(at, name) => {
            if let Some(tab) = app.http.tabs.tabs.get_mut(index) {
                let mut examples = tab.file.value.examples.clone();
                if let Some(e) = examples.get_mut(at) {
                    e.name = name;
                    e.source = None;
                    if let Err(error) = tab.save_examples(examples) {
                        tab.status = error;
                    }
                }
            }
        }
        ViewAction::DeleteExample(at) => {
            if let Some(tab) = app.http.tabs.tabs.get_mut(index) {
                tab.confirm_delete_example = Some(at);
            }
        }
        ViewAction::ClearCookies => {
            let root = app
                .http
                .tabs
                .tabs
                .get(index)
                .and_then(|t| app.http.collection_of(&t.path))
                .map(|c| c.root.clone());
            if let Some(root) = root {
                if let Ok(mut jar) = app.http.jar(&root).lock() {
                    jar.clear();
                }
                if let Ok(mut session) = app.http.session.lock() {
                    let _ = session.save(&root);
                }
            }
        }
        ViewAction::VerifyTls(on) => {
            let root = app
                .http
                .tabs
                .tabs
                .get(index)
                .and_then(|t| app.http.collection_of(&t.path))
                .map(|c| c.root.clone());
            if let (Some(root), Ok(mut session)) = (root, app.http.session.lock()) {
                session.set_verify_tls(&root, on);
            }
        }
        ViewAction::GlobalEnvironment(name) => {
            if let Ok(mut session) = app.http.session.lock() {
                session.globals.active = name;
                if let Err(e) = session.save_globals() {
                    app.http.status = e;
                }
            }
            for tab in &mut app.http.tabs.tabs {
                tab.forget_context();
            }
        }
        ViewAction::GlobalEnvironments => super::open_globals(app),
        ViewAction::FetchSchema => super::fetch_schema(app, index),
        ViewAction::Preferences => super::transport::open(app),
        ViewAction::ClearRuntime => {
            let root = app
                .http
                .tabs
                .tabs
                .get(index)
                .and_then(|t| app.http.collection_of(&t.path))
                .map(|c| c.root.clone());
            if let (Some(root), Ok(mut session)) = (root, app.http.session.lock()) {
                session.clear_runtime(&root);
            }
        }
    }
}
