//! Formatting of frontend files, whoever formats: the edits a formatter's
//! output makes (Prettier answers with the whole text), the caret carried
//! through them, and the range a typed character formats (format on type).

use serde_json::{json, Value};
use similar::{ChangeTag, TextDiff};

/// Hunks larger than this are replaced whole, not diffed by character.
const CHAR_DIFF_LIMIT: usize = 4000;

/// Start of each line (char offsets), and the line of each.
fn line_starts(chars: &[char]) -> Vec<usize> {
    let mut starts = vec![0];
    for (i, c) in chars.iter().enumerate() {
        if *c == '\n' {
            starts.push(i + 1);
        }
    }
    starts
}

/// LSP position (UTF-16 column) of a char offset.
fn position(chars: &[char], starts: &[usize], offset: usize) -> Value {
    let line = match starts.binary_search(&offset) {
        Ok(line) => line,
        Err(next) => next - 1,
    };
    let col: usize = chars[starts[line]..offset]
        .iter()
        .map(|c| c.len_utf16())
        .sum();
    json!({ "line": line, "character": col })
}

/// Char offset of an LSP position in `chars`.
fn offset_of(chars: &[char], starts: &[usize], pos: &Value) -> Option<usize> {
    let line = pos["line"].as_u64()? as usize;
    let col = pos["character"].as_u64()? as usize;
    let Some(start) = starts.get(line).copied() else {
        return Some(chars.len());
    };
    let mut units = 0;
    let mut offset = start;
    while offset < chars.len() && chars[offset] != '\n' && units < col {
        units += chars[offset].len_utf16();
        offset += 1;
    }
    Some(offset)
}

/// The changes that turn `old` into `new`, as (start, end, text) on the
/// chars of `old`: lines first, then the characters of small hunks.
pub fn char_changes(old: &str, new: &str) -> Vec<(usize, usize, String)> {
    let mut out = Vec::new();
    if old == new {
        return out;
    }
    let lines = TextDiff::from_lines(old, new);
    let (mut at, mut pending): (usize, Option<(usize, usize, String)>) = (0, None);
    let flush = |pending: &mut Option<(usize, usize, String)>, out: &mut Vec<_>| {
        if let Some((start, end, text)) = pending.take() {
            let removed: String = old.chars().skip(start).take(end - start).collect();
            if removed.len() + text.len() <= CHAR_DIFF_LIMIT {
                let chars = TextDiff::from_chars(removed.as_str(), text.as_str());
                let mut local = 0;
                let mut run: Option<(usize, usize, String)> = None;
                for change in chars.iter_all_changes() {
                    let value = change.value();
                    let len = value.chars().count();
                    match change.tag() {
                        ChangeTag::Equal => {
                            if let Some(edit) = run.take() {
                                out.push(edit);
                            }
                            local += len;
                        }
                        ChangeTag::Delete => {
                            let edit =
                                run.get_or_insert((start + local, start + local, String::new()));
                            edit.1 += len;
                            local += len;
                        }
                        ChangeTag::Insert => {
                            run.get_or_insert((start + local, start + local, String::new()))
                                .2
                                .push_str(value);
                        }
                    }
                }
                if let Some(edit) = run.take() {
                    out.push(edit);
                }
            } else {
                out.push((start, end, text));
            }
        }
    };
    for change in lines.iter_all_changes() {
        let value = change.value();
        let len = value.chars().count();
        match change.tag() {
            ChangeTag::Equal => {
                flush(&mut pending, &mut out);
                at += len;
            }
            ChangeTag::Delete => {
                pending.get_or_insert((at, at, String::new())).1 += len;
                at += len;
            }
            ChangeTag::Insert => {
                pending
                    .get_or_insert((at, at, String::new()))
                    .2
                    .push_str(value);
            }
        }
    }
    flush(&mut pending, &mut out);
    out
}

/// The LSP text edits that turn `old` into `new`.
pub fn text_edits(old: &str, new: &str) -> Vec<Value> {
    let chars: Vec<char> = old.chars().collect();
    let starts = line_starts(&chars);
    char_changes(old, new)
        .into_iter()
        .map(|(start, end, text)| {
            json!({
                "range": {
                    "start": position(&chars, &starts, start),
                    "end": position(&chars, &starts, end),
                },
                "newText": text,
            })
        })
        .collect()
}

/// LSP text edits as (start, end, text) on the chars of `text`, in order.
pub fn edits_to_chars(text: &str, edits: &[Value]) -> Option<Vec<(usize, usize, String)>> {
    let chars: Vec<char> = text.chars().collect();
    let starts = line_starts(&chars);
    let mut out: Vec<(usize, usize, String)> = edits
        .iter()
        .map(|edit| {
            let start = offset_of(&chars, &starts, &edit["range"]["start"])?;
            let end = offset_of(&chars, &starts, &edit["range"]["end"])?;
            Some((
                start.min(end),
                start.max(end),
                edit["newText"].as_str()?.to_string(),
            ))
        })
        .collect::<Option<_>>()?;
    out.sort_by_key(|(start, end, _)| (*start, *end));
    out.windows(2)
        .all(|pair| pair[0].1 <= pair[1].0)
        .then_some(out)
}

/// `text` with the LSP edits applied (tests, and checks).
pub fn apply_text_edits(text: &str, edits: &[Value]) -> Option<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut at = 0;
    for (start, end, new) in edits_to_chars(text, edits)? {
        out.extend(&chars[at..start]);
        out.push_str(&new);
        at = end;
    }
    out.extend(&chars[at..]);
    Some(out)
}

/// Where a caret at `caret` goes when the changes are made: moved by the
/// changes before it; inside a change, kept as far from the change's end
/// as it was (the caret after a typed `;` stays after it); text inserted
/// right at the caret goes after it.
pub fn map_caret(caret: usize, changes: &[(usize, usize, String)]) -> usize {
    let mut shift: isize = 0;
    for (start, end, text) in changes {
        let new_len = text.chars().count() as isize;
        let delta = new_len - (*end - *start) as isize;
        if *start == caret && *end == caret {
            break;
        }
        if *end <= caret {
            // Before the caret (or ending at it): the caret moves with it.
            shift += delta;
        } else if *start < caret {
            // Around the caret: as far from its end as it was.
            let from_end = (*end - caret) as isize;
            let new_end = *start as isize + shift + new_len;
            return (new_end - from_end.min(new_len)).max(*start as isize + shift) as usize;
        } else {
            break;
        }
    }
    (caret as isize + shift).max(0) as usize
}

/// The range (chars) that typing `typed` at `caret` asks to format:
/// `;` its line, `}` the block it closes, Enter the line it ended. `None`
/// when there is nothing to format.
pub fn on_type_range(text: &str, caret: usize, typed: char) -> Option<(usize, usize)> {
    let chars: Vec<char> = text.chars().collect();
    let caret = caret.min(chars.len());
    let line_start = |at: usize| {
        chars[..at]
            .iter()
            .rposition(|c| *c == '\n')
            .map(|p| p + 1)
            .unwrap_or(0)
    };
    match typed {
        ';' => {
            let start = line_start(caret);
            (start < caret).then_some((start, caret))
        }
        '}' => {
            // The `{` this `}` closes (strings and comments are not told
            // apart: a wrong match only formats more lines).
            let close = chars[..caret].iter().rposition(|c| *c == '}')?;
            let mut depth = 0usize;
            let open = (0..close).rev().find(|&i| match chars[i] {
                '}' => {
                    depth += 1;
                    false
                }
                '{' if depth == 0 => true,
                '{' => {
                    depth -= 1;
                    false
                }
                _ => false,
            })?;
            Some((line_start(open), caret))
        }
        '\n' => {
            let current = line_start(caret);
            if current == 0 {
                return None;
            }
            let end = current - 1;
            let start = line_start(end);
            (start < end).then_some((start, end))
        }
        _ => None,
    }
}

/// UTF-16 offset of a char offset (Prettier's ranges).
pub fn utf16_offset(text: &str, chars: usize) -> usize {
    text.chars().take(chars).map(char::len_utf16).sum()
}

/// The changes that touch a range of chars (on-type formatting with a
/// formatter that formats the whole file), without those on the caret's
/// line after Enter (its indentation is the user's).
pub fn changes_in(
    changes: Vec<(usize, usize, String)>,
    range: (usize, usize),
    keep_out: Option<(usize, usize)>,
) -> Vec<(usize, usize, String)> {
    changes
        .into_iter()
        .filter(|(start, end, _)| *end >= range.0 && *start <= range.1)
        .filter(|(start, end, _)| match keep_out {
            Some((from, to)) => *end < from || *start > to,
            None => true,
        })
        .collect()
}

/// (start, end) of the line of `at`, without its newline.
pub fn line_bounds(text: &str, at: usize) -> (usize, usize) {
    let chars: Vec<char> = text.chars().collect();
    let at = at.min(chars.len());
    let start = chars[..at]
        .iter()
        .rposition(|c| *c == '\n')
        .map(|p| p + 1)
        .unwrap_or(0);
    let end = chars[at..]
        .iter()
        .position(|c| *c == '\n')
        .map(|p| at + p)
        .unwrap_or(chars.len());
    (start, end)
}

/// The LSP range of chars `start..end` of `text`.
pub fn lsp_range_of(text: &str, start: usize, end: usize) -> Value {
    let chars: Vec<char> = text.chars().collect();
    let starts = line_starts(&chars);
    json!({
        "start": position(&chars, &starts, start.min(chars.len())),
        "end": position(&chars, &starts, end.min(chars.len())),
    })
}

/// Changes as LSP text edits on `text`.
pub fn chars_to_edits(text: &str, changes: &[(usize, usize, String)]) -> Vec<Value> {
    let chars: Vec<char> = text.chars().collect();
    let starts = line_starts(&chars);
    changes
        .iter()
        .map(|(start, end, new)| {
            json!({
                "range": {
                    "start": position(&chars, &starts, *start),
                    "end": position(&chars, &starts, *end),
                },
                "newText": new,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_turn_the_old_text_into_the_new() {
        for (old, new) in [
            (
                "const   a = 1;\nlet b  = 2;\n",
                "const a = 1;\nlet b = 2;\n",
            ),
            ("a\nb\nc\n", "a\nc\n"),
            ("", "x\n"),
            ("x", ""),
            ("é😀  x\n", "é😀 x;\n"),
            (
                "function f(){return 1}\n",
                "function f() {\n  return 1;\n}\n",
            ),
        ] {
            let edits = text_edits(old, new);
            assert_eq!(
                apply_text_edits(old, &edits).as_deref(),
                Some(new),
                "{old:?} → {new:?}: {edits:?}"
            );
        }
        // Small edits, not the whole text.
        let edits = text_edits("const   a = 1;\n", "const a = 1;\n");
        assert_eq!(edits.len(), 1);
        assert_eq!(edits[0]["newText"], "");
        assert_eq!(edits[0]["range"]["start"]["character"], 6);
        // UTF-16 columns.
        let edits = text_edits("😀  x", "😀 x");
        assert_eq!(edits[0]["range"]["start"]["character"], 3);
    }

    #[test]
    fn the_caret_follows_the_changes() {
        let old = "let   b  =  2;";
        let changes = char_changes(old, "let b = 2;");
        assert_eq!(map_caret(old.chars().count(), &changes), "let b = 2;".len());
        // A change after the caret does not move it.
        let changes = char_changes("ab  cd", "ab cd");
        assert_eq!(map_caret(1, &changes), 1);
        // Inside a change: as far from its end as it was.
        let changes = vec![(2, 6, "XY".to_string())];
        assert_eq!(map_caret(5, &changes), 3);
        // Inserted at the caret: after it.
        let changes = vec![(0, 1, String::new()), (4, 4, "\n".to_string())];
        assert_eq!(map_caret(4, &changes), 3);
    }

    #[test]
    fn what_a_typed_character_formats() {
        let text = "if (a) {\n  x  =  1;\n}";
        let semicolon = text.find(';').unwrap() + 1;
        assert_eq!(on_type_range(text, semicolon, ';'), Some((9, semicolon)));
        assert_eq!(on_type_range(text, text.len(), '}'), Some((0, text.len())));
        let text = "let   a=1\n  ";
        assert_eq!(on_type_range(text, text.len(), '\n'), Some((0, 9)));
        assert_eq!(on_type_range("x", 1, 'a'), None);
        assert_eq!(utf16_offset("😀ab", 2), 3);
        let kept = changes_in(
            vec![
                (0, 1, String::new()),
                (10, 12, String::new()),
                (20, 21, String::new()),
            ],
            (0, 12),
            Some((11, 15)),
        );
        assert_eq!(kept, vec![(0, 1, String::new())]);
        assert_eq!(line_bounds("ab\ncd\n", 4), (3, 5));
    }
}
