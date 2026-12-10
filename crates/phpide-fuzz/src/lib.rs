//! Fuzz targets (step 31.2 of the stabilization plan): what comes from
//! outside the IDE — files on disk, the messages of the language servers
//! and of Xdebug, SQL scripts — must never make it panic, and must keep the
//! invariants the rest of the IDE relies on.
//!
//! Each target takes raw bytes. `fuzz/` runs them under libFuzzer every
//! night (cargo-fuzz, nightly toolchain); `tests/smoke.rs` runs them on a
//! few thousand generated inputs with the stable toolchain, so a target
//! that breaks shows up in the normal test run too.

use std::io::Cursor;
use std::path::PathBuf;

/// How many messages of one stream a target reads at most.
const MESSAGES: usize = 64;

/// A file read from disk: it opens in some encoding or is refused, and
/// what opens saves back to the very bytes it was read from.
pub fn file_bytes(data: &[u8]) {
    use phpide_core::encoding::{detect, Encoding};
    if let Ok((text, found)) = detect(data) {
        let saved = found.encode(&text).expect("what opens saves");
        assert_eq!(saved, data, "{} changes the bytes it read", found.label());
        let document = phpide_core::Document::new(&text);
        assert_eq!(document.text(), text);
        let _ = phpide_core::LineEnding::detect(&text);
    }
    // Reopening in any encoding: refused, or read so it saves back.
    for encoding in Encoding::choices() {
        if let Ok((text, found)) = encoding.decode(data) {
            let saved = found.encode(&text).expect("what was read saves");
            assert_eq!(saved, data, "{} changes the bytes it read", found.label());
        }
    }
}

/// Pieces of text that are hard on offsets.
const PIECES: [&str; 8] = ["", "a", "\n", "\r\n", "é", "e\u{301}", "中", "😀"];

/// Edits applied to a document match the same edits on a plain list of
/// chars, and the inverse of each edit brings the text back.
pub fn change_sets(data: &[u8]) {
    use phpide_core::text::ChangeSet;
    let Some((&size, rest)) = data.split_first() else {
        return;
    };
    let size = usize::from(size % 64).min(rest.len());
    let (start, ops) = rest.split_at(size);
    let text = String::from_utf8_lossy(start).into_owned();
    let mut document = phpide_core::Document::new(&text);
    let mut model: Vec<char> = text.chars().collect();
    let (ops, _) = ops.as_chunks::<3>();
    for op in ops {
        let from = usize::from(op[0]) % (model.len() + 1);
        let to = from + usize::from(op[1]) % (model.len() - from + 1);
        let piece = PIECES[usize::from(op[2]) % PIECES.len()];
        let changes = ChangeSet::single(from, to, piece);
        let before = document.text();
        let inverse = changes.invert(document.rope());
        document.apply(&changes);
        model.splice(from..to, piece.chars());
        assert_eq!(document.text(), model.iter().collect::<String>());
        assert_eq!(document.len_chars(), model.len());
        // Undo and redo.
        document.apply(&inverse);
        assert_eq!(document.text(), before);
        document.apply(&changes);
    }
}

/// What a language server writes: frames, their JSON, and the results the
/// IDE reads out of it.
pub fn lsp_stream(data: &[u8]) {
    let mut reader = Cursor::new(data);
    let document = phpide_core::Document::new("<?php\necho 'é😀';\n\n");
    for _ in 0..MESSAGES {
        let Ok(Some(body)) = phpide_lsp::read_frame(&mut reader) else {
            return;
        };
        let Ok(message) = serde_json::from_str::<serde_json::Value>(&body) else {
            continue;
        };
        for value in [&message, &message["result"], &message["params"]] {
            let _ = phpide_lsp::parse_locations(value);
            let _ = phpide_lsp::parse_completions(value);
            let _ = phpide_lsp::documentation_text(value);
            let _ = phpide_lsp::parse_diagnostics(&value["diagnostics"]);
            let _ = phpide_lsp::edits::parse_workspace_edit(value);
            let at = phpide_lsp::sync::char_at(&document, &value["position"]);
            assert!(at <= document.len_chars(), "a position past the end: {at}");
        }
    }
}

/// What Xdebug sends: packets, and the responses, stacks and variables the
/// IDE reads out of them.
pub fn dbgp_stream(data: &[u8]) {
    use phpide_dbgp::{listener, proto, session};
    let mut reader = Cursor::new(data);
    for _ in 0..MESSAGES {
        let Ok(Some(xml)) = proto::read_message(&mut reader) else {
            return;
        };
        let _ = listener::parse_init(&xml);
        let _ = proto::parse_response(&xml);
        let _ = proto::error_message(&xml);
        let _ = proto::property_names(&xml);
        let _ = session::parse_stack(&xml, &|uri: &str| Some(PathBuf::from(uri)));
        let _ = session::parse_context(&xml);
        if let Some(bytes) = session::base64_decode(&xml) {
            assert_eq!(
                session::base64_decode(&session::base64_encode(&bytes)),
                Some(bytes)
            );
        }
    }
}

/// An SQL script split into statements, in every dialect: whole statements
/// in order, on char boundaries.
pub fn sql_script(data: &[u8]) {
    use phpide_sql::Dialect;
    let Ok(sql) = std::str::from_utf8(data) else {
        return;
    };
    let carets = [0, sql.len() / 3, sql.len() / 2, sql.len()];
    for dialect in [
        Dialect::Standard,
        Dialect::PostgreSql,
        Dialect::MySql,
        Dialect::SqlServer,
        Dialect::Oracle,
        Dialect::ClickHouse,
    ] {
        let ranges = phpide_sql::statement_ranges(sql, dialect);
        let mut last = 0;
        for range in &ranges {
            assert!(
                last <= range.start && range.start < range.end && range.end <= sql.len(),
                "{dialect:?}: {range:?} after {last} in {} bytes",
                sql.len()
            );
            assert!(sql.is_char_boundary(range.start) && sql.is_char_boundary(range.end));
            last = range.end;
        }
        for caret in carets.into_iter().filter(|c| sql.is_char_boundary(*c)) {
            if let Some(range) = phpide_sql::statement_at(sql, dialect, caret) {
                assert!(ranges.contains(&range));
            }
            let _ = phpide_sql::caret_target(sql, dialect, caret);
        }
    }
}
