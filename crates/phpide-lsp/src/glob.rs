//! Glob patterns of the LSP (`GlobPattern`), for the file watchers a server
//! registers with `workspace/didChangeWatchedFiles`.
//!
//! Supported syntax, as the specification lists it: `*` (any run of
//! characters inside one path segment), `?` (one character), `**` (any
//! number of segments, none included), `{a,b}` (alternatives, nestable) and
//! `[abc]` / `[a-z]` / `[!a]` (one character of a class).

/// Whether `path` (with `/` separators) matches `pattern`.
pub fn glob_match(pattern: &str, path: &str) -> bool {
    expand_braces(pattern)
        .iter()
        .any(|alternative| match_segments(&split(alternative), &split(path)))
}

fn split(text: &str) -> Vec<&str> {
    text.split('/').collect()
}

/// `a/{b,c}/*.{ts,js}` → every pattern without braces.
fn expand_braces(pattern: &str) -> Vec<String> {
    let chars: Vec<char> = pattern.chars().collect();
    let Some(open) = chars.iter().position(|c| *c == '{') else {
        return vec![pattern.to_string()];
    };
    // The matching `}`, and the commas at the first nesting level.
    let mut depth = 0;
    let mut commas = Vec::new();
    let mut close = None;
    for (i, c) in chars.iter().enumerate().skip(open) {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    close = Some(i);
                    break;
                }
            }
            ',' if depth == 1 => commas.push(i),
            _ => {}
        }
    }
    let Some(close) = close else {
        // An unclosed brace is a literal character.
        return vec![pattern.to_string()];
    };
    let prefix: String = chars[..open].iter().collect();
    let suffix: String = chars[close + 1..].iter().collect();
    let mut bounds = vec![open];
    bounds.extend(&commas);
    bounds.push(close);
    let mut out = Vec::new();
    for pair in bounds.windows(2) {
        let option: String = chars[pair[0] + 1..pair[1]].iter().collect();
        for expanded in expand_braces(&format!("{prefix}{option}{suffix}")) {
            out.push(expanded);
        }
    }
    out
}

fn match_segments(pattern: &[&str], path: &[&str]) -> bool {
    match pattern.split_first() {
        None => path.is_empty(),
        Some((&"**", rest)) => (0..=path.len()).any(|skip| match_segments(rest, &path[skip..])),
        Some((segment, rest)) => match path.split_first() {
            Some((name, path_rest)) => {
                match_segment(
                    &segment.chars().collect::<Vec<_>>(),
                    &name.chars().collect::<Vec<_>>(),
                ) && match_segments(rest, path_rest)
            }
            None => false,
        },
    }
}

fn match_segment(pattern: &[char], name: &[char]) -> bool {
    match pattern.split_first() {
        None => name.is_empty(),
        Some(('*', rest)) => (0..=name.len()).any(|skip| match_segment(rest, &name[skip..])),
        Some(('?', rest)) => !name.is_empty() && match_segment(rest, &name[1..]),
        Some(('[', rest)) => match (class_end(rest), name.split_first()) {
            (Some(end), Some((c, name_rest))) => {
                class_contains(&rest[..end], *c) && match_segment(&rest[end + 1..], name_rest)
            }
            // No closing bracket: a literal `[`.
            (None, Some(('[', name_rest))) => match_segment(rest, name_rest),
            _ => false,
        },
        Some((c, rest)) => name.first() == Some(c) && match_segment(rest, &name[1..]),
    }
}

/// Index of the `]` that ends a class (a `]` right after `[` or `[!` is part
/// of the class).
fn class_end(class: &[char]) -> Option<usize> {
    let start = usize::from(class.first() == Some(&'!')) + 1;
    class
        .iter()
        .enumerate()
        .skip(start)
        .find(|(_, c)| **c == ']')
        .map(|(i, _)| i)
}

fn class_contains(class: &[char], c: char) -> bool {
    let (negated, class) = match class.split_first() {
        Some(('!', rest)) => (true, rest),
        _ => (false, class),
    };
    let mut found = false;
    let mut i = 0;
    while i < class.len() {
        if i + 2 < class.len() && class[i + 1] == '-' {
            if class[i] <= c && c <= class[i + 2] {
                found = true;
            }
            i += 3;
        } else {
            if class[i] == c {
                found = true;
            }
            i += 1;
        }
    }
    found != negated
}

#[cfg(test)]
mod tests {
    use super::glob_match;

    #[test]
    fn stars_question_marks_and_double_stars() {
        assert!(glob_match("/p/**/*", "/p/a.ts"));
        assert!(glob_match("/p/**/*", "/p/src/deep/a.ts"));
        assert!(!glob_match("/p/**/*", "/q/a.ts"));
        assert!(glob_match("**/*.ts", "/p/src/a.ts"));
        assert!(!glob_match("**/*.ts", "/p/src/a.tsx"));
        assert!(glob_match("/p/src/?.js", "/p/src/a.js"));
        assert!(!glob_match("/p/src/?.js", "/p/src/ab.js"));
        assert!(glob_match("/p/*", "/p/a"));
        assert!(!glob_match("/p/*", "/p/a/b"));
    }

    #[test]
    fn braces_and_classes() {
        let biome = "/p/**/biome.{json,jsonc}";
        assert!(glob_match(biome, "/p/biome.json"));
        assert!(glob_match(biome, "/p/sub/biome.jsonc"));
        assert!(!glob_match(biome, "/p/biome.yaml"));
        let nested = "**/*.{ts,{c,m}js}";
        assert!(glob_match(nested, "/x/a.cjs"));
        assert!(glob_match(nested, "/x/a.mjs"));
        assert!(!glob_match(nested, "/x/a.js"));
        assert!(glob_match("/p/[ab].ts", "/p/b.ts"));
        assert!(!glob_match("/p/[!ab].ts", "/p/b.ts"));
        assert!(glob_match("/p/file[0-9].ts", "/p/file7.ts"));
    }
}
