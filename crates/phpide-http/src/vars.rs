//! Variables (19.5): `{{name}}` in URLs, headers, bodies and auth, with
//! Bruno's precedence — runtime, then request, folder (innermost first),
//! environment and collection variables — plus `{{process.env.NAME}}`
//! (the collection's `.env`) and a few dynamic ones (`{{$guid}}`,
//! `{{$timestamp}}`…).

use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;

/// Where a variable's value came from (shown when hovering it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// A collection run's row of its data file (L-30).
    Iteration,
    Runtime,
    Request,
    Folder,
    Environment,
    Collection,
    /// The active global environment (L-29).
    Global,
    ProcessEnv,
    Dynamic,
}

impl Scope {
    pub fn label(self) -> &'static str {
        match self {
            Scope::Iteration => "iteration data",
            Scope::Runtime => "runtime",
            Scope::Request => "request",
            Scope::Folder => "folder",
            Scope::Environment => "environment",
            Scope::Collection => "collection",
            Scope::Global => "global",
            Scope::ProcessEnv => "process.env",
            Scope::Dynamic => "dynamic",
        }
    }
}

/// The variables in force for one request.
#[derive(Debug, Clone, Default)]
pub struct Vars {
    /// Highest precedence first.
    layers: Vec<(Scope, Vec<(String, String)>)>,
    process_env: HashMap<String, String>,
    /// Names whose value is a secret (masked in the UI and the timeline).
    pub secrets: Vec<String>,
}

impl Vars {
    pub fn new() -> Vars {
        Vars::default()
    }

    /// Adds a layer below the ones already there.
    pub fn push(&mut self, scope: Scope, vars: impl IntoIterator<Item = (String, String)>) {
        self.layers.push((scope, vars.into_iter().collect()));
    }

    /// Adds a layer above the ones already there.
    pub fn push_front(&mut self, scope: Scope, vars: impl IntoIterator<Item = (String, String)>) {
        self.layers.insert(0, (scope, vars.into_iter().collect()));
    }

    pub fn set_process_env(&mut self, env: HashMap<String, String>) {
        self.process_env = env;
    }

    /// The value of `name` (`process.env.X` included) and where it came from.
    pub fn lookup(&self, name: &str) -> Option<(String, Scope)> {
        if let Some(key) = name.strip_prefix("process.env.") {
            return self
                .process_env
                .get(key)
                .map(|v| (v.clone(), Scope::ProcessEnv));
        }
        if let Some(dynamic) = name.strip_prefix('$') {
            return dynamic_value(dynamic).map(|v| (v, Scope::Dynamic));
        }
        for (scope, vars) in &self.layers {
            // The last one wins inside a layer, as in a Bruno file.
            if let Some((_, value)) = vars.iter().rev().find(|(n, _)| n == name) {
                return Some((value.clone(), *scope));
            }
        }
        None
    }

    pub fn get(&self, name: &str) -> Option<String> {
        self.lookup(name).map(|(v, _)| v)
    }

    /// `text` with every known `{{name}}` replaced (values that name other
    /// variables are replaced too, a few levels deep); unknown names stay.
    pub fn interpolate(&self, text: &str) -> String {
        let mut current = text.to_string();
        for _ in 0..5 {
            if !current.contains("{{") {
                break;
            }
            let mut out = String::with_capacity(current.len());
            let mut last = 0;
            let mut changed = false;
            for (range, name) in references(&current) {
                out.push_str(&current[last..range.start]);
                match self.get(&name) {
                    Some(value) => {
                        out.push_str(&value);
                        changed = true;
                    }
                    None => out.push_str(&current[range.clone()]),
                }
                last = range.end;
            }
            out.push_str(&current[last..]);
            current = out;
            if !changed {
                break;
            }
        }
        current
    }

    /// The names in `text` with no value.
    pub fn unresolved(&self, text: &str) -> Vec<String> {
        let mut names: Vec<String> = references(text)
            .into_iter()
            .map(|(_, n)| n)
            .filter(|n| self.lookup(n).is_none())
            .collect();
        names.dedup();
        names
    }

    /// Every variable with its value, for the variables panel.
    pub fn all(&self) -> Vec<(String, String, Scope)> {
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for (scope, vars) in &self.layers {
            for (name, value) in vars.iter().rev() {
                if seen.insert(name.clone()) {
                    out.push((name.clone(), value.clone(), *scope));
                }
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    pub fn is_secret(&self, name: &str) -> bool {
        self.secrets.iter().any(|s| s == name)
    }
}

/// The `{{name}}` references in `text`: their byte ranges (braces
/// included) and names.
pub fn references(text: &str) -> Vec<(Range<usize>, String)> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(start) = text[from..].find("{{").map(|i| i + from) {
        let Some(end) = text[start + 2..].find("}}").map(|i| i + start + 2) else {
            break;
        };
        let name = text[start + 2..end].trim();
        let valid = !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '$'));
        if valid {
            out.push((start..end + 2, name.to_string()));
            from = end + 2;
        } else {
            from = start + 2;
        }
    }
    out
}

pub(crate) fn random_bytes<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    if getrandom::fill(&mut bytes).is_err() {
        // A clock-based fallback; good enough for test data.
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        for (i, b) in bytes.iter_mut().enumerate() {
            *b = (nanos >> ((i % 16) * 8)) as u8 ^ (i as u8).wrapping_mul(31);
        }
    }
    bytes
}

/// A random version 4 UUID.
pub fn uuid_v4() -> String {
    let mut b = random_bytes::<16>();
    b[6] = (b[6] & 0x0F) | 0x40;
    b[8] = (b[8] & 0x3F) | 0x80;
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// `len` random characters from `[A-Za-z0-9]` (and `-._~` when `url_safe`).
pub fn random_string(len: usize, url_safe: bool) -> String {
    const PLAIN: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    const SAFE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-._~";
    let alphabet = if url_safe { SAFE } else { PLAIN };
    let mut out = String::with_capacity(len);
    while out.len() < len {
        for b in random_bytes::<32>() {
            if out.len() == len {
                break;
            }
            out.push(alphabet[b as usize % alphabet.len()] as char);
        }
    }
    out
}

fn dynamic_value(name: &str) -> Option<String> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    Some(match name {
        "guid" | "randomUUID" | "uuid" => uuid_v4(),
        "timestamp" => now.as_secs().to_string(),
        "isoTimestamp" => iso_time(now.as_secs(), now.subsec_millis()),
        "randomInt" => (u32::from_le_bytes(random_bytes::<4>()) % 1001).to_string(),
        "randomAlphaNumeric" => random_string(1, false),
        "randomBoolean" => random_bytes::<1>()[0].is_multiple_of(2).to_string(),
        _ => return None,
    })
}

/// `2026-11-29T22:15:03.123Z`.
pub fn iso_time(seconds: u64, millis: u32) -> String {
    let days = (seconds / 86_400) as i64;
    let rem = seconds % 86_400;
    // Civil from days (Howard Hinnant).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// A `.env` file: `KEY=value`, quotes, `export`, comments.
pub fn parse_dotenv(text: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line);
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();
        let value = if let Some(inner) = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
            inner.replace("\\n", "\n").replace("\\\"", "\"")
        } else if let Some(inner) = value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')) {
            inner.to_string()
        } else {
            // An unquoted value ends at a comment.
            value.split(" #").next().unwrap_or(value).trim().to_string()
        };
        if !key.is_empty() {
            out.insert(key.to_string(), value);
        }
    }
    out
}

/// The collection's `.env` (empty when it has none).
pub fn collection_env(root: &Path) -> HashMap<String, String> {
    std::fs::read_to_string(root.join(".env"))
        .map(|t| parse_dotenv(&t))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(p: &[(&str, &str)]) -> Vec<(String, String)> {
        p.iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect()
    }

    #[test]
    fn precedence_and_nesting() {
        let mut vars = Vars::new();
        vars.push(Scope::Request, pairs(&[("id", "7")]));
        vars.push(
            Scope::Folder,
            pairs(&[("id", "folder"), ("path", "/users/{{id}}")]),
        );
        vars.push(
            Scope::Environment,
            pairs(&[("host", "api.test"), ("base", "https://{{host}}")]),
        );
        vars.push(
            Scope::Collection,
            pairs(&[("host", "collection.test"), ("v", "1")]),
        );
        vars.set_process_env(parse_dotenv("TOKEN=abc\n"));
        assert_eq!(
            vars.interpolate("{{base}}{{path}}?v={{ v }}&t={{process.env.TOKEN}}&x={{missing}}"),
            "https://api.test/users/7?v=1&t=abc&x={{missing}}"
        );
        assert_eq!(
            vars.lookup("host"),
            Some(("api.test".into(), Scope::Environment))
        );
        assert_eq!(vars.unresolved("{{a}} {{host}} {{a}}"), ["a"]);
        assert_eq!(vars.all().len(), 5);
        // A value that names itself stops.
        let mut looped = Vars::new();
        looped.push(Scope::Request, pairs(&[("a", "{{a}}")]));
        assert_eq!(looped.interpolate("{{a}}"), "{{a}}");
    }

    #[test]
    fn references_and_dynamic_values() {
        let refs = references("x {{a}} {{ b.c }} {{bad name}} {{$guid}} {{");
        let names: Vec<&str> = refs.iter().map(|(_, n)| n.as_str()).collect();
        assert_eq!(names, ["a", "b.c", "$guid"]);
        assert_eq!(&"x {{a}}"[refs[0].0.clone()], "{{a}}");
        let vars = Vars::new();
        let guid = vars.interpolate("{{$guid}}");
        assert_eq!(guid.len(), 36);
        assert_eq!(&guid[14..15], "4");
        assert_ne!(guid, vars.interpolate("{{$guid}}"));
        assert!(vars.interpolate("{{$timestamp}}").parse::<u64>().unwrap() > 1_700_000_000);
        assert_eq!(iso_time(1_445_412_480, 7), "2015-10-21T07:28:00.007Z");
        assert_eq!(random_string(43, true).len(), 43);
    }

    #[test]
    fn dotenv() {
        let env = parse_dotenv(
            "# comment\nexport A=1\nB=\"two words\\nline\"\nC='lit $x'\nD=plain # note\n\nbad line\n",
        );
        assert_eq!(env["A"], "1");
        assert_eq!(env["B"], "two words\nline");
        assert_eq!(env["C"], "lit $x");
        assert_eq!(env["D"], "plain");
        assert_eq!(env.len(), 4);
    }
}
