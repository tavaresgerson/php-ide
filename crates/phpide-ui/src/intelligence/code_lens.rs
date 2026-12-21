//! Code lenses of the active file: the list the server sends, resolved
//! near the view once it stands still, and what a click on one does.

use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use phpide_lsp::Location;
use serde_json::{json, Value};

/// A code lens of the active file.
#[derive(Debug, Clone, PartialEq)]
pub struct Lens {
    /// Its line.
    pub line0: usize,
    /// Empty until resolved.
    pub title: String,
    /// The LSP `Command`, when there is one.
    pub command: Option<Value>,
    /// The lens as the server sent it (for `codeLens/resolve`).
    pub raw: Value,
}

/// Lenses from a `textDocument/codeLens` answer, by line.
pub fn parse_lenses(value: &Value) -> Vec<Lens> {
    let mut lenses: Vec<Lens> = value
        .as_array()
        .map(|a| a.iter().filter_map(lens_of).collect())
        .unwrap_or_default();
    lenses.sort_by_key(|l| (l.line0, l.raw["range"]["start"]["character"].as_u64()));
    lenses
}

fn lens_of(value: &Value) -> Option<Lens> {
    let line0 = value["range"]["start"]["line"].as_u64()? as usize;
    let command = value.get("command").filter(|c| c.is_object()).cloned();
    let title = command
        .as_ref()
        .and_then(|c| c["title"].as_str())
        .unwrap_or_default()
        .to_string();
    Some(Lens {
        line0,
        title,
        command,
        raw: value.clone(),
    })
}

/// A resolved lens's title and command, moved out of the answer: a lens of
/// references carries every location (a thousand of them in WordPress), and
/// copying that on the window's thread held frames for milliseconds.
fn resolve_into(lens: &mut Lens, mut resolved: Value) {
    if resolved["range"]["start"]["line"].as_u64().is_none() {
        return;
    }
    let command = resolved
        .get_mut("command")
        .map(Value::take)
        .filter(Value::is_object);
    lens.title = command
        .as_ref()
        .and_then(|c| c["title"].as_str())
        .unwrap_or_default()
        .to_string();
    lens.command = command;
}

/// How long the view stands still before its lenses are resolved: paging
/// through a file asks for nothing until it stops.
const LENS_SETTLE: Duration = Duration::from_millis(200);

/// The code lenses of the active file.
#[derive(Default)]
pub struct CodeLensState {
    /// `(file, revision, lenses)` shown now.
    pub current: Option<(PathBuf, u64, Vec<Lens>)>,
    /// The list asked for: `(file, revision, answer)`.
    pending: Option<(PathBuf, u64, mpsc::Receiver<Value>)>,
    /// Resolves in flight, by lens index.
    resolving: Vec<(usize, mpsc::Receiver<Value>)>,
    /// The server asked for a refresh.
    pub stale: bool,
    /// The view lenses wait for: `(file, first line, since when)`.
    settled: Option<(PathBuf, usize, Instant)>,
}

impl CodeLensState {
    /// Forgets the lenses (the file has no server, or lenses are off).
    pub fn clear(&mut self) {
        *self = CodeLensState::default();
    }

    /// Takes the answer to the last list asked, if it came. Until they are
    /// resolved, lenses keep the title they had, so they do not blink
    /// while typing.
    fn receive(&mut self) {
        let Some((path, revision, rx)) = &self.pending else {
            return;
        };
        match rx.try_recv() {
            Ok(result) => {
                let mut lenses = parse_lenses(&result);
                if let Some((old_path, _, old)) = &self.current {
                    if old_path == path {
                        for lens in lenses.iter_mut().filter(|l| l.command.is_none()) {
                            if let Some(before) = old.iter().find(|o| {
                                o.line0 == lens.line0
                                    && o.raw["data"]["kind"] == lens.raw["data"]["kind"]
                            }) {
                                lens.title = before.title.clone();
                            }
                        }
                    }
                }
                self.current = Some((path.clone(), *revision, lenses));
                self.pending = None;
                self.resolving.clear();
            }
            Err(mpsc::TryRecvError::Disconnected) => self.pending = None,
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }

    /// Whether `view` (a file and its first line drawn) has stood still for
    /// [`LENS_SETTLE`].
    fn still(&mut self, view: Option<(PathBuf, usize)>) -> bool {
        let now = view.as_ref().map(|(p, line)| (p, line));
        if self.settled.as_ref().map(|(p, line, _)| (p, line)) != now {
            self.settled = view.map(|(p, line)| (p, line, Instant::now()));
        }
        self.settled
            .as_ref()
            .is_some_and(|(.., since)| since.elapsed() >= LENS_SETTLE)
    }

    /// Takes the answers in and fills in the lenses of `active` resolved;
    /// once `view` stands still, asks `resolve` (`None`: the server does
    /// not resolve) for the lenses on the `near` lines. Lenses of another
    /// file are resolved by their own server only.
    pub fn resolve(
        &mut self,
        active: Option<&Path>,
        view: Option<(PathBuf, usize)>,
        near: Option<RangeInclusive<usize>>,
        resolve: Option<impl Fn(&Value) -> mpsc::Receiver<Value>>,
    ) {
        self.receive();
        let still = self.still(view);
        let Some((_, _, lenses)) = self
            .current
            .as_mut()
            .filter(|(p, _, _)| Some(p.as_path()) == active)
        else {
            return;
        };
        self.resolving.retain(|(index, rx)| match rx.try_recv() {
            Ok(resolved) => {
                if let Some(lens) = lenses.get_mut(*index) {
                    resolve_into(lens, resolved);
                }
                false
            }
            Err(mpsc::TryRecvError::Empty) => true,
            Err(mpsc::TryRecvError::Disconnected) => false,
        });
        let (Some(resolve), true) = (resolve, still) else {
            return;
        };
        for (index, lens) in lenses.iter_mut().enumerate() {
            let in_view = near
                .as_ref()
                .is_some_and(|lines| lines.contains(&lens.line0));
            if in_view
                && lens.command.is_none()
                && !lens.raw["resolving"].as_bool().unwrap_or(false)
            {
                let rx = resolve(&lens.raw);
                lens.raw["resolving"] = json!(true);
                self.resolving.push((index, rx));
            }
        }
    }

    /// Asks `ask` for the lenses of `path` at `revision`, unless they are
    /// known (and no refresh was asked for) or on their way.
    pub fn request(
        &mut self,
        path: &Path,
        revision: u64,
        ask: impl FnOnce() -> mpsc::Receiver<Value>,
    ) {
        let fresh = self
            .current
            .as_ref()
            .is_some_and(|(p, r, _)| p == path && *r == revision)
            && !self.stale;
        let asked = self
            .pending
            .as_ref()
            .is_some_and(|(p, r, _)| p == path && *r == revision);
        if !fresh && !asked {
            self.stale = false;
            self.pending = Some((path.to_path_buf(), revision, ask()));
        }
    }
}

/// What a click on a lens does.
#[derive(Debug, Clone, PartialEq)]
pub enum LensAction {
    /// Jump to the only location.
    Open(Location),
    /// List the locations (Find tool window), with the lens title.
    List(String, Vec<Location>),
    /// `workspace/executeCommand` on the server.
    Execute(Value),
    /// Nothing to do (no command, or no location).
    None,
}

/// The action of a lens command. `editor.action.showReferences` carries
/// `(uri, position, locations)`, the shape VS Code established and PHPantom
/// sends to clients without `window.showDocument`.
pub fn lens_action(command: &Value) -> LensAction {
    let name = command["command"].as_str().unwrap_or_default();
    match name {
        "" => LensAction::None,
        "editor.action.showReferences" => {
            let locations = phpide_lsp::parse_locations(&command["arguments"][2]);
            match locations.len() {
                0 => LensAction::None,
                1 => LensAction::Open(locations[0].clone()),
                _ => LensAction::List(
                    command["title"].as_str().unwrap_or("Locations").to_string(),
                    locations,
                ),
            }
        }
        _ => LensAction::Execute(command.clone()),
    }
}

#[cfg(test)]
mod tests;
