//! The response of a request tab (19.6): status, time and size; the body
//! pretty-printed (JSON, XML, HTML) with search, raw, as a JSON tree that
//! folds, or an image; the headers; the cookies; the assertions, tests,
//! script errors and console of the request's scripts (Phase 20); and the
//! timeline (what was sent, the time of each stage, redirects).

use std::time::Duration;

use eframe::egui;
use phpide_http::cookies::Cookie;
use phpide_http::json::Json;
use phpide_icons::IconId;

use super::request_view::ViewAction;
use super::tabs::{BodyKind, BodyView, Exchange, Outcome, RequestTab, ResponseSection, Results};
use crate::design::components::{
    menu_item, Button, ButtonKind, DataGrid, DataGridState, EmptyState, GridCell, GridSource,
    IconButton, Spinner, TextInput, TreeRow,
};
use crate::design::tokens::{space, typography};

/// Larger texts are shown by lines, only the visible ones laid out (L-26).
const MAX_TEXT: usize = 256 << 10;

pub(crate) fn human_size(bytes: usize) -> String {
    match bytes {
        b if b < 1024 => format!("{b} B"),
        b if b < 1024 * 1024 => format!("{:.1} KB", b as f64 / 1024.0),
        b => format!("{:.1} MB", b as f64 / (1024.0 * 1024.0)),
    }
}

pub(crate) fn human_time(d: Duration) -> String {
    let ms = d.as_secs_f64() * 1000.0;
    if ms < 1.0 {
        format!("{ms:.2} ms")
    } else if ms < 1000.0 {
        format!("{ms:.0} ms")
    } else {
        format!("{:.2} s", ms / 1000.0)
    }
}

fn status_color(p: &crate::design::tokens::Palette, status: u16) -> egui::Color32 {
    match status {
        200..=299 => p.success,
        300..=399 => p.info,
        400..=499 => p.warning,
        _ => p.error,
    }
}

pub(crate) fn show(
    ui: &mut egui::Ui,
    tab: &mut RequestTab,
    jar: &[Cookie],
    actions: &mut Vec<ViewAction>,
) {
    let p = crate::design::current(ui.ctx()).palette;
    if let Some(running) = &tab.running {
        ui.horizontal(|ui| {
            let _ = Spinner::show(ui, 16.0);
            ui.label(format!(
                "Sending… {}",
                human_time(running.started.elapsed())
            ));
            if Button::new("Cancel")
                .kind(ButtonKind::Secondary)
                .show(ui)
                .clicked()
            {
                actions.push(ViewAction::Cancel);
            }
        });
        return;
    }
    match &mut tab.outcome {
        None => {
            EmptyState::new(IconId::HttpRequest, "No response yet")
                .description("Send the request (Ctrl+Enter) to see the response here.")
                .show(ui);
        }
        Some(Outcome::Failed(error)) => {
            ui.horizontal_wrapped(|ui| {
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
                crate::design::components::paint_icon(ui.painter(), rect, IconId::Error, p.error);
                ui.add(
                    egui::Label::new(egui::RichText::new(error.as_str()).color(p.error))
                        .selectable(true),
                );
            });
            if !tab.results.is_empty() {
                ui.add_space(space::S3);
                results(ui, tab.id, &tab.results);
            }
        }
        Some(Outcome::Done(exchange)) => {
            let exchange: &mut Exchange = exchange;
            let r = &exchange.response;
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(format!("{} {}", r.status, r.reason))
                        .strong()
                        .color(status_color(&p, r.status)),
                );
                // The protocol the server answered in (L-22).
                ui.label(egui::RichText::new(&r.version).color(p.text_secondary))
                    .on_hover_text("The protocol the server answered in");
                ui.label(egui::RichText::new(human_time(r.total)).color(p.text_secondary));
                ui.label(
                    egui::RichText::new(human_size(r.body_size() as usize)).color(p.text_secondary),
                );
                if !r.hops.is_empty() {
                    ui.label(
                        egui::RichText::new(format!("{} redirect(s)", r.hops.len()))
                            .size(typography::SMALL)
                            .color(p.text_muted),
                    );
                }
            });
            ui.add_space(space::S2);
            let cookies_set = r.set_cookies().count();
            let has_results = !tab.results.is_empty();
            if !has_results && tab.response_section == ResponseSection::Tests {
                tab.response_section = ResponseSection::Body;
            }
            ui.horizontal(|ui| {
                let (passed, total) = tab.results.score();
                let tests = if total > 0 {
                    format!("Tests {passed}/{total}")
                } else {
                    "Tests".to_string()
                };
                let tone = if tab.results.failed() {
                    p.error
                } else {
                    p.success
                };
                for (section, label) in [
                    (ResponseSection::Body, egui::RichText::new("Body")),
                    (
                        ResponseSection::Headers,
                        egui::RichText::new(format!("Headers {}", r.headers.len())),
                    ),
                    (
                        ResponseSection::Cookies,
                        egui::RichText::new(format!("Cookies {cookies_set}")),
                    ),
                    (
                        ResponseSection::Tests,
                        egui::RichText::new(tests).color(tone),
                    ),
                    (ResponseSection::Timeline, egui::RichText::new("Timeline")),
                ] {
                    if section == ResponseSection::Tests && !has_results {
                        continue;
                    }
                    if ui
                        .selectable_label(tab.response_section == section, label)
                        .clicked()
                    {
                        tab.response_section = section;
                    }
                }
            });
            ui.add_space(space::S2);
            match tab.response_section {
                ResponseSection::Body => body(
                    ui,
                    tab.id,
                    exchange,
                    &mut tab.body_view,
                    &mut tab.search,
                    &mut tab.expanded,
                    actions,
                ),
                ResponseSection::Headers => headers(
                    ui,
                    tab.id,
                    &mut tab.headers_grid,
                    &exchange.response.headers,
                ),
                ResponseSection::Cookies => cookies(ui, exchange, jar, actions),
                ResponseSection::Tests => results(ui, tab.id, &tab.results),
                ResponseSection::Timeline => timeline(ui, tab.id, exchange),
            }
        }
    }
}

/// A check (assertion or test) and how it went.
fn check_row(ui: &mut egui::Ui, passed: bool, name: &str, error: Option<&str>) {
    let p = crate::design::current(ui.ctx()).palette;
    ui.horizontal_wrapped(|ui| {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
        let (icon, color) = if passed {
            (IconId::Success, p.success)
        } else {
            (IconId::Error, p.error)
        };
        crate::design::components::paint_icon(ui.painter(), rect, icon, color);
        ui.add(egui::Label::new(egui::RichText::new(name).monospace()).selectable(true));
        if let Some(error) = error {
            ui.add(egui::Label::new(egui::RichText::new(error).color(p.error)).selectable(true));
        }
    });
}

/// The assertions, tests, script errors and console of the last send.
fn results(ui: &mut egui::Ui, id: u64, results: &Results) {
    let p = crate::design::current(ui.ctx()).palette;
    let heading = |ui: &mut egui::Ui, text: &str| {
        ui.add_space(space::S2);
        ui.label(
            egui::RichText::new(text)
                .size(typography::SMALL)
                .color(p.text_secondary),
        );
    };
    egui::ScrollArea::vertical()
        .id_salt(("http-results", id))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if !results.errors.is_empty() {
                heading(ui, "Script errors");
                for e in &results.errors {
                    let message = match e.line {
                        Some(line) => format!("{} (line {line})", e.message),
                        None => e.message.clone(),
                    };
                    check_row(ui, false, &e.label, Some(&message));
                }
            }
            for (title, list) in [("Assertions", &results.asserts), ("Tests", &results.tests)] {
                if list.is_empty() {
                    continue;
                }
                heading(ui, title);
                for c in list {
                    check_row(ui, c.passed, &c.name, c.error.as_deref());
                }
            }
            if !results.logs.is_empty() {
                heading(ui, "Console");
                for line in &results.logs {
                    let color = match line.level.as_str() {
                        "error" => p.error,
                        "warn" => p.warning,
                        _ => p.text_primary,
                    };
                    ui.add(
                        egui::Label::new(egui::RichText::new(&line.text).monospace().color(color))
                            .selectable(true),
                    );
                }
            }
        });
}

fn body(
    ui: &mut egui::Ui,
    id: u64,
    exchange: &mut Exchange,
    view: &mut BodyView,
    search: &mut String,
    expanded: &mut std::collections::HashSet<String>,
    actions: &mut Vec<ViewAction>,
) {
    let p = crate::design::current(ui.ctx()).palette;
    // Pages of a body kept in a file (and of its pretty form), read in
    // threads.
    if let Some((_, text)) = exchange.pages.as_mut().and_then(|p| p.poll(ui.ctx())) {
        exchange.show_page(false, text);
    }
    if let Some((_, text)) = exchange
        .pretty_pages
        .as_mut()
        .and_then(|p| p.poll(ui.ctx()))
    {
        exchange.show_page(true, text);
    }
    exchange.poll_pretty(ui.ctx());
    // The JSON tree, read in a thread.
    if let Some(rx) = &exchange.json_job {
        match rx.try_recv() {
            Ok(Ok(json)) => {
                exchange.json = Some(json);
                exchange.json_job = None;
            }
            Ok(Err(e)) => {
                exchange.json_error = Some(e);
                exchange.json_job = None;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(50));
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => exchange.json_job = None,
        }
    }
    if exchange.kind == BodyKind::Empty {
        ui.label(egui::RichText::new("The response has no body.").color(p.text_muted));
        return;
    }
    let mut views = vec![(BodyView::Pretty, "Pretty"), (BodyView::Raw, "Raw")];
    if exchange.json.is_some() || exchange.json_later {
        views.push((BodyView::Tree, "Tree"));
    }
    if exchange.kind == BodyKind::Image {
        views.insert(0, (BodyView::Preview, "Preview"));
    }
    if !views.iter().any(|(v, _)| v == view) {
        *view = BodyView::Pretty;
    }
    let raw = *view == BodyView::Raw;
    let paged = exchange.pages.is_some();
    // Pretty JSON of a body in a file: indented into another, in a thread.
    if paged && *view == BodyView::Pretty && exchange.kind == BodyKind::Json {
        exchange.start_pretty(ui.ctx());
    }
    let pretty_paged = !raw && exchange.pretty_pages.is_some();
    let doc = if raw {
        exchange.raw.clone()
    } else {
        exchange.pretty.clone()
    };
    // Where the text shown starts in its file.
    let (base, file) = match (pretty_paged, &exchange.pretty_pages, &exchange.pages) {
        (true, Some(p), _) | (false, _, Some(p)) => (p.base, Some(p.file.clone())),
        _ => (0, None),
    };
    let large = paged || doc.text.len() > MAX_TEXT;
    let text_view = matches!(view, BodyView::Pretty | BodyView::Raw);
    if text_view && large {
        match &file {
            // All of the body, not only the page shown.
            Some(file) => exchange.search.update_file(search, file, ui.ctx()),
            None => exchange.search.update(search, raw, &doc, ui.ctx()),
        }
        exchange.search.landed(&doc, base);
    }
    let mut goto: Option<usize> = None;
    ui.horizontal(|ui| {
        for (v, label) in &views {
            if ui.selectable_label(view == v, *label).clicked() {
                *view = *v;
            }
        }
        // Copy and Save on the right; the search takes the room between.
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let more = IconButton::new(IconId::More, "Response actions").show(ui);
            egui::Popup::menu(&more).show(|ui| {
                ui.set_min_width(220.0);
                if menu_item(ui, Some(IconId::Example), "Save as Example", "", true).clicked() {
                    actions.push(ViewAction::SaveExample);
                    ui.close();
                }
                if menu_item(
                    ui,
                    Some(IconId::Export),
                    "Export Response to File…",
                    "",
                    true,
                )
                .clicked()
                {
                    actions.push(ViewAction::SaveResponse);
                    ui.close();
                }
            });
            // Save keeps the response with the request (Bruno's examples);
            // nothing to choose.
            if IconButton::new(IconId::Save, "Save as Example")
                .show(ui)
                .clicked()
            {
                actions.push(ViewAction::SaveExample);
            }
            if IconButton::new(IconId::Copy, "Copy Response Body")
                .show(ui)
                .clicked()
            {
                ui.ctx().copy_text(doc.text.to_string());
            }
            if text_view {
                if large {
                    let s = &mut exchange.search;
                    let found = !s.matches.is_empty();
                    if IconButton::new(IconId::ChevronDown, "Next match")
                        .enabled(found)
                        .show(ui)
                        .clicked()
                    {
                        goto = s.step(true, &doc, base);
                    }
                    if IconButton::new(IconId::ChevronUp, "Previous match")
                        .enabled(found)
                        .show(ui)
                        .clicked()
                    {
                        goto = s.step(false, &doc, base);
                    }
                }
                ui.add_space(space::S3);
                let width = (ui.available_width() - space::S4).clamp(60.0, 220.0);
                let response = TextInput::search(search)
                    .label("Search in the response")
                    .hint("Search")
                    .id_salt(("http-response-search", id))
                    .width(width)
                    .show(ui);
                if large && response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    goto = exchange.search.step(true, &doc, base);
                }
            }
        });
    });
    // A body kept in a file: its pages (or those of its pretty form).
    let indenting = exchange.pretty_job.is_some() && !raw;
    let pages = if pretty_paged {
        exchange.pretty_pages.as_mut()
    } else {
        exchange.pages.as_mut()
    };
    if let Some(pages) = pages {
        let mut open = goto.map(|offset| pages.page_of(offset));
        ui.horizontal_wrapped(|ui| {
            ui.label(
                egui::RichText::new(format!(
                    "The body ({}) is kept in a temporary file: page {} of {} ({} each). \
                     Export Response to File… saves all of it.",
                    human_size(exchange.response.body_size() as usize),
                    pages.page + 1,
                    pages.count,
                    human_size(super::body_view::PAGE),
                ))
                .size(typography::SMALL)
                .color(p.warning),
            );
            if Button::new("Previous Page")
                .kind(ButtonKind::Ghost)
                .enabled(pages.page > 0 && !pages.loading())
                .show(ui)
                .clicked()
            {
                open = Some(pages.page - 1);
            }
            if Button::new("Next Page")
                .kind(ButtonKind::Ghost)
                .enabled(pages.page + 1 < pages.count && !pages.loading())
                .show(ui)
                .clicked()
            {
                open = Some(pages.page + 1);
            }
            if pages.loading() || indenting {
                let _ = Spinner::show(ui, 14.0);
            }
            if indenting {
                ui.label(
                    egui::RichText::new("Indenting the JSON into pages…")
                        .size(typography::SMALL)
                        .color(p.text_muted),
                );
            }
        });
        if let Some(error) = &pages.error {
            ui.colored_label(p.error, error);
        }
        if let Some(page) = open.filter(|page| *page != pages.page || goto.is_none()) {
            pages.open(page, ui.ctx());
        }
    }
    ui.add_space(space::S2);
    // The raw body as it came; Pretty in the colors of its type.
    let language = match (*view, exchange.kind) {
        (BodyView::Raw, _) => super::highlight::Language::Plain,
        (_, BodyKind::Json) => super::highlight::Language::Json,
        (_, BodyKind::Xml) => super::highlight::Language::Xml,
        (_, BodyKind::Html) => super::highlight::Language::Html,
        _ => super::highlight::Language::Plain,
    };
    match view {
        BodyView::Preview => preview(ui, exchange),
        BodyView::Tree => tree_view(ui, id, exchange, expanded),
        BodyView::Pretty | BodyView::Raw if large => {
            let s = &exchange.search;
            let count = if s.running {
                "Searching…".to_string()
            } else if s.matches.is_empty() {
                String::new()
            } else if s.whole {
                format!(
                    "match {} of {} in the whole body",
                    s.current + 1,
                    s.matches.len()
                )
            } else {
                format!("match {} of {}", s.current + 1, s.matches.len())
            };
            ui.label(
                egui::RichText::new(format!(
                    "{} lines{}{count}",
                    doc.lines.len(),
                    if count.is_empty() { "" } else { " · " }
                ))
                .size(typography::SMALL)
                .color(p.text_muted),
            );
            super::body_view::text_rows(ui, (id, raw), &doc, language, &mut exchange.search, base);
        }
        BodyView::Pretty | BodyView::Raw => {
            let shown = doc.text.as_str();
            let needle = search.trim().to_ascii_lowercase();
            let matches: Vec<usize> = if needle.is_empty() {
                Vec::new()
            } else {
                shown
                    .to_ascii_lowercase()
                    .match_indices(&needle)
                    .map(|(i, _)| i)
                    .collect()
            };
            if !needle.is_empty() {
                ui.label(
                    egui::RichText::new(format!("{} match(es)", matches.len()))
                        .size(typography::SMALL)
                        .color(p.text_muted),
                );
            }
            let font = egui::TextStyle::Monospace.resolve(ui.style());
            let colors = super::highlight::Palette::of(ui.ctx(), font);
            let n = needle.len();
            let found: Vec<(usize, usize)> = matches
                .iter()
                .map(|&start| (start, start + n))
                .filter(|(_, end)| *end <= shown.len())
                .collect();
            let marks = super::highlight::Marks {
                vars: None,
                found: &found,
                ..Default::default()
            };
            let mut layouter = super::highlight::layouter(language, marks, &colors, false);
            egui::ScrollArea::both()
                .id_salt(("http-response-body", id, raw))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let mut read_only = shown;
                    let response = ui.add(
                        egui::TextEdit::multiline(&mut read_only)
                            .id_salt(("http-response-text", id))
                            .code_editor()
                            .desired_width(f32::INFINITY)
                            .layouter(&mut layouter),
                    );
                    super::request_view::name(ui, &response, "Response body");
                });
        }
    }
}

fn preview(ui: &mut egui::Ui, exchange: &mut Exchange) {
    let p = crate::design::current(ui.ctx()).palette;
    // Decoded in the request's thread; the textures are made here, a few
    // frames at a time so a long animation never holds a frame up.
    let take = exchange.decoded.len().min(8);
    for (i, (color, delay)) in exchange.decoded.drain(..take).enumerate() {
        let n = exchange.frames.len() + i;
        let texture = ui.ctx().load_texture(
            format!("http-response-image-{n}"),
            color,
            egui::TextureOptions::LINEAR,
        );
        exchange.frames.push((texture, delay));
    }
    if !exchange.decoded.is_empty() {
        ui.ctx().request_repaint();
    }
    // An animation plays once all its frames are in.
    let now = ui.input(|i| i.time);
    let (frame, next) = if exchange.decoded.is_empty() && exchange.frames.len() > 1 {
        let start = *exchange.animation_start.get_or_insert(now);
        let delays: Vec<std::time::Duration> = exchange.frames.iter().map(|f| f.1).collect();
        super::body_view::frame_at(&delays, now - start)
    } else {
        (0, f64::INFINITY)
    };
    if next.is_finite() {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs_f64(next.max(0.01)));
    }
    match exchange.frames.get(frame).map(|f| &f.0) {
        Some(texture) => {
            let size = texture.size_vec2();
            let frames = exchange.frames.len() + exchange.decoded.len();
            let animated = if frames > 1 {
                format!(" · {frames} frames")
            } else {
                String::new()
            };
            ui.label(
                egui::RichText::new(format!("{} × {} px{animated}", size.x, size.y))
                    .size(typography::SMALL)
                    .color(p.text_muted),
            );
            let max = ui.available_size();
            let scale = (max.x / size.x).min(max.y / size.y).clamp(0.01, 8.0);
            let response = ui.add(
                egui::Image::new((texture.id(), size * scale))
                    .texture_options(egui::TextureOptions::NEAREST),
            );
            super::request_view::name(ui, &response, "Response image");
        }
        None => {
            let why = exchange
                .image_failed
                .clone()
                .unwrap_or_else(|| "it could not be read".into());
            ui.label(
                egui::RichText::new(format!(
                    "No preview for {}: {why}.",
                    exchange.response.content_type()
                ))
                .color(p.text_muted),
            );
        }
    }
}

/// The JSON tree by rows (only the visible ones drawn); a large body is
/// read into it in a thread when it first opens.
fn tree_view(
    ui: &mut egui::Ui,
    id: u64,
    exchange: &mut Exchange,
    expanded: &mut std::collections::HashSet<String>,
) {
    let theme = crate::design::current(ui.ctx());
    let p = theme.palette;
    let Some(json) = &exchange.json else {
        if let Some(error) = &exchange.json_error {
            ui.colored_label(p.error, format!("The body does not read as JSON: {error}"));
            return;
        }
        if exchange.json_job.is_none() {
            exchange.json_job = Some(super::body_view::parse_later(
                exchange.raw.text.clone(),
                ui.ctx(),
            ));
        }
        ui.horizontal(|ui| {
            let _ = Spinner::show(ui, 14.0);
            ui.label(
                egui::RichText::new(format!(
                    "Reading {} of JSON into the tree…",
                    human_size(exchange.raw.text.len())
                ))
                .color(p.text_muted),
            );
        });
        return;
    };
    let signature = super::body_view::signature(expanded);
    let rows = match &exchange.tree_rows {
        Some((sig, rows)) if *sig == signature => rows.clone(),
        _ => {
            let rows = std::sync::Arc::new(super::body_view::flatten(json, expanded));
            exchange.tree_rows = Some((signature, rows.clone()));
            rows
        }
    };
    let row_height = theme.metrics.row;
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        egui::ScrollArea::both()
            .id_salt(("http-json-tree", id))
            .auto_shrink([false, false])
            .show_rows(ui, row_height, rows.len(), |ui, range| {
                for row in &rows[range] {
                    let Some(value) = super::body_view::node_at(json, &row.at) else {
                        continue;
                    };
                    let container = matches!(value, Json::Array(_) | Json::Object(_));
                    // The root starts open.
                    let open = container && (expanded.contains(&row.path) != (row.depth == 0));
                    let (icon, color) = match value {
                        Json::Object(_) => (IconId::FileJson, theme.syntax.type_),
                        Json::Array(_) => (IconId::ListBullet, theme.syntax.type_),
                        Json::String(_) => (IconId::Quote, theme.syntax.string),
                        Json::Number(_) => (IconId::Hint, theme.syntax.number),
                        Json::Bool(_) | Json::Null => (IconId::Check, theme.syntax.keyword),
                    };
                    let shown = TreeRow::new(row.key.as_str())
                        .depth(row.depth)
                        .expanded(container.then_some(open))
                        .icon(icon, color)
                        .detail(value.summary())
                        .label_color(p.text_primary)
                        .show(ui);
                    if container
                        && (shown.toggled || shown.response.clicked())
                        && !expanded.remove(&row.path)
                    {
                        expanded.insert(row.path.clone());
                    }
                }
            });
    });
}

/// The response's headers as grid rows: name and value.
struct HeaderRows<'a>(&'a [(String, String)]);

impl GridSource for HeaderRows<'_> {
    fn row_count(&self) -> usize {
        self.0.len()
    }

    fn column_count(&self) -> usize {
        2
    }

    fn header(&self, column: usize) -> std::borrow::Cow<'_, str> {
        if column == 0 { "Name" } else { "Value" }.into()
    }

    fn cell(&self, row: usize, column: usize) -> GridCell<'_> {
        let (name, value) = &self.0[row];
        GridCell::text(if column == 0 {
            name.as_str()
        } else {
            value.as_str()
        })
    }
}

/// The headers in the data grid (select, Ctrl+C as TSV, resize columns).
fn headers(ui: &mut egui::Ui, id: u64, grid: &mut DataGridState, headers: &[(String, String)]) {
    DataGrid::new(("http-response-headers", id), grid, &HeaderRows(headers))
        .label("Response headers")
        .show(ui);
}

fn cookie_rows(ui: &mut egui::Ui, id: (&str, u64), cookies: &[Cookie]) {
    let p = crate::design::current(ui.ctx()).palette;
    egui::Grid::new(id)
        .num_columns(4)
        .spacing([space::S5, space::S2])
        .striped(true)
        .show(ui, |ui| {
            for c in cookies {
                ui.label(egui::RichText::new(&c.name).monospace().strong());
                ui.add(
                    egui::Label::new(egui::RichText::new(&c.value).monospace())
                        .selectable(true)
                        .truncate(),
                );
                ui.label(
                    egui::RichText::new(format!("{}{}", c.domain, c.path)).color(p.text_secondary),
                );
                let mut flags = Vec::new();
                if c.secure {
                    flags.push("Secure");
                }
                if c.http_only {
                    flags.push("HttpOnly");
                }
                if c.expires.is_none() {
                    flags.push("Session");
                }
                ui.label(
                    egui::RichText::new(flags.join(" · "))
                        .size(typography::SMALL)
                        .color(p.text_muted),
                );
                ui.end_row();
            }
        });
}

fn cookies(ui: &mut egui::Ui, exchange: &Exchange, jar: &[Cookie], actions: &mut Vec<ViewAction>) {
    let p = crate::design::current(ui.ctx()).palette;
    let set = exchange.response.cookies();
    ui.label(
        egui::RichText::new("Set by this response")
            .size(typography::SMALL)
            .color(p.text_secondary),
    );
    if set.is_empty() {
        ui.label(egui::RichText::new("None").color(p.text_muted));
    } else {
        cookie_rows(ui, ("http-cookies-set", 0), &set);
    }
    ui.add_space(space::S5);
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(
                "Cookie jar (the collection's, kept by the IDE, sent back to matching requests)",
            )
            .size(typography::SMALL)
            .color(p.text_secondary),
        );
        if !jar.is_empty()
            && Button::new("Clear All")
                .kind(ButtonKind::Ghost)
                .show(ui)
                .clicked()
        {
            actions.push(ViewAction::ClearCookies);
        }
    });
    if jar.is_empty() {
        ui.label(egui::RichText::new("Empty").color(p.text_muted));
    } else {
        cookie_rows(ui, ("http-cookies-jar", 1), jar);
    }
}

fn timeline(ui: &mut egui::Ui, id: u64, exchange: &Exchange) {
    let p = crate::design::current(ui.ctx()).palette;
    let r = &exchange.response;
    egui::ScrollArea::vertical()
        .id_salt(("http-timeline", id))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let section = |ui: &mut egui::Ui, text: &str| {
                ui.add_space(space::S3);
                ui.label(
                    egui::RichText::new(text)
                        .size(typography::SMALL)
                        .strong()
                        .color(p.text_secondary),
                );
            };
            section(ui, "Timing");
            let t = r.timings;
            let total = t.total.as_secs_f32().max(0.000_001);
            egui::Grid::new(("http-timing", id))
                .num_columns(3)
                .spacing([space::S5, space::S2])
                .show(ui, |ui| {
                    for (label, d) in [
                        ("DNS lookup", t.dns),
                        ("Connection", t.connect),
                        ("TLS handshake", t.tls),
                        ("Waiting (first byte)", t.wait),
                        ("Download", t.download),
                        ("Total", t.total),
                    ] {
                        ui.label(label);
                        ui.label(egui::RichText::new(human_time(d)).monospace());
                        let (rect, _) =
                            ui.allocate_exact_size(egui::vec2(160.0, 8.0), egui::Sense::hover());
                        let w = rect.width() * (d.as_secs_f32() / total).clamp(0.0, 1.0);
                        ui.painter().rect_filled(
                            egui::Rect::from_min_size(
                                rect.min,
                                egui::vec2(w.max(1.0), rect.height()),
                            ),
                            2.0,
                            p.accent,
                        );
                        ui.end_row();
                    }
                });
            if r.total > t.total {
                ui.label(
                    egui::RichText::new(format!("With the redirects: {}", human_time(r.total)))
                        .color(p.text_secondary),
                );
            }
            let mut facts = Vec::new();
            if let Some(remote) = r.remote {
                facts.push(format!("Remote address {remote}"));
            }
            if let Some(tls) = &r.tls {
                facts.push(tls.clone());
            }
            facts.push(r.version.clone());
            facts.push(format!("{} on the wire", human_size(r.wire_size)));
            ui.label(
                egui::RichText::new(facts.join(" · "))
                    .size(typography::SMALL)
                    .color(p.text_muted),
            );
            for hop in &r.hops {
                section(ui, "Redirect");
                ui.label(
                    egui::RichText::new(format!(
                        "{} {} → {} {}",
                        hop.method, hop.url, hop.status, hop.location
                    ))
                    .monospace()
                    .color(p.text_secondary),
                );
            }
            section(ui, "Request");
            let mut text = format!("{} {}\n", r.sent_method, r.url);
            for (n, v) in &r.sent_headers {
                text.push_str(&format!("{n}: {v}\n"));
            }
            if !exchange.sent.body.is_empty() {
                text.push('\n');
                let body = String::from_utf8_lossy(&exchange.sent.body);
                let short: String = body.chars().take(4000).collect();
                text.push_str(&short);
                if short.len() < body.len() {
                    text.push_str(&format!(
                        "\n… ({} in all)",
                        human_size(exchange.sent.body.len())
                    ));
                }
            }
            ui.add(
                egui::Label::new(egui::RichText::new(text).monospace())
                    .selectable(true)
                    .wrap(),
            );
            section(ui, "Response");
            let mut text = format!("{} {} {}\n", r.version, r.status, r.reason);
            for (n, v) in &r.headers {
                text.push_str(&format!("{n}: {v}\n"));
            }
            ui.add(
                egui::Label::new(egui::RichText::new(text).monospace())
                    .selectable(true)
                    .wrap(),
            );
        });
}
