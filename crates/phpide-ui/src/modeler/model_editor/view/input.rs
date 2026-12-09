//! The canvas's pointer and keyboard (38.4), as actions: what a press, a
//! drag, a click and a double click mean for the tool in hand and for what
//! is under the pointer. What is being dragged is view state, kept in
//! egui's memory.

use eframe::egui::{self, Key, Modifiers};
use phpide_schema::diagram::Point;

use super::super::geometry::{Hit, TablePart};
use super::super::state::{Item, ModelTab, Tool};
use super::super::update::{Action, Canvas};

/// What a drag does, decided when it starts.
#[derive(Debug, Clone, PartialEq)]
enum Drag {
    Move,
    Pan,
    Marquee { from: Point, additive: bool },
    Link,
    Resize(u32),
    Nothing,
}

/// The item a hit selects.
pub(crate) fn item_of(hit: &Hit) -> Item {
    match hit {
        Hit::Note(id) => Item::Note(*id),
        Hit::Table { id, .. } => Item::Table(*id),
        Hit::Line(item) => *item,
        Hit::AreaLabel(id) => Item::Area(*id),
    }
}

pub(crate) struct Pointer<'a> {
    pub(crate) tab: &'a ModelTab,
    pub(crate) response: &'a egui::Response,
    pub(crate) area: egui::Rect,
    pub(crate) hit: Option<&'a Hit>,
}

impl Pointer<'_> {
    fn plane(&self, pos: egui::Pos2) -> Point {
        self.tab
            .to_plane(pos.x - self.area.min.x, pos.y - self.area.min.y)
    }

    fn panning(&self, ui: &egui::Ui) -> bool {
        self.tab.tool == Tool::Hand
            || ui.input(|i| i.key_down(Key::Space) || i.pointer.middle_down())
    }
}

pub(crate) fn pointer(p: &Pointer, ui: &egui::Ui, actions: &mut Vec<Action>) {
    let id = p.response.id.with("drag");
    let shift = ui.input(|i| i.modifiers.shift);
    if p.response.drag_started() {
        // A drag starts where the button went down, not where the pointer
        // is once it has moved far enough to count as a drag.
        let origin = ui
            .input(|i| i.pointer.press_origin())
            .or_else(|| p.response.interact_pointer_pos());
        let drag = origin.map_or(Drag::Nothing, |pos| {
            let at = p.plane(pos);
            let hit = p.tab.hit(at);
            drag_start(p, ui, (at, hit.as_ref()), shift, actions)
        });
        ui.data_mut(|d| d.insert_temp(id, drag));
    }
    let drag = ui.data(|d| d.get_temp::<Drag>(id)).unwrap_or(Drag::Nothing);
    if p.response.dragged() {
        let delta = p.response.drag_delta();
        let current = p.response.interact_pointer_pos().map(|pos| p.plane(pos));
        let zoom = p.tab.zoom;
        match (&drag, current) {
            (Drag::Move, _) => actions.push(Action::Move {
                dx: delta.x / zoom,
                dy: delta.y / zoom,
            }),
            (Drag::Pan, _) => actions.push(Action::Pan {
                dx: delta.x,
                dy: delta.y,
            }),
            (Drag::Marquee { from, .. }, Some(to)) => {
                actions.push(Action::Marquee { from: *from, to })
            }
            (Drag::Link, Some(to)) => actions.push(Action::LinkMove(to)),
            (Drag::Resize(note), _) => actions.push(Action::ResizeNote {
                id: *note,
                dx: delta.x / zoom,
                dy: delta.y / zoom,
            }),
            _ => {}
        }
    }
    if p.response.drag_stopped() {
        match drag {
            Drag::Move => actions.extend([Action::Snap, Action::MoveEnd]),
            Drag::Resize(_) => actions.push(Action::MoveEnd),
            Drag::Marquee { additive, .. } => actions.push(Action::MarqueeEnd { additive }),
            Drag::Link => actions.push(Action::LinkEnd {
                target: link_target(p.hit),
            }),
            Drag::Pan | Drag::Nothing => {}
        }
        ui.data_mut(|d| d.remove::<Drag>(id));
    }
    clicks(p, ui, shift, actions);
    wheel(p, ui, actions);
}

fn drag_start(
    p: &Pointer,
    ui: &egui::Ui,
    (at, hit): (Point, Option<&Hit>),
    shift: bool,
    actions: &mut Vec<Action>,
) -> Drag {
    if p.panning(ui) {
        return Drag::Pan;
    }
    match (p.tab.tool, hit) {
        (
            Tool::Select | Tool::Relation,
            Some(Hit::Table {
                id,
                part: TablePart::Handle(column),
            }),
        ) => {
            actions.push(Action::LinkStart {
                table: *id,
                column: Some(column.clone()),
                at,
            });
            Drag::Link
        }
        (Tool::Relation, Some(Hit::Table { id, part })) => {
            let column = match part {
                TablePart::Column(c) | TablePart::Handle(c) => Some(c.clone()),
                TablePart::Header => None,
            };
            actions.push(Action::LinkStart {
                table: *id,
                column,
                at,
            });
            Drag::Link
        }
        (Tool::Select, Some(Hit::Note(note))) if near_grip(p, *note, at) => {
            actions.push(Action::MoveStart);
            Drag::Resize(*note)
        }
        (Tool::Select, Some(hit @ (Hit::Table { .. } | Hit::Note(_) | Hit::AreaLabel(_)))) => {
            let item = item_of(hit);
            if !p.tab.selection.contains(&item) {
                actions.push(Action::Select {
                    item: Some(item),
                    additive: shift,
                });
            }
            actions.push(Action::MoveStart);
            Drag::Move
        }
        (Tool::Select | Tool::Area, None) | (Tool::Area, _) => Drag::Marquee {
            from: at,
            additive: shift,
        },
        _ => Drag::Nothing,
    }
}

/// Whether a point is at the resize grip of a selected sticky note.
fn near_grip(p: &Pointer, note: u32, at: Point) -> bool {
    if !p.tab.selection.contains(&Item::Note(note)) {
        return false;
    }
    let Some(name) = p
        .tab
        .model()
        .notes
        .iter()
        .find(|n| n.id == note)
        .map(|n| &n.name)
    else {
        return false;
    };
    p.tab.note_rect(name).is_some_and(|r| {
        (r.max.x - at.x).abs() * p.tab.zoom < 14.0 && (r.max.y - at.y).abs() * p.tab.zoom < 14.0
    })
}

/// Where a relationship being drawn lands.
fn link_target(hit: Option<&Hit>) -> Option<(u32, Option<String>)> {
    match hit {
        Some(Hit::Table { id, part }) => Some((
            *id,
            match part {
                TablePart::Column(c) | TablePart::Handle(c) => Some(c.clone()),
                TablePart::Header => None,
            },
        )),
        _ => None,
    }
}

fn clicks(p: &Pointer, ui: &egui::Ui, shift: bool, actions: &mut Vec<Action>) {
    let at = p.response.interact_pointer_pos().map(|pos| p.plane(pos));
    if p.response.double_clicked() {
        match p.hit {
            Some(Hit::Table {
                id,
                part: TablePart::Header,
            }) => actions.push(Action::StartRename(Item::Table(*id))),
            Some(Hit::Table {
                id,
                part: TablePart::Column(column),
            }) => actions.push(Action::StartColumnRename {
                id: *id,
                column: column.clone(),
            }),
            Some(Hit::Table { id, .. }) => actions.push(Action::OpenTable(Some(*id))),
            Some(Hit::AreaLabel(id)) => actions.push(Action::StartRename(Item::Area(*id))),
            _ => {}
        }
        return;
    }
    if !p.response.clicked() {
        return;
    }
    p.response.request_focus();
    match (p.tab.tool, at) {
        (Tool::Table, Some(at)) => {
            actions.push(Action::PlaceTable(Point::new(at.x - 90.0, at.y - 17.0)))
        }
        (Tool::Note, Some(at)) => actions.push(Action::PlaceNote(at)),
        (Tool::Hand | Tool::Relation, _) => {}
        _ => actions.push(Action::Select {
            item: p.hit.map(item_of),
            additive: shift,
        }),
    }
    let _ = ui;
}

fn wheel(p: &Pointer, ui: &egui::Ui, actions: &mut Vec<Action>) {
    let Some(pos) = p.response.hover_pos() else {
        return;
    };
    let (zoom, scroll) = ui.input(|i| (i.zoom_delta(), i.smooth_scroll_delta));
    let anchor = Point::new(pos.x - p.area.min.x, pos.y - p.area.min.y);
    if (zoom - 1.0).abs() > f32::EPSILON {
        actions.push(Action::ZoomBy {
            factor: zoom,
            anchor,
        });
    } else if scroll != egui::Vec2::ZERO {
        actions.push(Action::Pan {
            dx: scroll.x,
            dy: scroll.y,
        });
    }
}

/// The keys of the canvas, when it has the keyboard or nothing has.
pub(crate) fn keys(
    tab: &ModelTab,
    ui: &egui::Ui,
    (canvas, id): (Canvas, egui::Id),
    actions: &mut Vec<Action>,
) {
    if focus_elsewhere(ui, id) {
        return;
    }
    ui.input(|i| {
        for event in &i.events {
            match event {
                egui::Event::Copy => actions.push(Action::Copy),
                egui::Event::Cut => actions.push(Action::Cut),
                egui::Event::Paste(text) => actions.push(Action::Paste(text.clone())),
                _ => {}
            }
        }
        let command = i.modifiers.command;
        let pressed = |key: Key| i.key_pressed(key);
        if command && pressed(Key::Z) {
            actions.push(if i.modifiers.shift {
                Action::Redo
            } else {
                Action::Undo
            });
        } else if command && pressed(Key::Y) {
            actions.push(Action::Redo);
        } else if command && pressed(Key::A) {
            actions.push(Action::SelectAll);
        } else if command && pressed(Key::D) {
            actions.push(Action::Duplicate);
        } else if command && pressed(Key::G) {
            actions.push(Action::GroupSelection);
        } else if command && pressed(Key::Num0) {
            actions.push(Action::Fit(canvas));
        } else if command && (pressed(Key::Equals) || pressed(Key::Plus)) {
            actions.push(Action::ZoomTo {
                zoom: tab.zoom * 1.25,
                canvas,
            });
        } else if command && pressed(Key::Minus) {
            actions.push(Action::ZoomTo {
                zoom: tab.zoom / 1.25,
                canvas,
            });
        } else if !command {
            plain_keys(tab, i, actions);
        }
    });
}

/// Whether another widget has the keyboard: a field of the Inspector, the
/// rename box, the DBML panel's editor.
fn focus_elsewhere(ui: &egui::Ui, canvas: egui::Id) -> bool {
    ui.memory(|m| m.focused())
        .is_some_and(|focused| focused != canvas)
}

fn plain_keys(tab: &ModelTab, i: &egui::InputState, actions: &mut Vec<Action>) {
    let pressed = |key: Key| i.key_pressed(key);
    if pressed(Key::Delete) || pressed(Key::Backspace) {
        actions.push(Action::Delete);
    } else if pressed(Key::F2) {
        if let Some(item @ (Item::Table(_) | Item::Area(_))) = tab.single() {
            actions.push(Action::StartRename(item));
        }
    } else if pressed(Key::Enter) {
        if let Some(Item::Table(id)) = tab.single() {
            actions.push(Action::OpenTable(Some(id)));
        }
    } else if pressed(Key::Escape) {
        if tab.tool != Tool::Select {
            actions.push(Action::SetTool(Tool::Select));
        } else {
            actions.push(Action::Select {
                item: None,
                additive: false,
            });
        }
    }
    let step = if i.modifiers.shift { 24.0 } else { 4.0 };
    for (key, dx, dy) in [
        (Key::ArrowLeft, -step, 0.0),
        (Key::ArrowRight, step, 0.0),
        (Key::ArrowUp, 0.0, -step),
        (Key::ArrowDown, 0.0, step),
    ] {
        if pressed(key) && !tab.selection.is_empty() {
            actions.push(Action::Nudge { dx, dy });
        }
    }
    if i.modifiers == Modifiers::NONE {
        for tool in Tool::ALL {
            let key = Key::from_name(tool.key());
            if key.is_some_and(|k| i.key_pressed(k)) {
                actions.push(Action::SetTool(tool));
            }
        }
    }
}

/// The shortcuts the canvas keeps for itself while a model tab is in
/// front and no field has the keyboard.
pub(crate) fn owns_shortcut(shortcut: &egui::KeyboardShortcut) -> bool {
    let command = Modifiers::COMMAND;
    let command_shift = Modifiers::COMMAND | Modifiers::SHIFT;
    [
        (command, Key::Z),
        (command_shift, Key::Z),
        (command, Key::Y),
        (command, Key::A),
        (command, Key::D),
        (command, Key::G),
        (command, Key::C),
        (command, Key::X),
        (command, Key::V),
        (command, Key::Num0),
        (Modifiers::NONE, Key::Delete),
        (Modifiers::NONE, Key::Backspace),
        (Modifiers::NONE, Key::F2),
        (Modifiers::NONE, Key::Enter),
    ]
    .iter()
    .any(|(modifiers, key)| crate::commands::is_chord(shortcut, *modifiers, *key))
}
