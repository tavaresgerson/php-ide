//! Syntax colors in the HTTP Client's text areas, with the editor's color
//! scheme: the request body (JSON, XML, text), scripts and tests
//! (JavaScript), docs (Markdown), GraphQL variables and the response body.
//! `{{variables}}` are green when they have a value and red when not (as in
//! the URL), and search matches are marked.
//!
//! A text area lays its text out every frame, so the colored job is kept
//! per text (by hash) and only computed again when the text changes.

use std::hash::{Hash, Hasher};
use std::sync::Arc;

use eframe::egui::{self, text::LayoutJob, Color32, FontId, TextFormat};
use phpide_http::vars::{references, Vars};
use phpide_php::{LineHighlighter, SyntaxRole};

/// Larger texts are shown without colors: they are computed on the UI
/// thread, once per text.
pub(crate) const MAX_HIGHLIGHT: usize = 128 * 1024;

/// Jobs kept between frames (the text areas on screen and a few more).
const CACHED: usize = 24;

/// The languages of the text areas, as file extensions the highlighter
/// knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Language {
    Json,
    Xml,
    Html,
    JavaScript,
    Markdown,
    Plain,
}

impl Language {
    fn extension(self) -> Option<&'static str> {
        match self {
            Language::Json => Some("json"),
            Language::Xml => Some("xml"),
            Language::Html => Some("html"),
            Language::JavaScript => Some("js"),
            Language::Markdown => Some("md"),
            Language::Plain => None,
        }
    }
}

/// What else the text shows besides its syntax.
#[derive(Default, Clone, Copy)]
pub(crate) struct Marks<'a> {
    /// Color `{{name}}` by whether it has a value here.
    pub vars: Option<&'a Vars>,
    /// Byte ranges to mark (search matches).
    pub found: &'a [(usize, usize)],
    /// Byte ranges with a problem: underlined.
    pub errors: &'a [(usize, usize)],
}

/// Role spans of `text` as byte ranges.
fn spans(text: &str, language: Language) -> Vec<(usize, usize, SyntaxRole)> {
    let Some(extension) = language.extension() else {
        return Vec::new();
    };
    if text.len() > MAX_HIGHLIGHT {
        return Vec::new();
    }
    let Some(mut highlighter) = LineHighlighter::for_file_name(&format!("body.{extension}")) else {
        return Vec::new();
    };
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    if lines.is_empty() {
        return Vec::new();
    }
    let per_line = highlighter.highlight_lines(0, lines.len() - 1, |i| lines[i].to_string());
    let mut out = Vec::new();
    let mut line_start = 0;
    for (line, line_spans) in lines.iter().zip(per_line) {
        // Char columns to byte offsets in the line.
        let bytes: Vec<usize> = line
            .char_indices()
            .map(|(b, _)| b)
            .chain(std::iter::once(line.len()))
            .collect();
        let at = |column: usize| bytes[column.min(bytes.len() - 1)];
        for (start, end, role) in line_spans {
            out.push((line_start + at(start), line_start + at(end), role));
        }
        line_start += line.len();
    }
    out
}

/// Colors of a job: the syntax roles, the variables and the marks.
pub(crate) struct Palette {
    pub style: phpide_php::SyntaxStyle,
    pub font: FontId,
    pub plain: Color32,
    pub known: Color32,
    pub missing: Color32,
    pub found: Color32,
}

impl Palette {
    pub(crate) fn of(ctx: &egui::Context, font: FontId) -> Palette {
        let theme = crate::design::current(ctx);
        let p = theme.palette;
        Palette {
            style: theme.syntax_style(),
            font,
            plain: p.text_primary,
            known: p.success,
            missing: p.error,
            found: p.warning.gamma_multiply(0.45),
        }
    }
}

/// The colored job for `text`.
pub(crate) fn job(text: &str, language: Language, marks: Marks<'_>, colors: &Palette) -> LayoutJob {
    let syntax = spans(text, language);
    let vars: Vec<(usize, usize, bool)> = match marks.vars {
        Some(vars) => references(text)
            .into_iter()
            .map(|(range, name)| (range.start, range.end, vars.lookup(&name).is_some()))
            .collect(),
        None => Vec::new(),
    };
    // Every place where the format may change.
    let mut cuts: Vec<usize> = vec![0, text.len()];
    for (a, b, _) in &syntax {
        cuts.extend([*a, *b]);
    }
    for (a, b, _) in &vars {
        cuts.extend([*a, *b]);
    }
    for (a, b) in marks.found.iter().chain(marks.errors) {
        cuts.extend([*a, *b]);
    }
    cuts.retain(|c| *c <= text.len() && text.is_char_boundary(*c));
    cuts.sort_unstable();
    cuts.dedup();
    let mut job = LayoutJob::default();
    let (mut s, mut v, mut f) = (0, 0, 0);
    for pair in cuts.windows(2) {
        let (start, end) = (pair[0], pair[1]);
        if start == end {
            continue;
        }
        while s < syntax.len() && syntax[s].1 <= start {
            s += 1;
        }
        while v < vars.len() && vars[v].1 <= start {
            v += 1;
        }
        while f < marks.found.len() && marks.found[f].1 <= start {
            f += 1;
        }
        let role = syntax
            .get(s)
            .filter(|(a, _, _)| *a <= start)
            .map(|(_, _, role)| *role);
        let mut format = TextFormat {
            font_id: colors.font.clone(),
            color: role.map_or(colors.plain, |role| colors.style.color(role)),
            italics: role.is_some_and(|role| colors.style.attributes(role).italic),
            ..Default::default()
        };
        if let Some((_, _, known)) = vars.get(v).filter(|(a, _, _)| *a <= start) {
            format.color = if *known { colors.known } else { colors.missing };
            format.italics = false;
        }
        if marks.found.get(f).is_some_and(|(a, _)| *a <= start) {
            format.background = colors.found;
        }
        if marks.errors.iter().any(|(a, b)| *a <= start && end <= *b) {
            format.underline = egui::Stroke::new(1.5, colors.missing);
        }
        job.append(&text[start..end], 0.0, format);
    }
    job
}

/// The job for `text`, kept between frames while the text, its language,
/// the marks and the colors stay the same.
pub(crate) fn cached_job(
    ctx: &egui::Context,
    text: &str,
    language: Language,
    marks: Marks<'_>,
    colors: &Palette,
) -> Arc<LayoutJob> {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    language.hash(&mut hasher);
    marks.found.hash(&mut hasher);
    marks.errors.hash(&mut hasher);
    colors.style.colors.hash(&mut hasher);
    colors.font.hash(&mut hasher);
    if let Some(vars) = marks.vars {
        for (_, name) in references(text) {
            vars.lookup(&name).is_some().hash(&mut hasher);
        }
    }
    let key = hasher.finish();
    let id = egui::Id::new("http-highlight-cache");
    if let Some(job) = ctx.data(|d| {
        d.get_temp::<Vec<(u64, Arc<LayoutJob>)>>(id)
            .and_then(|cache| {
                cache
                    .iter()
                    .find(|(k, _)| *k == key)
                    .map(|(_, j)| j.clone())
            })
    }) {
        return job;
    }
    let made = Arc::new(job(text, language, marks, colors));
    ctx.data_mut(|d| {
        let cache = d.get_temp_mut_or_default::<Vec<(u64, Arc<LayoutJob>)>>(id);
        cache.insert(0, (key, made.clone()));
        cache.truncate(CACHED);
    });
    made
}

/// A layouter for `egui::TextEdit` with these colors; `wrap`: lines wrap
/// at the width of the area (else they run on, for a horizontal scroll).
pub(crate) fn layouter<'a>(
    language: Language,
    marks: Marks<'a>,
    colors: &'a Palette,
    wrap: bool,
) -> impl FnMut(&egui::Ui, &dyn egui::TextBuffer, f32) -> Arc<egui::Galley> + 'a {
    move |ui: &egui::Ui, buf: &dyn egui::TextBuffer, width: f32| {
        let mut job = (*cached_job(ui.ctx(), buf.as_str(), language, marks, colors)).clone();
        job.wrap.max_width = if wrap { width } else { f32::INFINITY };
        ui.ctx().fonts_mut(|f| f.layout_job(job))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn colors() -> Palette {
        let style = crate::design::Theme::default().syntax_style();
        Palette {
            font: FontId::monospace(12.0),
            plain: Color32::WHITE,
            known: Color32::GREEN,
            missing: Color32::RED,
            found: Color32::YELLOW,
            style,
        }
    }

    fn color_of(job: &LayoutJob, piece: &str) -> Color32 {
        let at = job.text.find(piece).unwrap();
        job.sections
            .iter()
            .find(|s| s.byte_range.start.0 <= at && at < s.byte_range.end.0)
            .map(|s| s.format.color)
            .unwrap()
    }

    #[test]
    fn json_bodies_are_colored_and_variables_marked() {
        let colors = colors();
        let mut vars = Vars::new();
        vars.push(
            phpide_http::vars::Scope::Environment,
            vec![("token".to_string(), "x".to_string())],
        );
        let text = "{\n  \"id\": 42,\n  \"on\": true,\n  \"auth\": \"{{token}}\",\n  \"who\": \"{{nobody}}\"\n}";
        let job = job(
            text,
            Language::Json,
            Marks {
                vars: Some(&vars),
                ..Marks::default()
            },
            &colors,
        );
        assert_eq!(job.text, text, "the text is kept as it is");
        let style = &colors.style;
        assert_eq!(color_of(&job, "42"), style.color(SyntaxRole::Number));
        assert_eq!(color_of(&job, "\"id\""), style.color(SyntaxRole::Property));
        assert_eq!(color_of(&job, "\"{{token"), style.color(SyntaxRole::String));
        assert_eq!(color_of(&job, "{{token}}"), Color32::GREEN);
        assert_eq!(color_of(&job, "{{nobody}}"), Color32::RED);
        assert_ne!(
            style.color(SyntaxRole::Number),
            style.color(SyntaxRole::String),
            "the scheme tells numbers from strings"
        );
    }

    #[test]
    fn xml_tags_and_search_marks() {
        let colors = colors();
        let text = "<user id=\"7\"><name>Ana</name></user>";
        let at = text.find("Ana").unwrap();
        let found = [(at, at + 3)];
        let job = job(
            text,
            Language::Xml,
            Marks {
                vars: None,
                found: &found,
                ..Marks::default()
            },
            &colors,
        );
        assert_eq!(color_of(&job, "name"), colors.style.color(SyntaxRole::Tag));
        let marked = job
            .sections
            .iter()
            .find(|s| s.byte_range.start.0 == at)
            .unwrap();
        assert_eq!(marked.format.background, Color32::YELLOW);
        // Plain text keeps one color.
        let plain = job_plain();
        assert!(plain
            .sections
            .iter()
            .all(|s| s.format.color == Color32::WHITE));
    }

    fn job_plain() -> LayoutJob {
        job("just text {{", Language::Plain, Marks::default(), &colors())
    }
}
