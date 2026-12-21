//! What a frame of the editor reports to the host: edits, clicks, the
//! caret's place and the lines drawn.

use eframe::egui::{Rect, Response};

/// A click on the gutter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GutterClick {
    /// Click on a line number (toggle a breakpoint there).
    LineNumber(usize),
}

/// Where a right click landed, for the host's context menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextTarget {
    /// In the text, at this char (the caret is already there, unless the
    /// click fell inside the selection, which is kept).
    Text(usize),
    /// On the gutter, at this line.
    Gutter(usize),
}

/// What one frame of [`super::Editor::show`] did.
#[derive(Default)]
pub struct EditorOutput {
    /// The widget's response (`None` when nothing was drawn).
    pub response: Option<Response>,
    /// The document changed this frame (in this view).
    pub edited: bool,
    /// Text typed this frame (completion triggers).
    pub typed: String,
    /// The selection changed this frame.
    pub selection_changed: bool,
    /// A click on the gutter this frame.
    pub gutter_click: Option<GutterClick>,
    /// Ctrl+click on a char (go to declaration).
    pub ctrl_click: Option<usize>,
    /// Click on a code lens: its index in the decorations.
    pub lens_click: Option<usize>,
    /// Right click this frame: the host opens its context menu.
    pub context: Option<ContextTarget>,
    /// Char under the pointer in the text area.
    pub hover: Option<usize>,
    /// Screen rect of the primary caret (completion popup anchor).
    pub caret_rect: Option<Rect>,
    /// Line under the pointer on the vertical scrollbar.
    pub scrollbar_hover_line: Option<usize>,
    /// The user tried to edit a read-only buffer.
    pub blocked_edit: bool,
    /// The editor has the keyboard.
    pub focused: bool,
    /// The first line drawn.
    pub first_visible_line: usize,
    /// The last line drawn (code lenses are resolved for what is in view).
    pub last_visible_line: usize,
}

/// The first and last lines of `visible`, the rows drawn with their line.
pub(super) fn drawn_lines<T>(visible: &[(usize, usize, T)]) -> (usize, usize) {
    let line = |row: Option<&(usize, usize, T)>| row.map_or(0, |row| row.1);
    (line(visible.first()), line(visible.last()))
}
