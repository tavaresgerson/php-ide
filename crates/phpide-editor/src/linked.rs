//! Linked editing: ranges edited together, as a language server reports
//! them (`textDocument/linkedEditingRange`): the name of an HTML or JSX tag
//! and the name of its closing tag, or the empty names of a fragment
//! (`<>` and `</>`).
//!
//! The view keeps the ranges in step with the text. When every change of
//! an edit falls inside the ranges (typing, deleting, pasting, several
//! carets at once), the range the caret is in becomes the reference and
//! its text is copied to the others, in the same undo step as the edit
//! ([`phpide_core::Buffer::amend`]). The copied text must match the
//! server's word pattern (`wordPattern`; a tag-name pattern when it sends
//! none). VS Code's linked editing stops without copying anything when the
//! reference stops matching; here the part that still matches (the name up
//! to the first space, `>` or other char that ends it) is copied first, and
//! then linked editing stops — pasting `span class="x"` over `div` renames
//! the closing tag to `span`.

use phpide_core::{Assoc, Change, ChangeSet};
use regex::Regex;
use ropey::Rope;

/// What TypeScript answers for JSX tag names, used when a server sends no
/// word pattern for a JSX file.
pub const JSX_TAG_PATTERN: &str = r"[a-zA-Z0-9:\-\._$]*";

/// VS Code's word pattern for HTML (its language configuration), used when
/// the HTML server sends none.
pub const HTML_WORD_PATTERN: &str =
    r#"(-?\d*\.\d\w*)|([^\`\~\!\@\$\^\&\*\(\)\=\+\[\{\]\}\\\|\;\:\'\"\,\.\<\>\/\s]+)"#;

/// Ranges edited together, in char offsets of the current text.
#[derive(Debug, Clone)]
pub struct LinkedEditing {
    ranges: Vec<(usize, usize)>,
    pattern: Regex,
}

/// What an edit inside the ranges does to the others.
#[derive(Debug, Clone, PartialEq)]
pub struct Mirror {
    /// Changes that copy the reference range to the others, in offsets of
    /// the text after the edit (empty when they already match).
    pub changes: ChangeSet,
    /// Linked editing goes on (false: the reference stopped matching the
    /// word pattern; what matched was copied).
    pub keep: bool,
}

impl LinkedEditing {
    /// Ranges as the server sent them (two or more, not overlapping) and
    /// its word pattern, a JavaScript regular expression (`fallback` when
    /// it sends none or one that cannot be read).
    pub fn new(
        mut ranges: Vec<(usize, usize)>,
        word_pattern: Option<&str>,
        fallback: &str,
    ) -> Option<Self> {
        ranges.sort_unstable();
        ranges.dedup();
        if ranges.len() < 2
            || ranges.iter().any(|(a, b)| a > b)
            || ranges.windows(2).any(|w| w[1].0 < w[0].1)
        {
            return None;
        }
        let pattern = word_pattern
            .and_then(js_regex)
            .or_else(|| js_regex(fallback))
            .or_else(|| js_regex(JSX_TAG_PATTERN))?;
        Some(LinkedEditing { ranges, pattern })
    }

    pub fn ranges(&self) -> &[(usize, usize)] {
        &self.ranges
    }

    /// The offset is in a range (its ends included).
    pub fn contains(&self, pos: usize) -> bool {
        self.ranges.iter().any(|(a, b)| *a <= pos && pos <= *b)
    }

    /// Follows changes made elsewhere (another view, undo, a server edit).
    /// False when one touches a range: the ranges are then unknown.
    pub fn follow(&mut self, changes: &ChangeSet) -> bool {
        let touches = changes.changes().iter().any(|c| {
            self.ranges
                .iter()
                .any(|(a, b)| c.start <= *b && *a <= c.end)
        });
        if touches {
            return false;
        }
        for (a, b) in &mut self.ranges {
            *a = changes.map_pos(*a, Assoc::Before);
            *b = changes.map_pos(*b, Assoc::After);
        }
        true
    }

    /// The view applied `changes`; `after` is the text now and `caret` the
    /// primary caret now. `None` when a change falls outside the ranges
    /// (linked editing ends, nothing is copied).
    pub fn mirror(&mut self, changes: &ChangeSet, after: &Rope, caret: usize) -> Option<Mirror> {
        let mut touched = vec![false; self.ranges.len()];
        for change in changes.changes() {
            let k = self
                .ranges
                .iter()
                .position(|(a, b)| *a <= change.start && change.end <= *b)?;
            touched[k] = true;
        }
        // A range grows with what is typed at its ends.
        let now: Vec<(usize, usize)> = self
            .ranges
            .iter()
            .map(|(a, b)| {
                (
                    changes.map_pos(*a, Assoc::Before),
                    changes.map_pos(*b, Assoc::After),
                )
            })
            .collect();
        if now.iter().any(|(a, b)| a > b || *b > after.len_chars()) {
            return None;
        }
        // The reference: the edited range the caret is in, else the first
        // edited one.
        let reference = (0..now.len())
            .filter(|i| touched[*i])
            .find(|i| now[*i].0 <= caret && caret <= now[*i].1)
            .or_else(|| touched.iter().position(|t| *t))?;
        let (start, end) = now[reference];
        let value = after.slice(start..end).to_string();
        let valid = self.valid_prefix(&value);
        let keep = valid.len() == value.len();
        let target = &value[..valid.len()];
        let target_chars: Vec<char> = target.chars().collect();
        let mut out = Vec::new();
        for (i, (s, e)) in now.iter().enumerate() {
            if i == reference {
                continue;
            }
            let old: Vec<char> = after.slice(*s..*e).chars().collect();
            let prefix = old
                .iter()
                .zip(&target_chars)
                .take_while(|(x, y)| x == y)
                .count();
            let suffix = old[prefix..]
                .iter()
                .rev()
                .zip(target_chars[prefix..].iter().rev())
                .take_while(|(x, y)| x == y)
                .count();
            let from = s + prefix;
            let to = e - suffix;
            let text: String = target_chars[prefix..target_chars.len() - suffix]
                .iter()
                .collect();
            if from != to || !text.is_empty() {
                out.push(Change::new(from, to, text));
            }
        }
        // Only the other ranges are rewritten: the reference keeps what was
        // typed (past the name, the space, `>` and what follows are the
        // tag's attributes or content now).
        let changes = ChangeSet::new(out);
        if keep {
            self.ranges = now
                .iter()
                .map(|(a, b)| {
                    (
                        changes.map_pos(*a, Assoc::Before),
                        changes.map_pos(*b, Assoc::After),
                    )
                })
                .collect();
        }
        Some(Mirror { changes, keep })
    }

    /// The longest start of `value` the word pattern matches (VS Code's
    /// test: the first match, from the start).
    fn valid_prefix<'a>(&self, value: &'a str) -> &'a str {
        match self.pattern.find(value) {
            Some(m) if m.start() == 0 => &value[..m.end()],
            _ => "",
        }
    }
}

/// A JavaScript regular expression as the `regex` crate reads it: escaped
/// punctuation becomes the char itself (escaped where `regex` needs it),
/// and inside a class the chars `regex` gives a meaning to (`[`, `&`, `~`)
/// are escaped.
fn js_regex(pattern: &str) -> Option<Regex> {
    let mut out = String::with_capacity(pattern.len() + 8);
    let mut chars = pattern.chars().peekable();
    let mut in_class = false;
    let mut class_start = false;
    while let Some(c) = chars.next() {
        let at_class_start = std::mem::take(&mut class_start);
        match c {
            '\\' => match chars.next() {
                Some(n) if n.is_ascii_punctuation() => {
                    if in_class && matches!(n, '&' | '~' | '-' | '[' | ']' | '^' | '\\') {
                        out.push('\\');
                        out.push(n);
                    } else {
                        out.push_str(&regex::escape(&n.to_string()));
                    }
                }
                Some(n) => {
                    out.push('\\');
                    out.push(n);
                }
                None => out.push_str(r"\\"),
            },
            '[' if in_class => out.push_str(r"\["),
            '[' => {
                in_class = true;
                class_start = true;
                out.push('[');
                if chars.peek() == Some(&'^') {
                    chars.next();
                    out.push('^');
                    class_start = true;
                }
            }
            ']' if in_class && !at_class_start => {
                in_class = false;
                out.push(']');
            }
            ']' if in_class => out.push_str(r"\]"),
            '&' | '~' if in_class => {
                out.push('\\');
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    Regex::new(&out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rope_after(text: &str, changes: &ChangeSet) -> Rope {
        let mut doc = phpide_core::Document::new(text);
        doc.apply(changes);
        doc.rope().clone()
    }

    #[test]
    fn javascript_patterns_are_read() {
        assert!(js_regex(JSX_TAG_PATTERN)
            .unwrap()
            .is_match("Foo.Bar-baz:x$"));
        let html = js_regex(HTML_WORD_PATTERN).unwrap();
        assert_eq!(html.find("my-el x").map(|m| m.as_str()), Some("my-el"));
        assert_eq!(html.find("a>b").map(|m| m.as_str()), Some("a"));
        assert_eq!(
            js_regex("[a-z]+]").unwrap().find("ab]").unwrap().as_str(),
            "ab]"
        );
        assert!(js_regex("[a&&b~~c]").unwrap().is_match("&"));
    }

    #[test]
    fn typing_in_one_name_renames_the_other() {
        // <div>hi</div>: names at 1..4 and 9..12.
        let text = "<div>hi</div>";
        let mut linked = LinkedEditing::new(vec![(1, 4), (9, 12)], None, JSX_TAG_PATTERN).unwrap();
        let typed = ChangeSet::single(2, 2, "x");
        let after = rope_after(text, &typed);
        let mirror = linked.mirror(&typed, &after, 3).unwrap();
        assert!(mirror.keep);
        let done = rope_after(&after.to_string(), &mirror.changes);
        assert_eq!(done.to_string(), "<dxiv>hi</dxiv>");
        assert_eq!(linked.ranges(), &[(1, 5), (10, 14)]);
    }

    #[test]
    fn the_closing_name_can_be_the_reference() {
        let text = "<div>hi</div>";
        let mut linked = LinkedEditing::new(vec![(9, 12), (1, 4)], None, JSX_TAG_PATTERN).unwrap();
        let typed = ChangeSet::single(9, 12, "span");
        let after = rope_after(text, &typed);
        let mirror = linked.mirror(&typed, &after, 13).unwrap();
        let done = rope_after(&after.to_string(), &mirror.changes);
        assert_eq!(done.to_string(), "<span>hi</span>");
    }

    #[test]
    fn fragments_get_a_name_from_empty_ranges() {
        let text = "<><a/></>";
        let mut linked = LinkedEditing::new(vec![(1, 1), (8, 8)], None, JSX_TAG_PATTERN).unwrap();
        let typed = ChangeSet::single(1, 1, "F");
        let after = rope_after(text, &typed);
        let mirror = linked.mirror(&typed, &after, 2).unwrap();
        let done = rope_after(&after.to_string(), &mirror.changes);
        assert_eq!(done.to_string(), "<F><a/></F>");
        assert_eq!(linked.ranges(), &[(1, 2), (9, 10)]);
    }

    #[test]
    fn several_changes_in_the_name_at_once() {
        // Two carets in "div": d|i|v, typing "x" at both.
        let text = "<div>hi</div>";
        let mut linked = LinkedEditing::new(vec![(1, 4), (9, 12)], None, JSX_TAG_PATTERN).unwrap();
        let typed = ChangeSet::new(vec![Change::insert(2, "x"), Change::insert(3, "x")]);
        let after = rope_after(text, &typed);
        assert_eq!(after.to_string(), "<dxixv>hi</div>");
        let mirror = linked.mirror(&typed, &after, 6).unwrap();
        let done = rope_after(&after.to_string(), &mirror.changes);
        assert_eq!(done.to_string(), "<dxixv>hi</dxixv>");
        // The same edit in both names: nothing more to copy.
        let both = ChangeSet::new(vec![Change::insert(2, "y"), Change::insert(12, "y")]);
        let after2 = rope_after(&done.to_string(), &both);
        let mirror = linked.mirror(&both, &after2, 3).unwrap();
        assert!(mirror.changes.is_empty());
        assert!(mirror.keep);
    }

    #[test]
    fn a_paste_that_ends_the_name_copies_the_name_and_stops() {
        let text = "<div>hi</div>";
        let mut linked = LinkedEditing::new(vec![(1, 4), (9, 12)], None, JSX_TAG_PATTERN).unwrap();
        let pasted = ChangeSet::single(1, 4, "span class=\"x\"");
        let after = rope_after(text, &pasted);
        let mirror = linked.mirror(&pasted, &after, 15).unwrap();
        assert!(!mirror.keep);
        let done = rope_after(&after.to_string(), &mirror.changes);
        assert_eq!(done.to_string(), "<span class=\"x\">hi</span>");
        // A space typed after the name: the closing tag already matches.
        let mut linked = LinkedEditing::new(vec![(1, 4), (9, 12)], None, JSX_TAG_PATTERN).unwrap();
        let space = ChangeSet::single(4, 4, " ");
        let after = rope_after(text, &space);
        let mirror = linked.mirror(&space, &after, 5).unwrap();
        assert!(!mirror.keep);
        assert!(mirror.changes.is_empty());
        // `>` pasted inside the name: what comes before it.
        let mut linked = LinkedEditing::new(vec![(1, 4), (9, 12)], None, JSX_TAG_PATTERN).unwrap();
        let gt = ChangeSet::single(2, 2, "ab>");
        let after = rope_after(text, &gt);
        let mirror = linked.mirror(&gt, &after, 5).unwrap();
        let done = rope_after(&after.to_string(), &mirror.changes);
        assert_eq!(done.to_string(), "<dab>iv>hi</dab>");
    }

    #[test]
    fn html_names_follow_the_html_word_pattern() {
        let text = "<my-el>x</my-el>";
        let mut linked =
            LinkedEditing::new(vec![(1, 6), (10, 15)], None, HTML_WORD_PATTERN).unwrap();
        let typed = ChangeSet::single(6, 6, "2");
        let after = rope_after(text, &typed);
        let mirror = linked.mirror(&typed, &after, 7).unwrap();
        let done = rope_after(&after.to_string(), &mirror.changes);
        assert_eq!(done.to_string(), "<my-el2>x</my-el2>");
    }

    #[test]
    fn edits_outside_end_linked_editing_and_others_are_followed() {
        let text = "<div>hi</div>";
        let mut linked = LinkedEditing::new(vec![(1, 4), (9, 12)], None, JSX_TAG_PATTERN).unwrap();
        let outside = ChangeSet::single(6, 6, "!");
        let after = rope_after(text, &outside);
        assert!(linked.mirror(&outside, &after, 7).is_none());
        assert!(linked.follow(&ChangeSet::single(0, 0, "  ")));
        assert_eq!(linked.ranges(), &[(3, 6), (11, 14)]);
        assert!(!linked.follow(&ChangeSet::single(3, 4, "")));
    }

    #[test]
    fn bad_ranges_are_refused() {
        assert!(LinkedEditing::new(vec![(1, 4)], None, JSX_TAG_PATTERN).is_none());
        assert!(LinkedEditing::new(vec![(1, 4), (3, 6)], None, JSX_TAG_PATTERN).is_none());
        // An unreadable pattern falls back.
        assert!(LinkedEditing::new(vec![(1, 4), (6, 9)], Some("(("), JSX_TAG_PATTERN).is_some());
    }
}
