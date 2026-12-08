//! Large response bodies in the response view (L-26): text shown by
//! lines, only the visible ones laid out (long lines cut into pieces), the
//! search run in a thread; a body kept in a file read a page at a time in
//! a thread; the JSON tree read when it opens (in a thread) and drawn by
//! rows; and images decoded off the UI thread — PNG, JPEG, GIF, WebP,
//! BMP, ICO and SVG.

use std::collections::HashSet;
use std::hash::{Hash, Hasher};
use std::sync::{mpsc, Arc, OnceLock};

use eframe::egui;
use phpide_http::client::TempBody;
use phpide_http::json::Json;

/// Lines longer than this are shown in pieces (a minified body is one
/// line of megabytes).
pub(crate) const LINE_CAP: usize = 2000;
/// A page of a body kept in a file.
pub(crate) const PAGE: usize = 4 << 20;

/// Where each shown line of `text` starts.
pub(crate) fn line_starts(text: &str) -> Vec<usize> {
    let bytes = text.as_bytes();
    let mut starts = vec![0];
    let mut line_start = 0;
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'\n' {
            line_start = i + 1;
            if line_start < bytes.len() {
                starts.push(line_start);
            }
        } else if i - line_start >= LINE_CAP && text.is_char_boundary(i) {
            line_start = i;
            starts.push(i);
        }
    }
    starts
}

/// The shown line `i` of `text` (without its newline).
pub(crate) fn line<'a>(text: &'a str, lines: &[usize], i: usize) -> &'a str {
    let start = lines.get(i).copied().unwrap_or(text.len());
    let end = lines.get(i + 1).copied().unwrap_or(text.len());
    text[start..end].trim_end_matches(['\n', '\r'])
}

/// A text and its line index, made off the UI thread.
#[derive(Clone, Default)]
pub(crate) struct TextDoc {
    pub text: Arc<String>,
    pub lines: Arc<Vec<usize>>,
}

impl TextDoc {
    pub fn new(text: String) -> TextDoc {
        let lines = line_starts(&text);
        TextDoc {
            text: Arc::new(text),
            lines: Arc::new(lines),
        }
    }

    /// The line a byte offset is on.
    pub fn line_of(&self, offset: usize) -> usize {
        match self.lines.binary_search(&offset) {
            Ok(i) => i,
            Err(i) => i.saturating_sub(1),
        }
    }
}

/// The search in a large text, run in a thread when the words change.
#[derive(Default)]
pub(crate) struct Search {
    /// What was searched (lower case) and in which text (raw or pretty).
    key: Option<(String, bool, usize)>,
    pub matches: Arc<Vec<usize>>,
    job: Option<mpsc::Receiver<Vec<usize>>>,
    pub running: bool,
    /// The match the view goes to.
    pub current: usize,
    /// A line to scroll to (Next / Previous).
    pub jump: Option<usize>,
}

impl Search {
    /// Searches `doc` for `needle` (any case) when it changed.
    pub fn update(&mut self, needle: &str, raw: bool, doc: &TextDoc, ctx: &egui::Context) {
        let needle = needle.trim().to_ascii_lowercase();
        // The text's address tells a new page or response from the old.
        let key = (needle.clone(), raw, Arc::as_ptr(&doc.text) as usize);
        if self.key.as_ref() == Some(&key) {
            self.poll(ctx);
            return;
        }
        self.key = Some(key);
        self.matches = Arc::new(Vec::new());
        self.current = 0;
        self.job = None;
        self.running = false;
        if needle.is_empty() {
            return;
        }
        let text = doc.text.clone();
        let (tx, rx) = mpsc::channel();
        let ctx2 = ctx.clone();
        let spawned = std::thread::Builder::new()
            .name("http-body-search".into())
            .spawn(move || {
                let lower = text.to_ascii_lowercase();
                let found: Vec<usize> = lower.match_indices(&needle).map(|(i, _)| i).collect();
                let _ = tx.send(found);
                ctx2.request_repaint();
            });
        if spawned.is_ok() {
            self.job = Some(rx);
            self.running = true;
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.job else { return };
        match rx.try_recv() {
            Ok(found) => {
                self.matches = Arc::new(found);
                self.job = None;
                self.running = false;
            }
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.job = None;
                self.running = false;
            }
        }
    }

    pub fn needle_len(&self) -> usize {
        self.key.as_ref().map(|(n, _, _)| n.len()).unwrap_or(0)
    }

    /// Goes to the next (or previous) match.
    pub fn step(&mut self, forward: bool, doc: &TextDoc) {
        let n = self.matches.len();
        if n == 0 {
            return;
        }
        self.current = if forward {
            (self.current + 1) % n
        } else {
            (self.current + n - 1) % n
        };
        self.jump = Some(doc.line_of(self.matches[self.current]));
    }
}

/// A large text by lines: only the visible ones laid out, colored and
/// marked where the search found.
pub(crate) fn text_rows(
    ui: &mut egui::Ui,
    id: impl Hash + std::fmt::Debug,
    doc: &TextDoc,
    language: super::highlight::Language,
    search: &mut Search,
) {
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    let colors = super::highlight::Palette::of(ui.ctx(), font.clone());
    let row_height = ui.ctx().fonts_mut(|f| f.row_height(&font));
    let mut area = egui::ScrollArea::both()
        .id_salt(("http-body-rows", id))
        .auto_shrink([false, false]);
    if let Some(line) = search.jump.take() {
        let spacing = ui.spacing().item_spacing.y;
        let offset = (line as f32 * (row_height + spacing) - 3.0 * row_height).max(0.0);
        area = area.vertical_scroll_offset(offset);
    }
    let needle = search.needle_len();
    let matches = search.matches.clone();
    area.show_rows(ui, row_height, doc.lines.len(), |ui, range| {
        for i in range {
            let start = doc.lines[i];
            let text = line(&doc.text, &doc.lines, i);
            let end = start + text.len();
            // The matches on this line, in its own offsets.
            let first = matches.partition_point(|&m| m + needle <= start);
            let found: Vec<(usize, usize)> = matches[first..]
                .iter()
                .take_while(|&&m| m < end)
                .map(|&m| (m.max(start) - start, (m + needle).min(end) - start))
                .collect();
            let marks = super::highlight::Marks {
                vars: None,
                found: &found,
            };
            let job = super::highlight::job(text, language, marks, &colors);
            ui.add(
                egui::Label::new(job)
                    .selectable(true)
                    .wrap_mode(egui::TextWrapMode::Extend),
            );
        }
    });
}

/// A body kept in a file, read a page at a time.
pub(crate) struct Pages {
    pub file: Arc<TempBody>,
    pub page: usize,
    pub count: usize,
    job: Option<(usize, mpsc::Receiver<std::io::Result<String>>)>,
    pub error: Option<String>,
}

impl Pages {
    pub fn new(file: Arc<TempBody>) -> Pages {
        let count = (file.len() as usize).div_ceil(PAGE).max(1);
        Pages {
            file,
            page: 0,
            count,
            job: None,
            error: None,
        }
    }

    pub fn loading(&self) -> bool {
        self.job.is_some()
    }

    /// Reads page `page` in a thread.
    pub fn open(&mut self, page: usize, ctx: &egui::Context) {
        let page = page.min(self.count - 1);
        let file = self.file.clone();
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        let spawned = std::thread::Builder::new()
            .name("http-body-page".into())
            .spawn(move || {
                let _ = tx.send(read_page(&file, page));
                ctx.request_repaint();
            });
        if spawned.is_ok() {
            self.job = Some((page, rx));
        }
    }

    /// A page read: its number and text.
    pub fn poll(&mut self, ctx: &egui::Context) -> Option<(usize, String)> {
        let (page, rx) = self.job.as_ref()?;
        let page = *page;
        match rx.try_recv() {
            Ok(Ok(text)) => {
                self.job = None;
                self.page = page;
                self.error = None;
                Some((page, text))
            }
            Ok(Err(e)) => {
                self.job = None;
                self.error = Some(format!("Could not read the body: {e}"));
                None
            }
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
                None
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.job = None;
                None
            }
        }
    }
}

/// Page `page` of a body as text, its edges moved to whole UTF-8
/// characters.
pub(crate) fn read_page(file: &TempBody, page: usize) -> std::io::Result<String> {
    let start = (page * PAGE) as u64;
    let mut bytes = file.read_range(start, PAGE + 3)?;
    let continuation = |b: u8| b & 0xC0 == 0x80;
    let skip = if page > 0 {
        bytes
            .iter()
            .take(3)
            .take_while(|&&b| continuation(b))
            .count()
    } else {
        0
    };
    let mut end = bytes.len().min(PAGE);
    while end < bytes.len() && continuation(bytes[end]) {
        end += 1;
    }
    bytes.truncate(end);
    Ok(String::from_utf8_lossy(&bytes[skip..]).into_owned())
}

/// A row of the JSON tree as shown.
#[derive(Debug, Clone)]
pub(crate) struct FlatRow {
    pub path: String,
    pub key: String,
    pub depth: usize,
    /// Where the value is: an index at each level.
    pub at: Vec<u32>,
}

/// The rows of the tree whose parents are open (the root starts open).
pub(crate) fn flatten(json: &Json, expanded: &HashSet<String>) -> Vec<FlatRow> {
    fn walk(
        value: &Json,
        path: String,
        key: String,
        depth: usize,
        at: Vec<u32>,
        expanded: &HashSet<String>,
        out: &mut Vec<FlatRow>,
    ) {
        let container = matches!(value, Json::Array(_) | Json::Object(_));
        let open = container && (expanded.contains(&path) != (depth == 0));
        out.push(FlatRow {
            path: path.clone(),
            key,
            depth,
            at: at.clone(),
        });
        if !open {
            return;
        }
        match value {
            Json::Object(fields) => {
                for (i, (k, v)) in fields.iter().enumerate() {
                    let mut at = at.clone();
                    at.push(i as u32);
                    walk(
                        v,
                        format!("{path}.{k}"),
                        k.clone(),
                        depth + 1,
                        at,
                        expanded,
                        out,
                    );
                }
            }
            Json::Array(items) => {
                for (i, v) in items.iter().enumerate() {
                    let mut at = at.clone();
                    at.push(i as u32);
                    walk(
                        v,
                        format!("{path}[{i}]"),
                        format!("[{i}]"),
                        depth + 1,
                        at,
                        expanded,
                        out,
                    );
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(
        json,
        "$".into(),
        "(root)".into(),
        0,
        Vec::new(),
        expanded,
        &mut out,
    );
    out
}

/// The value at `at`.
pub(crate) fn node_at<'a>(json: &'a Json, at: &[u32]) -> Option<&'a Json> {
    at.iter().try_fold(json, |node, &i| match node {
        Json::Object(fields) => fields.get(i as usize).map(|(_, v)| v),
        Json::Array(items) => items.get(i as usize),
        _ => None,
    })
}

/// A cheap signature of the open paths (the rows change with it).
pub(crate) fn signature(expanded: &HashSet<String>) -> u64 {
    let mut sig = expanded.len() as u64;
    for path in expanded {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        path.hash(&mut h);
        sig ^= h.finish();
    }
    sig
}

/// Reads JSON for the tree in a thread.
pub(crate) fn parse_later(
    text: Arc<String>,
    ctx: &egui::Context,
) -> mpsc::Receiver<Result<Json, String>> {
    let (tx, rx) = mpsc::channel();
    let ctx = ctx.clone();
    let _ = std::thread::Builder::new()
        .name("http-json-tree".into())
        .spawn(move || {
            let _ = tx.send(phpide_http::json::parse(text.trim()));
            ctx.request_repaint();
        });
    rx
}

/// Whether a content type or the bytes say SVG.
pub(crate) fn is_svg(content_type: &str, body: &[u8]) -> bool {
    if content_type.contains("svg") {
        return true;
    }
    let head = String::from_utf8_lossy(&body[..body.len().min(512)]).to_ascii_lowercase();
    let head = head.trim_start();
    head.starts_with("<svg") || (head.starts_with("<?xml") && head.contains("<svg"))
}

/// Whether the bytes are an image the preview reads.
pub(crate) fn sniff_image(body: &[u8]) -> bool {
    image::guess_format(body).is_ok_and(|f| {
        matches!(
            f,
            image::ImageFormat::Png
                | image::ImageFormat::Jpeg
                | image::ImageFormat::Gif
                | image::ImageFormat::WebP
                | image::ImageFormat::Bmp
                | image::ImageFormat::Ico
        )
    })
}

/// The largest side an SVG is drawn at.
const SVG_SIDE: f32 = 1024.0;

/// The system's fonts for the text of SVG images, read once.
fn svg_fonts() -> Arc<resvg::usvg::fontdb::Database> {
    static FONTS: OnceLock<Arc<resvg::usvg::fontdb::Database>> = OnceLock::new();
    FONTS
        .get_or_init(|| {
            let mut db = resvg::usvg::fontdb::Database::new();
            db.load_system_fonts();
            Arc::new(db)
        })
        .clone()
}

/// An image response decoded for the preview (PNG, JPEG, GIF's first
/// frame, WebP, BMP, ICO, SVG).
pub(crate) fn decode_image(content_type: &str, body: &[u8]) -> Result<egui::ColorImage, String> {
    if is_svg(content_type, body) {
        let options = resvg::usvg::Options {
            fontdb: svg_fonts(),
            ..resvg::usvg::Options::default()
        };
        let tree = resvg::usvg::Tree::from_data(body, &options).map_err(|e| e.to_string())?;
        let size = tree.size();
        let scale = (SVG_SIDE / size.width().max(size.height())).min(4.0);
        let (w, h) = (
            (size.width() * scale).ceil().max(1.0) as u32,
            (size.height() * scale).ceil().max(1.0) as u32,
        );
        let mut pixmap =
            resvg::tiny_skia::Pixmap::new(w, h).ok_or("the SVG has no size to draw")?;
        resvg::render(
            &tree,
            resvg::tiny_skia::Transform::from_scale(scale, scale),
            &mut pixmap.as_mut(),
        );
        return Ok(egui::ColorImage::from_rgba_premultiplied(
            [w as usize, h as usize],
            pixmap.data(),
        ));
    }
    let img = image::load_from_memory(body).map_err(|e| e.to_string())?;
    let rgba = img.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Ok(egui::ColorImage::from_rgba_unmultiplied(
        size,
        rgba.as_raw(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_cut_and_found() {
        let text = format!("a\nbc\n{}\nend", "x".repeat(LINE_CAP * 2 + 10));
        let lines = line_starts(&text);
        assert_eq!(lines.len(), 6);
        assert_eq!(line(&text, &lines, 0), "a");
        assert_eq!(line(&text, &lines, 1), "bc");
        assert_eq!(line(&text, &lines, 2).len(), LINE_CAP);
        assert_eq!(line(&text, &lines, 5), "end");
        let doc = TextDoc::new(text);
        assert_eq!(doc.line_of(0), 0);
        assert_eq!(doc.line_of(3), 1);
        assert_eq!(doc.line_of(doc.text.len() - 1), 5);
        // A multi-byte character is never cut.
        let wide = "é".repeat(LINE_CAP);
        for start in line_starts(&wide) {
            assert!(wide.is_char_boundary(start));
        }
    }

    #[test]
    fn json_rows_follow_what_is_open() {
        let json = phpide_http::json::parse(r#"{"a":[1,2,{"b":true}],"c":null}"#).unwrap();
        let mut open = HashSet::new();
        let rows = flatten(&json, &open);
        assert_eq!(
            rows.iter().map(|r| r.key.as_str()).collect::<Vec<_>>(),
            ["(root)", "a", "c"]
        );
        open.insert("$.a".to_string());
        open.insert("$.a[2]".to_string());
        let rows = flatten(&json, &open);
        assert_eq!(
            rows.iter().map(|r| r.path.as_str()).collect::<Vec<_>>(),
            ["$", "$.a", "$.a[0]", "$.a[1]", "$.a[2]", "$.a[2].b", "$.c"]
        );
        assert_eq!(node_at(&json, &rows[5].at), Some(&Json::Bool(true)));
        assert_ne!(signature(&open), signature(&HashSet::new()));
    }
}
