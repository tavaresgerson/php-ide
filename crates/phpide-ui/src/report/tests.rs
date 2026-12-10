//! Tests of the Report a Problem update, without egui (D33).

use super::state::{crash_title, details_text, Facts, Kind, ReportDialog, REPOSITORY};
use super::update::{encode, Action, Effect, MAX_URL, PASTE_HERE};
use crate::modeler::mvu::{Component, Msg};

fn facts() -> Facts {
    Facts {
        version: "1.0.0".into(),
        install: "AppImage".into(),
        system: "Ubuntu 26.04 LTS, GNOME on wayland".into(),
        php_server: "PHPantom".into(),
        log: vec!["started".into(), "opened /home/ana/shop".into()],
        crash: None,
    }
}

fn act(dialog: &mut ReportDialog, action: Action) -> Vec<Effect> {
    dialog.update(Msg::Action(action))
}

fn opened(effects: &[Effect]) -> &str {
    effects
        .iter()
        .find_map(|effect| match effect {
            Effect::OpenUrl(url) => Some(url.as_str()),
            _ => None,
        })
        .expect("a URL to open")
}

#[test]
fn the_details_hold_the_facts_and_the_last_log_lines() {
    let text = details_text(&facts());
    for part in [
        "PHP IDE 1.0.0",
        "Installed as: AppImage",
        "System: Ubuntu 26.04 LTS, GNOME on wayland",
        "PHP language server: PHPantom",
        "Last log lines:\nstarted\nopened /home/ana/shop",
    ] {
        assert!(text.contains(part), "{part:?} in {text}");
    }
    let mut many = facts();
    many.log = (0..100).map(|n| format!("line {n}")).collect();
    let text = details_text(&many);
    assert!(text.contains("line 99") && text.contains("line 60"));
    assert!(!text.contains("line 59\n"), "only the last 40 lines");
}

#[test]
fn a_bug_report_opens_the_bug_form_filled_in_and_closes() {
    let mut dialog = ReportDialog::new(Kind::Bug, facts());
    act(
        &mut dialog,
        Action::SetTitle("Save drops the exec bit".into()),
    );
    act(
        &mut dialog,
        Action::SetWhat("I saved artisan & it lost +x".into()),
    );
    let effects = act(&mut dialog, Action::OpenIssue);
    assert_eq!(effects.last(), Some(&Effect::Close));
    let url = opened(&effects);
    assert!(url.starts_with(&format!("{REPOSITORY}/issues/new?template=bug_report.yml&")));
    for field in [
        "title=Save%20drops%20the%20exec%20bit",
        "what=I%20saved%20artisan%20%26%20it%20lost%20%2Bx",
        "version=1.0.0",
        "install=AppImage",
        &format!("log={}", encode(&dialog.details)),
    ] {
        assert!(url.contains(field), "{field} in {url}");
    }
}

#[test]
fn what_goes_out_is_what_the_user_left_in_the_details() {
    let mut dialog = ReportDialog::new(Kind::Bug, facts());
    act(&mut dialog, Action::SetDetails("PHP IDE 1.0.0".into()));
    let effects = act(&mut dialog, Action::OpenIssue);
    let url = opened(&effects);
    assert!(url.contains("log=PHP%20IDE%201.0.0"));
    assert!(!url.contains("ana"), "the path the user took out stays out");
}

#[test]
fn a_crash_report_opens_the_crash_form_with_its_title() {
    let mut with_crash = facts();
    with_crash.crash = Some("PHP IDE 1.0.0 crashed\n\nPanic: index out of bounds\n".into());
    let mut dialog = ReportDialog::new(Kind::Crash, with_crash);
    assert_eq!(dialog.title, "Crash: index out of bounds");
    assert!(dialog
        .details
        .contains("Crash report:\nPHP IDE 1.0.0 crashed"));
    act(&mut dialog, Action::SetWhat("Renaming a class".into()));
    let url = opened(&act(&mut dialog, Action::OpenIssue)).to_string();
    for field in [
        "template=crash.yml",
        "kind=The%20IDE%20closed%20%28crash%29",
        "doing=Renaming%20a%20class",
        "report=",
        "title=Crash%3A%20index%20out%20of%20bounds",
    ] {
        assert!(url.contains(field), "{field} in {url}");
    }
}

#[test]
fn long_details_go_to_the_clipboard_and_the_form_says_to_paste() {
    let mut big = facts();
    big.log = (0..40)
        .map(|n| format!("{n}: {}", "x".repeat(300)))
        .collect();
    let mut dialog = ReportDialog::new(Kind::Bug, big);
    act(&mut dialog, Action::SetWhat("Slow".into()));
    let effects = act(&mut dialog, Action::OpenIssue);
    assert_eq!(effects[0], Effect::Copy(dialog.details.clone()));
    let url = opened(&effects);
    assert!(url.len() <= MAX_URL, "{}", url.len());
    assert!(url.contains(&format!("log={}", encode(PASTE_HERE))));
    assert!(url.contains("what=Slow"));

    // A long description too: both go to the clipboard.
    act(&mut dialog, Action::SetWhat("y".repeat(MAX_URL)));
    let effects = act(&mut dialog, Action::OpenIssue);
    let Effect::Copy(text) = &effects[0] else {
        panic!("copied first: {effects:?}");
    };
    assert!(text.starts_with("yyy") && text.ends_with(dialog.details.as_str()));
    assert!(opened(&effects).len() <= MAX_URL);
}

#[test]
fn copy_text_copies_everything_and_keeps_the_dialog_open() {
    let mut dialog = ReportDialog::new(Kind::Bug, facts());
    act(&mut dialog, Action::SetTitle("Title".into()));
    let effects = act(&mut dialog, Action::CopyText);
    assert_eq!(effects, vec![Effect::Copy(dialog.full_text())]);
    assert!(dialog.note.as_deref().unwrap().starts_with("Copied."));
    act(&mut dialog, Action::SetWhat("more".into()));
    assert_eq!(dialog.note, None, "an edit clears the note");
    assert_eq!(act(&mut dialog, Action::Cancel), vec![Effect::Close]);
}

#[test]
fn query_values_are_percent_encoded() {
    assert_eq!(encode("a b&c=d/é#"), "a%20b%26c%3Dd%2F%C3%A9%23");
    assert_eq!(encode("A-z_0.9~"), "A-z_0.9~");
    assert_eq!(encode("line\nnext"), "line%0Anext");
}

#[test]
fn crash_titles_are_short() {
    assert_eq!(
        crash_title("no panic line"),
        "Crash: the IDE closed unexpectedly"
    );
    let long = format!("Panic: {}", "z".repeat(200));
    let title = crash_title(&long);
    assert_eq!(title.chars().count(), 81, "80 characters and the ellipsis");
    assert!(title.ends_with('…'));
}
