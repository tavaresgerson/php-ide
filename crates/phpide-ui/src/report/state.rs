//! Model of the Report a Problem dialog: which issue form, what the user
//! wrote and the details that go with it. No egui and no I/O here.

/// The repository whose issue forms the dialog fills in.
pub(crate) const REPOSITORY: &str = "https://github.com/tavaresgerson/php-ide";

/// How many of the last log lines go into a bug report.
pub(crate) const LOG_LINES: usize = 40;

/// Which issue form the report fills in (`.github/ISSUE_TEMPLATE/`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// `bug_report.yml`: something does not work as it should.
    Bug,
    /// `crash.yml`: the IDE closed with a crash report, or froze.
    Crash,
}

/// What the IDE knows about itself and the machine, gathered by the
/// service when the dialog opens.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Facts {
    pub version: String,
    /// One of the forms' options: `.deb`, `AppImage`, `Flatpak` or
    /// `Built from source`.
    pub install: String,
    /// Distribution and desktop, such as "Ubuntu 26.04 LTS, GNOME on wayland".
    pub system: String,
    pub php_server: String,
    /// The last lines of the log, oldest first.
    pub log: Vec<String>,
    /// The text of the crash report, when reporting a crash.
    pub crash: Option<String>,
}

/// The dialog's state.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ReportDialog {
    pub kind: Kind,
    pub title: String,
    /// What happened, in the user's words.
    pub what: String,
    /// The details that go with the report, editable: the user may take out
    /// what they prefer not to share.
    pub details: String,
    pub facts: Facts,
    /// A line under the text, after Copy Text.
    pub note: Option<String>,
}

impl ReportDialog {
    pub(crate) fn new(kind: Kind, facts: Facts) -> Self {
        let title = match (kind, &facts.crash) {
            (Kind::Crash, Some(report)) => crash_title(report),
            _ => String::new(),
        };
        ReportDialog {
            kind,
            title,
            what: String::new(),
            details: details_text(&facts),
            facts,
            note: None,
        }
    }

    /// Everything as one text, for Copy Text.
    pub(crate) fn full_text(&self) -> String {
        format!("{}\n\n{}\n\n{}", self.title, self.what, self.details)
    }
}

/// The details as text the user can read and edit: the facts, then the
/// crash report or the last log lines.
pub(crate) fn details_text(facts: &Facts) -> String {
    let mut text = format!(
        "PHP IDE {}\nInstalled as: {}\nSystem: {}\nPHP language server: {}\n",
        facts.version, facts.install, facts.system, facts.php_server
    );
    match &facts.crash {
        Some(report) => {
            text.push_str("\nCrash report:\n");
            text.push_str(report.trim_end());
        }
        None if facts.log.is_empty() => text.push_str("\nNo log lines in this session."),
        None => {
            text.push_str("\nLast log lines:\n");
            let skip = facts.log.len().saturating_sub(LOG_LINES);
            text.push_str(&facts.log[skip..].join("\n"));
        }
    }
    text
}

/// `"Crash: <panic message>"` from a crash report's `Panic:` line, at most
/// 80 characters.
pub(crate) fn crash_title(report: &str) -> String {
    let message = report
        .lines()
        .find_map(|line| line.strip_prefix("Panic: "))
        .unwrap_or("the IDE closed unexpectedly");
    let title = format!("Crash: {message}");
    match title.char_indices().nth(80) {
        Some((cut, _)) => format!("{}…", &title[..cut]),
        None => title,
    }
}
