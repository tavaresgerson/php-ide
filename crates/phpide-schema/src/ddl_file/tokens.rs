//! A small tokenizer for DDL files: words, quoted names, string literals
//! (dollar quotes included), parenthesized groups kept as raw text, and
//! symbols. Comments and spaces are dropped; a `;` outside groups and
//! strings ends a statement.

/// One token of a statement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Tok {
    /// A bare word: keyword or name (`CREATE`, `orders`, `10`).
    Word(String),
    /// A quoted name, unquoted (`"Order"`, `` `order` ``, `[order]`).
    Quoted(String),
    /// A string literal as written, quotes included.
    Str(String),
    /// The text inside a pair of parentheses.
    Group(String),
    Sym(char),
}

impl Tok {
    /// Whether this is the keyword `word` (any case).
    pub(crate) fn is(&self, word: &str) -> bool {
        matches!(self, Tok::Word(text) if text.eq_ignore_ascii_case(word))
    }

    /// The name this token stands for, if it is one.
    pub(crate) fn name(&self) -> Option<&str> {
        match self {
            Tok::Word(text) | Tok::Quoted(text) => Some(text),
            _ => None,
        }
    }

    /// The token as SQL text again.
    pub(crate) fn raw(&self) -> String {
        match self {
            Tok::Word(text) | Tok::Str(text) => text.clone(),
            Tok::Quoted(text) => format!("\"{}\"", text.replace('"', "\"\"")),
            Tok::Group(text) => format!("({text})"),
            Tok::Sym(c) => c.to_string(),
        }
    }
}

/// The statements of a DDL file, each as its tokens.
pub(crate) fn statements(text: &str) -> Vec<Vec<Tok>> {
    let mut all = Vec::new();
    let mut current = Vec::new();
    for token in tokenize(text) {
        if token == Tok::Sym(';') {
            if !current.is_empty() {
                all.push(std::mem::take(&mut current));
            }
        } else {
            current.push(token);
        }
    }
    if !current.is_empty() {
        all.push(current);
    }
    all
}

pub(crate) fn tokenize(text: &str) -> Vec<Tok> {
    let chars: Vec<char> = text.chars().collect();
    let mut tokens = Vec::new();
    let mut at = 0;
    while at < chars.len() {
        let c = chars[at];
        let next = chars.get(at + 1).copied();
        at = match c {
            _ if c.is_whitespace() => at + 1,
            '-' if next == Some('-') => skip_until(&chars, at, "\n"),
            '#' => skip_until(&chars, at, "\n"),
            '/' if next == Some('*') => skip_until(&chars, at + 2, "*/"),
            '\'' => push(&mut tokens, &chars, at, quoted_end(&chars, at, '\''), |s| {
                Tok::Str(s.to_string())
            }),
            '"' | '`' => {
                let end = quoted_end(&chars, at, c);
                let inner: String = chars[at + 1..end.saturating_sub(1).max(at + 1)]
                    .iter()
                    .collect();
                let doubled = format!("{c}{c}");
                tokens.push(Tok::Quoted(inner.replace(&doubled, &c.to_string())));
                end
            }
            '[' => {
                let end = chars[at..]
                    .iter()
                    .position(|ch| *ch == ']')
                    .map_or(chars.len(), |n| at + n + 1);
                tokens.push(Tok::Quoted(chars[at + 1..end - 1].iter().collect()));
                end
            }
            '$' if dollar_tag(&chars, at).is_some() => {
                let tag = dollar_tag(&chars, at).unwrap_or_default();
                let end = skip_until(&chars, at + tag.len(), &tag);
                push(&mut tokens, &chars, at, end, |s| Tok::Str(s.to_string()))
            }
            '(' => {
                let end = group_end(&chars, at);
                tokens.push(Tok::Group(
                    chars[at + 1..end.saturating_sub(1)].iter().collect(),
                ));
                end
            }
            _ if c.is_alphanumeric() || c == '_' || c == '$' => {
                let end = chars[at..]
                    .iter()
                    .position(|ch| {
                        !(ch.is_alphanumeric()
                            || *ch == '_'
                            || *ch == '$'
                            || (*ch == '.' && c.is_ascii_digit()))
                    })
                    .map_or(chars.len(), |n| at + n);
                push(&mut tokens, &chars, at, end, |s| Tok::Word(s.to_string()))
            }
            _ => {
                tokens.push(Tok::Sym(c));
                at + 1
            }
        };
    }
    tokens
}

fn push(
    tokens: &mut Vec<Tok>,
    chars: &[char],
    start: usize,
    end: usize,
    make: impl Fn(&str) -> Tok,
) -> usize {
    let text: String = chars[start..end.min(chars.len())].iter().collect();
    tokens.push(make(&text));
    end
}

/// Index just past `end` (or the text's end), searching from `from`.
fn skip_until(chars: &[char], from: usize, end: &str) -> usize {
    let pattern: Vec<char> = end.chars().collect();
    (from..chars.len())
        .find(|&i| chars[i..].starts_with(&pattern))
        .map_or(chars.len(), |i| i + pattern.len())
}

/// Index just past the closing quote; a doubled quote is part of the text.
fn quoted_end(chars: &[char], start: usize, quote: char) -> usize {
    let mut at = start + 1;
    while at < chars.len() {
        if chars[at] == '\\' && quote == '\'' {
            at += 2;
            continue;
        }
        if chars[at] == quote {
            if chars.get(at + 1) == Some(&quote) {
                at += 2;
                continue;
            }
            return at + 1;
        }
        at += 1;
    }
    chars.len()
}

/// `$tag$` opening a dollar-quoted string (PostgreSQL), if one starts here.
fn dollar_tag(chars: &[char], start: usize) -> Option<String> {
    let close = chars[start + 1..]
        .iter()
        .position(|c| !(c.is_alphanumeric() || *c == '_'))?
        + start
        + 1;
    (chars.get(close) == Some(&'$')).then(|| chars[start..=close].iter().collect())
}

/// Index just past the `)` that closes the `(` at `start`.
fn group_end(chars: &[char], start: usize) -> usize {
    let mut depth = 0;
    let mut at = start;
    while at < chars.len() {
        match chars[at] {
            '\'' | '"' | '`' => {
                at = quoted_end(chars, at, chars[at]);
                continue;
            }
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return at + 1;
                }
            }
            _ => {}
        }
        at += 1;
    }
    chars.len()
}

/// The parts of a comma-separated list, commas inside groups and strings
/// kept.
pub(crate) fn split_list(text: &str) -> Vec<Vec<Tok>> {
    let mut parts = vec![Vec::new()];
    for token in tokenize(text) {
        if token == Tok::Sym(',') {
            parts.push(Vec::new());
        } else if let Some(last) = parts.last_mut() {
            last.push(token);
        }
    }
    parts.retain(|part| !part.is_empty());
    parts
}

/// Tokens back to SQL text, spaced as a person would write them.
pub(crate) fn join(tokens: &[Tok]) -> String {
    let mut out = String::new();
    for (i, token) in tokens.iter().enumerate() {
        let glued = match (i.checked_sub(1).map(|p| &tokens[p]), token) {
            (None, _) => true,
            (Some(Tok::Sym('.' | ':')), _) | (_, Tok::Sym('.' | ':' | ',')) => true,
            (Some(Tok::Word(_) | Tok::Quoted(_)), Tok::Group(_)) => true,
            // Two-character operators: `>=`, `<>`, `!=`, `||`.
            (Some(Tok::Sym(a)), Tok::Sym(b)) => "<>=!|".contains(*a) && "<>=|".contains(*b),
            _ => false,
        };
        if !glued {
            out.push(' ');
        }
        out.push_str(&token.raw());
    }
    out
}
