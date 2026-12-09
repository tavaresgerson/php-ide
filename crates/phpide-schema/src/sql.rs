//! Small SQL text helpers shared by the catalog reader, the diff and the
//! generators: literals, parentheses, and the comparison of types and
//! expressions that ignores differences of form only (case, spaces, quotes,
//! redundant parentheses, synonyms such as `int`/`integer`).

/// A string literal (`'it''s'`).
pub(crate) fn literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// `text` without one pair of parentheses that wraps all of it.
pub(crate) fn strip_outer_parens(text: &str) -> &str {
    let trimmed = text.trim();
    if trimmed.starts_with('(') && closing_of(trimmed, 0) == Some(trimmed.len() - 1) {
        trimmed[1..trimmed.len() - 1].trim()
    } else {
        trimmed
    }
}

/// `text` wrapped in parentheses unless one pair already wraps all of it.
pub(crate) fn parenthesized(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.starts_with('(') && closing_of(trimmed, 0) == Some(trimmed.len() - 1) {
        trimmed.to_string()
    } else {
        format!("({trimmed})")
    }
}

/// Byte offset of the `)` closing the `(` at `open`, skipping quoted text.
pub(crate) fn closing_of(text: &str, open: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut quote: Option<u8> = None;
    for (offset, &byte) in text.as_bytes()[open..].iter().enumerate() {
        match quote {
            Some(q) if byte == q => quote = None,
            Some(_) => {}
            None => match byte {
                b'\'' | b'"' | b'`' => quote = Some(byte),
                b'(' => depth += 1,
                b')' => {
                    depth = depth.checked_sub(1)?;
                    if depth == 0 {
                        return Some(open + offset);
                    }
                }
                _ => {}
            },
        }
    }
    None
}

/// Byte offset of `keyword` (upper case, a whole word) outside quotes and
/// parentheses.
pub(crate) fn find_top_level(text: &str, keyword: &str) -> Option<usize> {
    let upper = text.to_ascii_uppercase();
    let bytes = text.as_bytes();
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut depth = 0i32;
    let mut quote: Option<u8> = None;
    for at in 0..bytes.len() {
        let byte = bytes[at];
        match quote {
            Some(q) if byte == q => quote = None,
            Some(_) => {}
            None => match byte {
                b'\'' | b'"' | b'`' => quote = Some(byte),
                b'(' => depth += 1,
                b')' => depth -= 1,
                _ if depth == 0
                    && upper.as_bytes()[at..].starts_with(keyword.as_bytes())
                    && (at == 0 || !word(bytes[at - 1]))
                    && !bytes.get(at + keyword.len()).is_some_and(|b| word(*b)) =>
                {
                    return Some(at);
                }
                _ => {}
            },
        }
    }
    None
}

/// The canonical text of an expression: lower case outside string
/// literals, no spaces, no identifier quotes, no casts (`::text`), no
/// charset introducers (`_utf8mb4'…'`), no parentheses around a single
/// value and none wrapping the whole.
pub(crate) fn canonical_expression(text: &str) -> String {
    let compact = compact(text);
    let without_casts = drop_casts(&drop_introducers(&compact));
    let mut current = drop_atom_parens(&without_casts);
    loop {
        let stripped = strip_outer_parens(&current).to_string();
        if stripped == current {
            return current;
        }
        current = stripped;
    }
}

/// Lower case and no spaces or identifier quotes outside string literals.
fn compact(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_string = false;
    for ch in text.trim().chars() {
        match ch {
            '\'' => {
                in_string = !in_string;
                out.push(ch);
            }
            _ if in_string => out.push(ch),
            '"' | '`' => {}
            c if c.is_whitespace() => {}
            c => out.extend(c.to_lowercase()),
        }
    }
    out
}

fn is_word(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

/// Copies `text`, letting `skip_at(text, position)` drop bytes outside
/// string literals (it returns how many; 0 keeps the character).
fn rewrite(text: &str, mut skip_at: impl FnMut(&str, usize) -> usize) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_string = false;
    let mut at = 0;
    while let Some(ch) = text[at..].chars().next() {
        if ch == '\'' {
            in_string = !in_string;
        } else if !in_string {
            let skip = skip_at(text, at);
            if skip > 0 {
                at += skip;
                continue;
            }
        }
        out.push(ch);
        at += ch.len_utf8();
    }
    out
}

/// `_utf8mb4'x'` → `'x'` (MySQL writes them into checks and defaults).
fn drop_introducers(text: &str) -> String {
    rewrite(text, |text, at| {
        let rest = &text[at..];
        let starts_word = at == 0 || !text[..at].chars().next_back().is_some_and(is_word);
        if !starts_word || !rest.starts_with('_') {
            return 0;
        }
        let length = rest[1..]
            .find(|c: char| !c.is_ascii_alphanumeric())
            .map(|n| n + 1);
        match length {
            Some(n) if n > 1 && rest[n..].starts_with('\'') => n,
            _ => 0,
        }
    })
}

/// `x::character varying(10)[]` → `x` (spaces are already gone).
fn drop_casts(text: &str) -> String {
    rewrite(text, |text, at| {
        let rest = &text[at..];
        if !rest.starts_with("::") {
            return 0;
        }
        // Schema-qualified types too (`::app.status`).
        let mut length = 2 + rest[2..]
            .find(|c: char| !is_word(c) && c != '.')
            .unwrap_or(rest.len() - 2);
        if rest[length..].starts_with('(') {
            if let Some(close) = closing_of(rest, length) {
                length = close + 1;
            }
        }
        while rest[length..].starts_with("[]") {
            length += 2;
        }
        length
    })
}

/// `(0)` → `0` and `('x')` → `'x'`, but not `f(0)`.
fn drop_atom_parens(text: &str) -> String {
    let mut current = text.to_string();
    loop {
        let Some((open, close)) = atom_parens(&current) else {
            return current;
        };
        current = format!(
            "{}{}{}",
            &current[..open],
            &current[open + 1..close],
            &current[close + 1..]
        );
    }
}

fn atom_parens(text: &str) -> Option<(usize, usize)> {
    let mut in_string = false;
    for (at, ch) in text.char_indices() {
        match ch {
            '\'' => in_string = !in_string,
            '(' if !in_string => {
                let call = text[..at].chars().next_back().is_some_and(is_word);
                let close = closing_of(text, at)?;
                let inner = &text[at + 1..close];
                let quoted = inner.len() >= 2
                    && inner.starts_with('\'')
                    && inner.ends_with('\'')
                    && !inner[1..inner.len() - 1].contains('\'');
                let atom = !inner.is_empty() && inner.chars().all(|c| is_word(c) || c == '.');
                if !call && (atom || quoted) {
                    return Some((at, close));
                }
            }
            _ => {}
        }
    }
    None
}

/// Whether two expressions differ only in form.
pub(crate) fn same_expression(a: &str, b: &str) -> bool {
    let (a, b) = (canonical_expression(a), canonical_expression(b));
    a == b || same_number(&a, &b)
}

/// `0` and `0.00` (a decimal default as MySQL reports it), possibly quoted.
fn same_number(a: &str, b: &str) -> bool {
    let number = |text: &str| -> Option<f64> {
        let text = text.trim_matches('\'');
        let plain = !text.is_empty()
            && text
                .chars()
                .all(|c| c.is_ascii_digit() || c == '.' || c == '-');
        plain.then(|| text.parse().ok()).flatten()
    };
    matches!((number(a), number(b)), (Some(x), Some(y)) if x == y)
}

/// Integer types whose display width (`int(11)`) means nothing.
const INTEGER_TYPES: [&str; 6] = [
    "tinyint",
    "smallint",
    "mediumint",
    "int",
    "integer",
    "bigint",
];

/// `int(11)` → `int`, keeping `tinyint(1)` (MySQL's boolean) and any
/// `unsigned`/`zerofill` after it.
pub(crate) fn drop_display_width(data_type: &str) -> String {
    let lower = data_type.trim().to_ascii_lowercase();
    let Some(open) = lower.find('(') else {
        return data_type.trim().to_string();
    };
    let base = lower[..open].trim();
    let Some(close) = closing_of(&lower, open) else {
        return data_type.trim().to_string();
    };
    if !INTEGER_TYPES.contains(&base) || lower == "tinyint(1)" || lower.starts_with("tinyint(1) ") {
        return data_type.trim().to_string();
    }
    let rest = data_type.trim()[close + 1..].trim();
    let head = &data_type.trim()[..open];
    if rest.is_empty() {
        head.trim().to_string()
    } else {
        format!("{} {rest}", head.trim())
    }
}

/// The canonical text of a type, with synonyms folded.
pub(crate) fn canonical_type(data_type: &str) -> String {
    let lower = drop_display_width(data_type).to_ascii_lowercase();
    let collapsed = lower.split_whitespace().collect::<Vec<_>>().join(" ");
    let (base, rest) = match collapsed.find('(') {
        Some(open) => (
            collapsed[..open].trim().to_string(),
            collapsed[open..].replace(' ', ""),
        ),
        None => (collapsed.clone(), String::new()),
    };
    let base = match base.as_str() {
        "integer" | "int4" => "int",
        "int8" => "bigint",
        "int2" => "smallint",
        "bool" => "boolean",
        "character varying" => "varchar",
        "character" => "char",
        "decimal" => "numeric",
        "float8" | "double" => "double precision",
        "float4" => "real",
        "timestamp without time zone" => "timestamp",
        "timestamp with time zone" => "timestamptz",
        "time without time zone" => "time",
        other => other,
    };
    format!("{base}{rest}")
}

/// Whether two types differ only in form.
pub(crate) fn same_type(a: &str, b: &str) -> bool {
    canonical_type(a) == canonical_type(b)
}

#[cfg(test)]
#[path = "sql_tests.rs"]
mod tests;
