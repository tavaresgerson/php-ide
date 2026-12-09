//! The documentation as one self-contained HTML page: no script, no
//! external file, the diagram drawn in it as SVG.

use std::fmt::Write;

use super::{anchor, table_doc, title_line, TableDoc};
use crate::dbmodel::Model;

const STYLE: &str = "
body { font: 15px/1.55 system-ui, -apple-system, 'Segoe UI', sans-serif; color: #1f2430;
  margin: 0; background: #f6f7f9; }
main { max-width: 1100px; margin: 0 auto; padding: 32px 28px 64px; }
h1 { font-size: 28px; margin: 0 0 4px; }
h2 { font-size: 20px; margin: 40px 0 12px; border-bottom: 1px solid #dde2ea; padding-bottom: 6px; }
h3 { font-size: 17px; margin: 0 0 6px; font-family: ui-monospace, 'JetBrains Mono', monospace; }
.lead { color: #5b6473; margin: 0 0 20px; }
nav { columns: 3 180px; font-family: ui-monospace, monospace; font-size: 14px; }
nav a { display: block; color: #2563a8; text-decoration: none; padding: 1px 0; }
.diagram { overflow: auto; background: #fff; border: 1px solid #dde2ea; border-radius: 8px;
  max-height: 640px; }
.table { background: #fff; border: 1px solid #dde2ea; border-radius: 8px; padding: 16px 18px;
  margin: 16px 0; }
.meta { color: #5b6473; font-size: 14px; margin: 0 0 10px; }
table { border-collapse: collapse; width: 100%; font-size: 14px; }
th { text-align: left; color: #5b6473; font-weight: 600; border-bottom: 1px solid #dde2ea;
  padding: 6px 8px; }
td { border-bottom: 1px solid #eef1f5; padding: 6px 8px; vertical-align: top; }
td code { font-family: ui-monospace, monospace; font-size: 13px; }
ul.facts { margin: 10px 0 0; padding-left: 18px; font-size: 14px; }
ul.facts span { color: #5b6473; }
";

fn esc(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The documentation as HTML; `svg` is the diagram, drawn at the top.
pub fn html(model: &Model, title: &str, svg: Option<&str>) -> String {
    let mut out = String::new();
    let _ = write!(
        out,
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <title>{}</title>\n<style>{STYLE}</style>\n</head>\n<body>\n<main>\n<h1>{}</h1>\n\
         <p class=\"lead\">{}</p>\n",
        esc(title),
        esc(title),
        esc(&title_line(model, title))
    );
    if let Some(note) = model.project.as_ref().and_then(|p| p.note.as_ref()) {
        let _ = writeln!(out, "<p>{}</p>", esc(note.trim()));
    }
    if let Some(svg) = svg {
        let _ = writeln!(out, "<h2>Diagram</h2>\n<div class=\"diagram\">{svg}</div>");
    }
    out.push_str("<h2>Tables</h2>\n<nav>\n");
    for table in &model.tables {
        let name = table.qualified();
        let _ = writeln!(out, "<a href=\"#{}\">{}</a>", anchor(&name), esc(&name));
    }
    out.push_str("</nav>\n");
    for table in &model.tables {
        html_table(&mut out, &table_doc(model, table));
    }
    html_rest(&mut out, model);
    out.push_str("</main>\n</body>\n</html>\n");
    out
}

fn html_table(out: &mut String, doc: &TableDoc) {
    let _ = writeln!(
        out,
        "<section class=\"table\" id=\"{}\">\n<h3>{}</h3>",
        anchor(&doc.name),
        esc(&doc.name)
    );
    let mut meta = Vec::new();
    if let Some(note) = &doc.note {
        meta.push(esc(note.trim()));
    }
    if let Some(area) = &doc.area {
        meta.push(format!("Area: {}", esc(area)));
    }
    if !meta.is_empty() {
        let _ = writeln!(out, "<p class=\"meta\">{}</p>", meta.join(" · "));
    }
    out.push_str(
        "<table>\n<tr><th>Column</th><th>Type</th><th>Null</th><th>Default</th>\
         <th>Key</th><th>Note</th></tr>\n",
    );
    for row in &doc.columns {
        let _ = writeln!(
            out,
            "<tr><td><code>{}</code></td><td><code>{}</code></td><td>{}</td>\
             <td><code>{}</code></td><td>{}</td><td>{}</td></tr>",
            esc(&row[0]),
            esc(&row[1]),
            esc(&row[2]),
            esc(&row[3]),
            esc(&row[4]),
            esc(&row[5])
        );
    }
    out.push_str("</table>\n");
    let facts: Vec<String> = [
        ("Index", &doc.indexes),
        ("References", &doc.references),
        ("Referenced by", &doc.referenced_by),
    ]
    .iter()
    .flat_map(|(label, list)| {
        list.iter()
            .map(move |item| format!("<li><span>{label}:</span> {}</li>", esc(item)))
    })
    .collect();
    if !facts.is_empty() {
        let _ = writeln!(out, "<ul class=\"facts\">{}</ul>", facts.join(""));
    }
    out.push_str("</section>\n");
}

fn html_rest(out: &mut String, model: &Model) {
    if !model.enums.is_empty() {
        out.push_str("<h2>Enums</h2>\n");
        for e in &model.enums {
            let values: Vec<String> = e.values.iter().map(|v| esc(&v.name)).collect();
            let _ = writeln!(
                out,
                "<section class=\"table\"><h3>{}</h3><p class=\"meta\">{}</p></section>",
                esc(&e.qualified()),
                values.join(", ")
            );
        }
    }
    if !model.groups.is_empty() {
        out.push_str("<h2>Areas</h2>\n<ul class=\"facts\">\n");
        for g in &model.groups {
            let note = g
                .note
                .as_deref()
                .map(|n| format!(" — {}", esc(n.trim())))
                .unwrap_or_default();
            let _ = writeln!(
                out,
                "<li><strong>{}</strong>: {}{note}</li>",
                esc(&g.name),
                esc(&g.tables.join(", "))
            );
        }
        out.push_str("</ul>\n");
    }
    if !model.notes.is_empty() {
        out.push_str("<h2>Notes</h2>\n<ul class=\"facts\">\n");
        for n in &model.notes {
            let _ = writeln!(out, "<li>{}</li>", esc(n.text.trim()));
        }
        out.push_str("</ul>\n");
    }
}
