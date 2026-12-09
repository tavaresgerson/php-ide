//! Small values the actions of a model tab carry: the canvas's size, an
//! export's kind and an alignment.

use phpide_schema::Dialect;

/// The canvas's size, which a few actions need to keep things centered.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Canvas {
    pub(crate) width: f32,
    pub(crate) height: f32,
}

/// What Export ▸ writes next to the model (40.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExportKind {
    /// The model's script for a dialect (its own, or another).
    Sql(Dialect),
    Png {
        transparent: bool,
    },
    Svg,
    Html,
    Markdown,
}

/// How a selection lines up (38.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Align {
    Left,
    Top,
    Right,
    Bottom,
    DistributeHorizontally,
    DistributeVertically,
}
