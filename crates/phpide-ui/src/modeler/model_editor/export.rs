//! Export ▸ of a model (40.2): its SQL for its own database or another,
//! the diagram as PNG (opaque or transparent) or SVG, and the
//! documentation as one HTML page or as Markdown with the diagram beside
//! it. The files go next to the model, named after it.

use std::path::{Path, PathBuf};

use eframe::egui;
use phpide_schema::dbmodel::forward::create_script;
use phpide_schema::dbmodel::{docs, picture};
use phpide_schema::diagram::svg::SvgStyle;
use phpide_schema::diagram::Point;
use phpide_schema::Dialect;

use super::state::ModelTab;
use super::update::ExportKind;
use super::view::colors::Colors;
use super::view::paint::{self, Frame};

/// The folder and the name the exports of `tab` take: the model's (or
/// the connected schema's layout file's) own.
fn base(tab: &ModelTab) -> (PathBuf, String) {
    let dir = tab.path.parent().map(Path::to_path_buf).unwrap_or_default();
    let name = tab
        .path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    (dir, name)
}

fn shown(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

/// A dialect as a file name part.
pub(crate) fn slug(dialect: Dialect) -> &'static str {
    match dialect {
        Dialect::PostgreSql => "postgresql",
        Dialect::MySql => "mysql",
        Dialect::MariaDb => "mariadb",
        Dialect::Sqlite => "sqlite",
    }
}

fn write(path: &Path, text: &[u8]) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    phpide_core::fsutil::write_atomic(path, text).map_err(|e| e.to_string())
}

/// Writes the export; what to tell the user.
pub(super) fn run(tab: &ModelTab, ctx: &egui::Context, kind: ExportKind) -> Result<String, String> {
    let (dir, name) = base(tab);
    let theme = crate::design::current(ctx);
    match kind {
        ExportKind::Sql(dialect) => sql(tab, &dir, &name, dialect),
        ExportKind::Svg => {
            let svg = picture::svg(tab.model(), &tab.layout, &Colors::of(&theme).svg());
            let path = dir.join(format!("{name}.svg"));
            write(&path, svg.as_bytes())?;
            Ok(format!("Wrote {}", shown(&path)))
        }
        ExportKind::Png { transparent } => {
            let path = dir.join(format!("{name}.png"));
            png(tab, (*theme).clone(), transparent)?.save_png(&path)?;
            Ok(format!("Wrote {}", shown(&path)))
        }
        ExportKind::Html => {
            let svg = picture::svg(tab.model(), &tab.layout, &SvgStyle::light());
            let page = docs::html(tab.model(), &name, Some(&svg));
            let path = dir.join(format!("{name}.html"));
            write(&path, page.as_bytes())?;
            Ok(format!("Wrote {}, one page with the diagram", shown(&path)))
        }
        ExportKind::Markdown => markdown(tab, &dir, &name),
    }
}

/// The model's script for `dialect`, with the notes on what it lacks.
fn sql(tab: &ModelTab, dir: &Path, name: &str, dialect: Dialect) -> Result<String, String> {
    let script = create_script(tab.model(), dialect);
    let path = if dialect == tab.model().dialect {
        dir.join(format!("{name}.sql"))
    } else {
        dir.join(format!("{name}.{}.sql", slug(dialect)))
    };
    write(&path, script.text().as_bytes())?;
    let mut text = format!("Wrote {}", shown(&path));
    let notes = script.notes.len();
    if notes > 0 {
        let word = if notes == 1 { "note" } else { "notes" };
        text.push_str(&format!(
            " — {notes} {word} on what {} lacks, at the top of the file",
            dialect.label()
        ));
    }
    Ok(text)
}

/// The documentation as Markdown, with the diagram beside it as SVG.
fn markdown(tab: &ModelTab, dir: &Path, name: &str) -> Result<String, String> {
    let svg = picture::svg(tab.model(), &tab.layout, &SvgStyle::light());
    let image = dir.join(format!("{name}.svg"));
    write(&image, svg.as_bytes())?;
    let text = docs::markdown(tab.model(), name, Some(&shown(&image)));
    let path = dir.join(format!("{name}.md"));
    write(&path, text.as_bytes())?;
    Ok(format!(
        "Wrote {} and its diagram, {}",
        shown(&path),
        shown(&image)
    ))
}

/// The whole model at 100% (smaller when it would pass 6000 pixels),
/// rendered by the snapshot renderer in a context of its own.
fn png(
    tab: &ModelTab,
    theme: crate::design::Theme,
    transparent: bool,
) -> Result<crate::design::snapshot::Image, String> {
    let bounds = tab.bounds().ok_or("The model has no tables")?;
    let margin = 40.0;
    let zoom = (6000.0 / (bounds.width().max(bounds.height()) + margin * 2.0)).min(1.0);
    let mut shot = tab.clone();
    shot.zoom = zoom;
    shot.pan = Point::new(bounds.min.x - margin, bounds.min.y - margin);
    shot.selection.clear();
    shot.gesture = None;
    shot.rename = None;
    let size = egui::vec2(
        (bounds.width() + margin * 2.0) * zoom,
        (bounds.height() + margin * 2.0) * zoom,
    );
    let ctx = egui::Context::default();
    let colors = Colors::of(&theme);
    let dark = theme.id.is_dark();
    crate::design::install(&ctx, theme);
    Ok(crate::design::snapshot::render(&ctx, size, 2, |ui| {
        let frame = Frame {
            tab: &shot,
            origin: egui::Pos2::ZERO,
            clip: egui::Rect::from_min_size(egui::Pos2::ZERO, size),
            hovered: None,
            colors,
            dark,
            grid: false,
            fill: !transparent,
        };
        paint::paint(ui.painter(), &frame);
    }))
}
