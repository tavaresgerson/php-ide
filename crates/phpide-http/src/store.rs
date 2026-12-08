//! What a collection's session keeps between runs of the IDE (L-27): its
//! cookie jar (expired cookies dropped; session cookies kept, as Bruno
//! keeps them), its runtime variables, the environment values scripts
//! set, "Verify TLS" and the scripts' limits — in the IDE's state folder,
//! a file per collection (0600), never in the collection — and its OAuth 2
//! tokens with the project's secrets (D18: `.phpide/http.local.json`,
//! 0600, out of Git).

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Map, Value};

use crate::cookies::{Cookie, CookieJar};
use crate::oauth2::Token;
use crate::script::Limits;

/// Where sessions are kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Store {
    /// The IDE's state folder for the HTTP Client.
    dir: PathBuf,
    /// The project (its local secrets file holds the tokens).
    project: PathBuf,
    /// The global environments' file, in the IDE's data folder.
    globals: PathBuf,
}

/// A collection's saved session.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Saved {
    pub cookies: CookieJar,
    pub runtime: Map<String, Value>,
    /// Environment name → variable → value set (`Some`) or deleted.
    pub env: BTreeMap<String, BTreeMap<String, Option<Value>>>,
    pub verify_tls: Option<bool>,
    pub limits: Option<Limits>,
}

impl Store {
    pub fn new(dir: &Path, project: &Path, globals: &Path) -> Store {
        Store {
            dir: dir.to_path_buf(),
            project: project.to_path_buf(),
            globals: globals.to_path_buf(),
        }
    }

    pub fn globals_file(&self) -> &Path {
        &self.globals
    }

    pub fn project(&self) -> &Path {
        &self.project
    }

    /// `<folder name>-<hash of its path>.json`.
    pub fn file(&self, root: &Path) -> PathBuf {
        // FNV-1a: stable across runs and builds.
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for b in root.to_string_lossy().as_bytes() {
            hash ^= u64::from(*b);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        let name: String = root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .take(40)
            .collect();
        self.dir.join(format!("{name}-{hash:016x}.json"))
    }

    pub fn load(&self, root: &Path) -> Saved {
        let Some(v) = std::fs::read_to_string(self.file(root))
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        else {
            return Saved::default();
        };
        let mut cookies = CookieJar::default();
        for c in v["cookies"].as_array().into_iter().flatten() {
            if let Some(cookie) = Cookie::from_saved(c) {
                // Expired ones are not kept.
                cookies.insert(cookie);
            }
        }
        let env = v["env"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(name, vars)| {
                let vars = vars
                    .as_object()
                    .into_iter()
                    .flatten()
                    .map(|(k, v)| {
                        let value = match v.get("deleted") {
                            Some(Value::Bool(true)) => None,
                            _ => Some(v.get("value").cloned().unwrap_or(Value::Null)),
                        };
                        (k.clone(), value)
                    })
                    .collect();
                (name.clone(), vars)
            })
            .collect();
        let limits = v["limits"].as_object().map(|l| {
            let defaults = Limits::default();
            Limits {
                timeout: l
                    .get("timeoutMs")
                    .and_then(Value::as_u64)
                    .map(Duration::from_millis)
                    .unwrap_or(defaults.timeout),
                memory: l
                    .get("memoryBytes")
                    .and_then(Value::as_u64)
                    .map(|b| b as usize)
                    .unwrap_or(defaults.memory),
            }
        });
        Saved {
            cookies,
            runtime: v["runtime"].as_object().cloned().unwrap_or_default(),
            env,
            verify_tls: v["verifyTls"].as_bool(),
            limits,
        }
    }

    pub fn save(&self, root: &Path, saved: &Saved) -> io::Result<()> {
        let env: Map<String, Value> = saved
            .env
            .iter()
            .filter(|(_, vars)| !vars.is_empty())
            .map(|(name, vars)| {
                let vars: Map<String, Value> = vars
                    .iter()
                    .map(|(k, v)| {
                        (
                            k.clone(),
                            match v {
                                Some(v) => json!({ "value": v }),
                                None => json!({ "deleted": true }),
                            },
                        )
                    })
                    .collect();
                (name.clone(), Value::Object(vars))
            })
            .collect();
        let doc = json!({
            "version": 1,
            "collection": root.to_string_lossy(),
            "verifyTls": saved.verify_tls,
            "limits": saved.limits.map(|l| json!({
                "timeoutMs": l.timeout.as_millis() as u64,
                "memoryBytes": l.memory as u64,
            })),
            "runtime": saved.runtime,
            "env": env,
            "cookies": saved.cookies.cookies().iter().map(|c| c.to_saved()).collect::<Vec<_>>(),
        });
        let path = self.file(root);
        std::fs::create_dir_all(&self.dir)?;
        let text = serde_json::to_string_pretty(&doc).unwrap_or_default();
        phpide_core::fsutil::write_atomic(&path, format!("{text}\n").as_bytes())?;
        crate::secrets::owner_only(&path)
    }

    /// The key of a collection in the local secrets file (as the secrets').
    fn collection_key(&self, root: &Path) -> String {
        root.strip_prefix(&self.project)
            .unwrap_or(root)
            .to_string_lossy()
            .replace('\\', "/")
    }

    /// The collection's OAuth 2 tokens (expired ones too: their refresh
    /// token may still work), by [`crate::oauth2::cache_key`].
    pub fn load_tokens(&self, root: &Path) -> HashMap<String, Token> {
        let doc = crate::secrets::read_local(&self.project);
        doc.get("tokens")
            .and_then(|t| t.get(self.collection_key(root)))
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter_map(|(key, t)| Some((key.clone(), token_from(t)?)))
            .collect()
    }

    /// Replaces the collection's tokens in the local secrets file.
    pub fn save_tokens(&self, root: &Path, tokens: &HashMap<String, Token>) -> io::Result<()> {
        let key = self.collection_key(root);
        let doc = crate::secrets::read_local(&self.project);
        let current = doc.get("tokens").and_then(|t| t.get(&key));
        let mut sorted: Vec<(&String, &Token)> = tokens.iter().collect();
        sorted.sort_by(|a, b| a.0.cmp(b.0));
        let next: Map<String, Value> = sorted
            .into_iter()
            .map(|(k, t)| (k.clone(), token_to(t)))
            .collect();
        let unchanged = match current {
            Some(Value::Object(old)) => *old == next,
            None => next.is_empty(),
            _ => false,
        };
        if unchanged {
            return Ok(());
        }
        crate::secrets::update_local(&self.project, |doc| {
            let all = doc
                .entry("tokens")
                .or_insert_with(|| Value::Object(Map::new()));
            if !all.is_object() {
                *all = Value::Object(Map::new());
            }
            let all = all.as_object_mut().expect("an object");
            if next.is_empty() {
                all.remove(&key);
            } else {
                all.insert(key.clone(), Value::Object(next));
            }
            if all.is_empty() {
                doc.remove("tokens");
            }
        })
    }
}

fn secs(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn token_to(t: &Token) -> Value {
    json!({
        "accessToken": t.access_token,
        "tokenType": t.token_type,
        "refreshToken": t.refresh_token,
        "expiresAt": t.expires_at.map(secs),
        "scope": t.scope,
        "raw": t.raw,
    })
}

fn token_from(v: &Value) -> Option<Token> {
    let text = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
    Some(Token {
        access_token: text("accessToken")?,
        token_type: text("tokenType").unwrap_or_default(),
        refresh_token: text("refreshToken"),
        expires_at: v
            .get("expiresAt")
            .and_then(Value::as_u64)
            .map(|s| UNIX_EPOCH + Duration::from_secs(s)),
        scope: text("scope").unwrap_or_default(),
        raw: text("raw").unwrap_or_default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_round_trips_and_keeps_tokens_with_the_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        std::fs::create_dir_all(project.join(".git")).unwrap();
        let root = project.join("http/Shop API");
        let store = Store::new(
            &dir.path().join("state/http"),
            &project,
            &dir.path().join("config/http-global-environments.json"),
        );
        assert_eq!(store.load(&root), Saved::default());

        let url = url::Url::parse("https://api.example.com/v1").unwrap();
        let mut saved = Saved::default();
        saved.cookies.store(&url, "sid=abc; Path=/");
        saved.cookies.store(&url, "pref=dark; Max-Age=3600");
        saved
            .cookies
            .store(&url, "old=1; Expires=Thu, 01 Jan 2015 00:00:00 GMT");
        saved.runtime.insert("token".into(), json!("t-1"));
        saved.runtime.insert("n".into(), json!(2));
        saved
            .env
            .entry("Local".into())
            .or_default()
            .insert("seen".into(), Some(json!(200)));
        saved
            .env
            .entry("Local".into())
            .or_default()
            .insert("gone".into(), None);
        saved.verify_tls = Some(false);
        saved.limits = Some(Limits {
            timeout: Duration::from_secs(5),
            memory: 64 << 20,
        });
        store.save(&root, &saved).unwrap();
        let back = store.load(&root);
        assert_eq!(back.runtime, saved.runtime);
        assert_eq!(back.env, saved.env);
        assert_eq!(back.verify_tls, Some(false));
        assert_eq!(back.limits, saved.limits);
        let mut sent: Vec<String> = back
            .cookies
            .header_for(&url)
            .unwrap()
            .split("; ")
            .map(str::to_string)
            .collect();
        sent.sort();
        assert_eq!(sent, ["pref=dark", "sid=abc"], "the expired one is gone");
        let file = store.file(&root);
        assert!(file.starts_with(dir.path().join("state/http")));
        assert!(file
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("Shop_API-"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&file).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // Another collection has a file of its own.
        assert_ne!(store.file(&root), store.file(&project.join("http/Other")));

        // Tokens: in the project's local secrets file, next to the secrets,
        // never in the session file.
        let mut secrets = crate::secrets::Secrets::load(&project);
        secrets.set(&root, "Local", "apiKey", Some("k")).unwrap();
        let token = Token {
            access_token: "at-1".into(),
            token_type: "Bearer".into(),
            refresh_token: Some("rt-1".into()),
            expires_at: Some(UNIX_EPOCH + Duration::from_secs(4_000_000_000)),
            scope: "read".into(),
            raw: "{}".into(),
        };
        let mut tokens = HashMap::new();
        tokens.insert("k|client_credentials".to_string(), token.clone());
        store.save_tokens(&root, &tokens).unwrap();
        assert_eq!(store.load_tokens(&root), tokens);
        let local = std::fs::read_to_string(project.join(crate::secrets::LOCAL_FILE)).unwrap();
        assert!(
            local.contains("at-1") && local.contains("\"http/Shop API\""),
            "{local}"
        );
        assert!(!std::fs::read_to_string(&file).unwrap().contains("at-1"));
        assert_eq!(
            crate::secrets::Secrets::load(&project).get(&root, "Local", "apiKey"),
            Some("k"),
            "the secrets stay"
        );
        // A secret saved later keeps the tokens.
        secrets.set(&root, "Local", "other", Some("x")).unwrap();
        assert_eq!(store.load_tokens(&root), tokens);
        store.save_tokens(&root, &HashMap::new()).unwrap();
        assert!(store.load_tokens(&root).is_empty());
        assert!(
            !std::fs::read_to_string(project.join(crate::secrets::LOCAL_FILE))
                .unwrap()
                .contains("tokens")
        );
    }
}
