//! Property tests of the text model (step 31.1 of the stabilization plan):
//! random edits over text with multi-byte characters, combining accents,
//! emoji and CRLF line breaks, checked against a plain `String` model.
//!
//! - a change set applied to the rope gives the same text as applied to a
//!   `String`, and its inverse brings the original back;
//! - positions mapped through a change stay inside the new text;
//! - any sequence of edits, undos and redos leaves the buffer with the text
//!   the history says it should have.

use phpide_core::text::{Assoc, Change, ChangeSet};
use phpide_core::{Buffer, Document, EditKind};
use proptest::prelude::*;

/// Pieces of text that are hard on offsets: multi-byte, combining, wide,
/// astral and CRLF.
fn piece() -> impl Strategy<Value = &'static str> {
    prop_oneof![
        Just("a"),
        Just("Z"),
        Just(" "),
        Just("\t"),
        Just("\n"),
        Just("\r\n"),
        Just("é"),
        Just("e\u{301}"),
        Just("中"),
        Just("😀"),
        Just("<?php"),
    ]
}

fn text(max: usize) -> impl Strategy<Value = String> {
    prop::collection::vec(piece(), 0..max).prop_map(|pieces| pieces.concat())
}

/// A replacement given as fractions of the text, so it fits any length.
#[derive(Debug, Clone)]
struct Edit {
    at: f64,
    length: f64,
    insert: String,
}

fn edit() -> impl Strategy<Value = Edit> {
    (0.0..=1.0f64, 0.0..=0.3f64, text(4)).prop_map(|(at, length, insert)| Edit {
        at,
        length,
        insert,
    })
}

/// The edit as a change on a text of `chars` characters.
fn change(edit: &Edit, chars: usize) -> Change {
    let start = ((chars as f64) * edit.at).floor() as usize;
    let start = start.min(chars);
    let end = (start + ((chars as f64) * edit.length).floor() as usize).min(chars);
    Change::new(start, end, edit.insert.clone())
}

/// The reference: the change set applied to a `String`, last change first.
fn apply_to_string(text: &str, changes: &ChangeSet) -> String {
    let mut chars: Vec<char> = text.chars().collect();
    for change in changes.changes().iter().rev() {
        chars.splice(change.start..change.end, change.text.chars());
    }
    chars.into_iter().collect()
}

proptest! {
    #[test]
    fn a_change_set_matches_the_string_model_and_its_inverse_undoes_it(
        original in text(60),
        edits in prop::collection::vec(edit(), 1..6),
    ) {
        let chars = original.chars().count();
        let changes = ChangeSet::new(edits.iter().map(|e| change(e, chars)).collect());
        let mut document = Document::new(&original);
        let inverse = changes.invert(document.rope());
        document.apply(&changes);
        let changed = document.text();
        prop_assert_eq!(&changed, &apply_to_string(&original, &changes));
        prop_assert_eq!(
            changes.new_len(chars),
            changed.chars().count(),
            "new_len agrees with the text"
        );
        document.apply(&inverse);
        prop_assert_eq!(document.text(), original);
    }

    #[test]
    fn mapped_positions_stay_inside_the_new_text(
        original in text(60),
        edits in prop::collection::vec(edit(), 1..6),
        at in 0.0..=1.0f64,
    ) {
        let chars = original.chars().count();
        let changes = ChangeSet::new(edits.iter().map(|e| change(e, chars)).collect());
        let new_len = changes.new_len(chars);
        let pos = ((chars as f64) * at).floor() as usize;
        for assoc in [Assoc::Before, Assoc::After] {
            let mapped = changes.map_pos(pos.min(chars), assoc);
            prop_assert!(mapped <= new_len, "{} > {}", mapped, new_len);
        }
        // Before the first change, nothing moves.
        if let Some(first) = changes.changes().first() {
            if pos < first.start {
                prop_assert_eq!(changes.map_pos(pos, Assoc::After), pos);
            }
        }
    }
}

/// One step of an editing session.
#[derive(Debug, Clone)]
enum Step {
    Edit(Edit),
    Undo,
    Redo,
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        4 => edit().prop_map(Step::Edit),
        1 => Just(Step::Undo),
        1 => Just(Step::Redo),
    ]
}

proptest! {
    #[test]
    fn edits_undos_and_redos_follow_the_history(
        original in text(40),
        steps in prop::collection::vec(step(), 1..40),
    ) {
        // The model: every text the history went through, and where it is.
        // An untitled buffer starts with a PHP opening tag; the original
        // text goes in as the first undo step.
        let mut buffer = Buffer::untitled();
        let mut states = vec![buffer.document.text()];
        buffer.insert(0, &original);
        buffer.break_undo_group();
        if !original.is_empty() {
            states.push(buffer.document.text());
        }
        let mut at = states.len() - 1;
        for step in &steps {
            match step {
                Step::Edit(edit) => {
                    let current = buffer.document.text();
                    let c = change(edit, current.chars().count());
                    let changes = ChangeSet::single(c.start, c.end, c.text);
                    let expected = apply_to_string(&current, &changes);
                    // Every non-empty replacement is one undo step, even
                    // one that puts back the same text.
                    let recorded = !changes.is_empty();
                    buffer.edit(changes, EditKind::Other, Vec::new(), Vec::new());
                    buffer.break_undo_group();
                    if recorded {
                        states.truncate(at + 1);
                        states.push(expected);
                        at += 1;
                    }
                }
                Step::Undo => {
                    if buffer.undo().is_some() {
                        at = at.saturating_sub(1);
                    }
                }
                Step::Redo => {
                    if buffer.redo().is_some() {
                        at = (at + 1).min(states.len() - 1);
                    }
                }
            }
            prop_assert_eq!(&buffer.document.text(), &states[at], "after {:?}", step);
        }
    }
}
