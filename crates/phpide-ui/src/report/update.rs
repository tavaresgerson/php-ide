//! Update of the Report a Problem dialog (D33): applies an action to the
//! state and returns the effects, and builds the URL of the issue form.
//! No egui and no I/O.

use std::convert::Infallible;

use super::state::{Kind, ReportDialog, REPOSITORY};
use crate::modeler::mvu::{Component, Msg};

/// The longest issue URL the dialog opens. GitHub refuses much longer ones;
/// above it, the long texts go to the clipboard and the form says to paste
/// them.
pub(crate) const MAX_URL: usize = 7000;

/// What a form field says when its text went to the clipboard.
pub(crate) const PASTE_HERE: &str =
    "(Too long for a link: PHP IDE copied it to the clipboard. Paste it here.)";

/// What the view reports.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Action {
    SetKind(Kind),
    SetTitle(String),
    SetWhat(String),
    SetDetails(String),
    OpenIssue,
    CopyText,
    Cancel,
}

/// What the service runs, in order.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Effect {
    OpenUrl(String),
    Copy(String),
    Close,
}

impl Component for ReportDialog {
    type Action = Action;
    type Event = Infallible;
    type Effect = Effect;

    fn update(&mut self, msg: Msg<Action, Infallible>) -> Vec<Effect> {
        // No service answers this dialog: every message is an action.
        let Msg::Action(action) = msg;
        match action {
            Action::SetKind(kind) => self.kind = kind,
            Action::SetTitle(title) => self.title = title,
            Action::SetWhat(what) => self.what = what,
            Action::SetDetails(details) => self.details = details,
            Action::OpenIssue => return open_issue(self),
            Action::CopyText => {
                self.note = Some(format!(
                    "Copied. Paste it into a new issue at {REPOSITORY}/issues."
                ));
                return vec![Effect::Copy(self.full_text())];
            }
            Action::Cancel => return vec![Effect::Close],
        }
        self.note = None;
        Vec::new()
    }
}

/// Opens the form with everything in the link; when that is too long, the
/// details (and, if needed, the description) go to the clipboard instead.
fn open_issue(dialog: &ReportDialog) -> Vec<Effect> {
    let url = issue_url(dialog, &dialog.what, &dialog.details);
    if url.len() <= MAX_URL {
        return vec![Effect::OpenUrl(url), Effect::Close];
    }
    let url = issue_url(dialog, &dialog.what, PASTE_HERE);
    if url.len() <= MAX_URL {
        return vec![
            Effect::Copy(dialog.details.clone()),
            Effect::OpenUrl(url),
            Effect::Close,
        ];
    }
    let both = format!("{}\n\n{}", dialog.what, dialog.details);
    vec![
        Effect::Copy(both),
        Effect::OpenUrl(issue_url(dialog, PASTE_HERE, PASTE_HERE)),
        Effect::Close,
    ]
}

/// The new-issue URL of the dialog's form, with its fields filled by their
/// ids in `.github/ISSUE_TEMPLATE/*.yml`.
pub(crate) fn issue_url(dialog: &ReportDialog, what: &str, details: &str) -> String {
    let facts = &dialog.facts;
    let mut fields: Vec<(&str, &str)> = match dialog.kind {
        Kind::Bug => vec![
            ("template", "bug_report.yml"),
            ("what", what),
            ("log", details),
        ],
        Kind::Crash => vec![
            ("template", "crash.yml"),
            ("kind", "The IDE closed (crash)"),
            ("doing", what),
            ("report", details),
        ],
    };
    fields.extend([
        ("title", dialog.title.as_str()),
        ("version", facts.version.as_str()),
        ("install", facts.install.as_str()),
        ("system", facts.system.as_str()),
    ]);
    let query: Vec<String> = fields
        .iter()
        .filter(|(_, value)| !value.is_empty())
        .map(|(key, value)| format!("{key}={}", encode(value)))
        .collect();
    format!("{REPOSITORY}/issues/new?{}", query.join("&"))
}

/// Percent-encodes `text` for a query value: every byte but the unreserved
/// characters of RFC 3986.
pub(crate) fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}
