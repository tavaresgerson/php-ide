//! Editor state of the window: one view per open buffer in the main pane,
//! an optional split pane (a second view, possibly of the same buffer),
//! and the syntax state shared by all views of a buffer.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use eframe::egui;
use phpide_core::{Buffer, Workspace};
use phpide_editor::{EditorView, Syntax, ViewCommand};
use phpide_php::filetype::{self, Detected};

/// `(pattern or path, file type id)` pairs from the settings.
type Pairs = Vec<(String, String)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pane {
    Primary,
    Secondary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SplitAxis {
    /// Side by side.
    Right,
    /// One above the other.
    Down,
}

pub(crate) struct SplitPane {
    pub axis: SplitAxis,
    /// Share of the first pane.
    pub fraction: f32,
    pub buffer: u64,
    pub view: EditorView,
}

pub(crate) struct EditorArea {
    syntaxes: HashMap<u64, Syntax>,
    views: HashMap<u64, EditorView>,
    pub split: Option<SplitPane>,
    /// Pane that receives editor commands (the last one focused).
    pub focus: Pane,
    /// Screen rect of the focused caret (completion popup anchor).
    pub caret_rect: Option<egui::Rect>,
    /// The lines of the active file drawn last frame: `(file, first, last)`.
    pub visible: Option<(PathBuf, usize, usize)>,
    /// An editor pane had keyboard focus last frame (editor shortcuts only
    /// apply then, or when nothing else is focused).
    pub editor_focused: bool,
    /// Give keyboard focus to the focused pane on its next frame (file
    /// opened, popup closed).
    focus_request: bool,
    /// Buffer shown by the primary pane last frame.
    last_active: Option<u64>,
    /// User patterns and per-file overrides (from settings).
    file_types: (Pairs, Pairs),
}

impl Default for EditorArea {
    fn default() -> Self {
        Syntax::warm_up();
        EditorArea {
            syntaxes: HashMap::new(),
            views: HashMap::new(),
            split: None,
            focus: Pane::Primary,
            caret_rect: None,
            visible: None,
            editor_focused: false,
            focus_request: false,
            last_active: None,
            file_types: (Vec::new(), Vec::new()),
        }
    }
}

impl EditorArea {
    /// Notes what `pane` drew: whether it has the keyboard and, when it is
    /// the focused pane (which it returns), the caret's rect and the lines
    /// in view of the active file (`active`).
    pub fn shown(
        &mut self,
        pane: Pane,
        active: bool,
        path: &Option<PathBuf>,
        output: &phpide_editor::EditorOutput,
    ) -> bool {
        if output.focused {
            self.focus = pane;
            self.editor_focused = true;
        }
        let focused = self.split.is_none() || self.focus == pane;
        if focused {
            self.caret_rect = output.caret_rect;
            if active {
                self.visible = path
                    .clone()
                    .map(|p| (p, output.first_visible_line, output.last_visible_line));
            }
        }
        focused
    }

    /// The lines of `path` worth decorating or resolving now: those drawn
    /// last frame and a screen above and below (`None` before it is drawn).
    /// A large file has a thousand inlay hints and a hundred code lenses;
    /// working on all of them every frame held the window while paging.
    pub fn near_view(&self, path: Option<&Path>) -> Option<std::ops::RangeInclusive<usize>> {
        let (file, first, last) = self.visible.as_ref()?;
        if Some(file.as_path()) != path {
            return None;
        }
        let screen = last.saturating_sub(*first) + 1;
        Some(first.saturating_sub(screen)..=last + screen)
    }

    /// Moves keyboard focus to the focused pane on its next frame.
    pub fn request_focus(&mut self) {
        self.focus_request = true;
    }

    /// Notes the active buffer; switching to another one focuses its editor.
    pub fn note_active(&mut self, ws: &Workspace) {
        let active = ws.active_buffer().map(|b| b.id);
        if active.is_some() && active != self.last_active {
            self.focus = Pane::Primary;
            self.focus_request = true;
        }
        self.last_active = active;
    }

    /// Whether `pane` should take focus now (consumes the request).
    pub fn take_focus_request(&mut self, pane: Pane) -> bool {
        let focused = self.split.is_none() || self.focus == pane;
        if self.focus_request && focused {
            self.focus_request = false;
            return true;
        }
        false
    }

    /// Applies the user's file-type patterns and per-file overrides;
    /// buffers whose type changes get a new syntax.
    pub fn set_file_types(
        &mut self,
        patterns: &[(String, String)],
        overrides: &[(String, String)],
    ) {
        if self.file_types.0 != patterns || self.file_types.1 != overrides {
            self.file_types = (patterns.to_vec(), overrides.to_vec());
            self.syntaxes.clear();
        }
    }

    /// The file type of `buffer`: per-file override, user patterns, then
    /// the built-in patterns and the first line.
    pub fn detect(&self, buffer: &Buffer) -> Detected {
        let Some(path) = buffer.path.as_deref() else {
            return Detected::Known(filetype::by_id("php").expect("PHP type"));
        };
        let key = path.to_string_lossy();
        if let Some(file_type) = self
            .file_types
            .1
            .iter()
            .find(|(p, _)| *p == key)
            .and_then(|(_, id)| filetype::by_id(id))
        {
            return Detected::Known(file_type);
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let rope = buffer.document.rope();
        let first_line: String = if rope.len_lines() > 0 {
            rope.line(0).chars().take(200).collect()
        } else {
            String::new()
        };
        filetype::detect_with(&name, &first_line, &self.file_types.0)
    }

    fn ensure_syntax(&mut self, buffer: &Buffer) {
        if !self.syntaxes.contains_key(&buffer.id) {
            let detected = self.detect(buffer);
            self.syntaxes.insert(buffer.id, Syntax::for_type(&detected));
        }
    }

    pub fn syntax(&mut self, buffer: &Buffer) -> &mut Syntax {
        self.ensure_syntax(buffer);
        self.syntaxes
            .get_mut(&buffer.id)
            .expect("syntax just created")
    }

    /// View and syntax of a pane's buffer, borrowed together.
    pub fn pane_parts(&mut self, pane: Pane, buffer: &Buffer) -> (&mut EditorView, &mut Syntax) {
        self.ensure_syntax(buffer);
        let syntax = self
            .syntaxes
            .get_mut(&buffer.id)
            .expect("syntax just created");
        let view = match (pane, self.split.as_mut()) {
            (Pane::Secondary, Some(split)) => &mut split.view,
            _ => self.views.entry(buffer.id).or_default(),
        };
        (view, syntax)
    }

    /// Index of the buffer shown in `pane`.
    pub fn pane_buffer(&self, pane: Pane, ws: &Workspace) -> Option<usize> {
        match pane {
            Pane::Primary => (ws.active < ws.buffers.len()).then_some(ws.active),
            Pane::Secondary => {
                let id = self.split.as_ref()?.buffer;
                ws.buffers.iter().position(|b| b.id == id)
            }
        }
    }

    /// Drops the state of closed buffers (and the split showing one).
    pub fn retain_open(&mut self, ws: &Workspace) {
        let open: Vec<u64> = ws.buffers.iter().map(|b| b.id).collect();
        self.views.retain(|id, _| open.contains(id));
        self.syntaxes.retain(|id, _| open.contains(id));
        if self
            .split
            .as_ref()
            .is_some_and(|s| !open.contains(&s.buffer))
        {
            self.split = None;
            self.focus = Pane::Primary;
        }
    }

    /// Opens the active buffer in a second pane.
    pub fn split(&mut self, ws: &Workspace, axis: SplitAxis) {
        let Some(buffer) = ws.active_buffer() else {
            return;
        };
        let mut view = EditorView::new();
        if let Some(primary) = self.views.get(&buffer.id) {
            view.selection = primary.selection.clone();
            view.scroll = primary.scroll;
        }
        self.split = Some(SplitPane {
            axis,
            fraction: 0.5,
            buffer: buffer.id,
            view,
        });
        self.focus = Pane::Secondary;
    }

    pub fn unsplit(&mut self) -> bool {
        self.focus = Pane::Primary;
        self.split.take().is_some()
    }

    /// Runs an editor command on the focused pane.
    pub fn run(&mut self, command: ViewCommand, ws: &mut Workspace) -> bool {
        let pane = if self.split.is_some() {
            self.focus
        } else {
            Pane::Primary
        };
        let Some(index) = self.pane_buffer(pane, ws) else {
            return false;
        };
        let buffer = &mut ws.buffers[index];
        let (view, syntax) = self.pane_parts(pane, buffer);
        view.run(command, buffer, syntax)
    }

    /// Drops every view's cached layouts (snapshot renders use a fresh
    /// egui context and font atlas).
    #[cfg(test)]
    pub fn clear_layouts(&mut self) {
        for view in self.views.values_mut() {
            view.clear_layouts();
        }
        if let Some(split) = self.split.as_mut() {
            split.view.clear_layouts();
        }
    }

    /// Selects `anchor..head` in the active buffer's view (snippet stops,
    /// rename).
    pub fn select(&mut self, ws: &mut Workspace, anchor: usize, head: usize) {
        let pane = if self.split.is_some() {
            self.focus
        } else {
            Pane::Primary
        };
        let Some(index) = self.pane_buffer(pane, ws) else {
            return;
        };
        let (view, _) = self.pane_parts(pane, &ws.buffers[index]);
        view.set_caret(&ws.buffers[index].document, head, false);
        view.set_selection(
            &mut ws.buffers[index],
            phpide_editor::selection::Selection::single(anchor, head),
        );
    }

    /// The primary selection of the active view, `(start, end)`.
    pub fn selection(&mut self, ws: &Workspace) -> Option<(usize, usize)> {
        let pane = if self.split.is_some() {
            self.focus
        } else {
            Pane::Primary
        };
        let index = self.pane_buffer(pane, ws)?;
        let (view, _) = self.pane_parts(pane, &ws.buffers[index]);
        let range = view.selection.primary();
        Some((range.start(), range.end()))
    }

    fn focused_pane(&self) -> Pane {
        if self.split.is_some() {
            self.focus
        } else {
            Pane::Primary
        }
    }

    /// Index of the buffer the focused pane shows.
    pub fn focused_buffer(&self, ws: &Workspace) -> Option<usize> {
        self.pane_buffer(self.focused_pane(), ws)
    }

    /// The focused pane's view, and the index of its buffer.
    pub fn focused_view(&mut self, ws: &Workspace) -> Option<(usize, &mut EditorView)> {
        let pane = self.focused_pane();
        let index = self.pane_buffer(pane, ws)?;
        let (view, _) = self.pane_parts(pane, &ws.buffers[index]);
        Some((index, view))
    }

    /// Applies `changes` to the active buffer through the view that shows
    /// it, as an edit made there (linked tag names follow, undo restores
    /// the caret); the caret goes to `caret`. Returns the caret after it,
    /// `None` when the focused view shows another buffer (nothing done).
    pub fn apply_to_active(
        &mut self,
        ws: &mut Workspace,
        changes: phpide_core::ChangeSet,
        caret: usize,
    ) -> Option<usize> {
        let pane = self.focused_pane();
        let index = self.pane_buffer(pane, ws).filter(|i| *i == ws.active)?;
        let buffer = &mut ws.buffers[index];
        let (view, _) = self.pane_parts(pane, buffer);
        view.sync(&buffer.document);
        let edit = phpide_editor::Edit {
            changes,
            selection: phpide_editor::Selection::point(caret),
            kind: phpide_core::EditKind::Other,
        };
        view.apply(buffer, edit).then(|| view.primary_caret())
    }

    /// Tests: an edit made in the focused pane as the keyboard makes it
    /// (`make` builds it from the text, the selection and the settings).
    /// Returns the primary caret after it.
    #[cfg(test)]
    pub fn edit_focused(
        &mut self,
        ws: &mut Workspace,
        make: impl FnOnce(
            &phpide_editor::selection::Selection,
            &Buffer,
            &phpide_editor::EditConfig,
        ) -> phpide_editor::Edit,
    ) -> usize {
        let pane = self.focused_pane();
        let index = self.pane_buffer(pane, ws).expect("a buffer");
        let buffer = &mut ws.buffers[index];
        let (view, _) = self.pane_parts(pane, buffer);
        view.sync(&buffer.document);
        let edit = make(&view.selection, buffer, &view.config);
        view.apply(buffer, edit);
        view.primary_caret()
    }

    /// Tests: types `text` at the focused pane's carets.
    #[cfg(test)]
    pub fn type_text(&mut self, ws: &mut Workspace, text: &str) -> usize {
        self.edit_focused(ws, |selection, buffer, config| {
            phpide_editor::edit::insert_text(buffer.document.rope(), selection, text, config)
        })
    }

    /// Moves the caret of the active buffer's view (completion, jumps).
    pub fn set_caret(&mut self, ws: &mut Workspace, pos: usize) {
        let pane = if self.split.is_some() {
            self.focus
        } else {
            Pane::Primary
        };
        let Some(index) = self.pane_buffer(pane, ws) else {
            return;
        };
        let buffer = &ws.buffers[index];
        let (view, _) = self.pane_parts(pane, buffer);
        view.set_caret(&buffer.document, pos, false);
    }
}
