//! Bruno's global environments (L-29): variables shared by every
//! collection, one environment of them active, below the collection's own
//! variables in precedence. The IDE keeps them in its own data folder
//! (`http-global-environments.json`, 0600: secret values included), not in
//! any project; scripts read and change them with `bru.getGlobalEnvVar` /
//! `bru.setGlobalEnvVar`, and the change is saved (as Bruno saves it).

use std::io;
use std::path::Path;

use serde_json::{json, Map, Value};

use crate::model::{EnvVar, Environment};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct GlobalEnvironments {
    /// The active one's name.
    pub active: Option<String>,
    pub environments: Vec<Environment>,
}

impl GlobalEnvironments {
    /// The file's environments (none when it is missing or unreadable).
    pub fn load(path: &Path) -> GlobalEnvironments {
        let Some(v) = std::fs::read_to_string(path)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        else {
            return GlobalEnvironments::default();
        };
        let environments = v
            .get("environments")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|e| Environment {
                name: e["name"].as_str().unwrap_or_default().to_string(),
                color: e["color"].as_str().unwrap_or_default().to_string(),
                vars: e
                    .get("variables")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .map(|var| EnvVar {
                        name: var["name"].as_str().unwrap_or_default().to_string(),
                        value: var["value"].as_str().unwrap_or_default().to_string(),
                        enabled: var["enabled"].as_bool().unwrap_or(true),
                        secret: var["secret"].as_bool().unwrap_or(false),
                        annotations: Vec::new(),
                    })
                    .collect(),
            })
            .filter(|e| !e.name.is_empty())
            .collect::<Vec<_>>();
        let active = v["active"]
            .as_str()
            .filter(|a| environments.iter().any(|e| e.name == *a))
            .map(str::to_string);
        GlobalEnvironments {
            active,
            environments,
        }
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        let environments: Vec<Value> = self
            .environments
            .iter()
            .map(|e| {
                json!({
                    "name": e.name,
                    "color": e.color,
                    "variables": e.vars.iter().map(|v| json!({
                        "name": v.name,
                        "value": v.value,
                        "enabled": v.enabled,
                        "secret": v.secret,
                    })).collect::<Vec<_>>(),
                })
            })
            .collect();
        let text = serde_json::to_string_pretty(&json!({
            "version": 1,
            "active": self.active,
            "environments": environments,
        }))
        .unwrap_or_default();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        phpide_core::fsutil::write_atomic(path, format!("{text}\n").as_bytes())?;
        crate::secrets::owner_only(path)
    }

    pub fn active_environment(&self) -> Option<&Environment> {
        let name = self.active.as_deref()?;
        self.environments.iter().find(|e| e.name == name)
    }

    /// The active environment's enabled variables, as scripts see them.
    pub fn vars(&self) -> Map<String, Value> {
        self.active_environment()
            .into_iter()
            .flat_map(|e| &e.vars)
            .filter(|v| v.enabled && !v.name.is_empty())
            .map(|v| (v.name.clone(), Value::String(v.value.clone())))
            .collect()
    }

    /// The active environment's secret values (`bru.getSecretVar`).
    pub fn secrets(&self) -> Map<String, Value> {
        self.active_environment()
            .into_iter()
            .flat_map(|e| &e.vars)
            .filter(|v| v.enabled && v.secret && !v.name.is_empty())
            .map(|v| (v.name.clone(), Value::String(v.value.clone())))
            .collect()
    }

    /// What scripts left in the active environment: changed and new
    /// variables set, missing ones removed. Whether anything changed.
    pub fn set_vars(&mut self, before: &Map<String, Value>, after: &Map<String, Value>) -> bool {
        let Some(name) = self.active.clone() else {
            return false;
        };
        let Some(env) = self.environments.iter_mut().find(|e| e.name == name) else {
            return false;
        };
        let mut changed = false;
        for (k, v) in after {
            if before.get(k) == Some(v) {
                continue;
            }
            let text = crate::exec::var_text(v);
            match env.vars.iter_mut().find(|x| x.enabled && &x.name == k) {
                Some(var) => var.value = text,
                None => env.vars.push(EnvVar::new(k.clone(), text)),
            }
            changed = true;
        }
        for k in before.keys().filter(|k| !after.contains_key(*k)) {
            let len = env.vars.len();
            env.vars.retain(|x| !(x.enabled && &x.name == k));
            changed |= env.vars.len() != len;
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn global_environments_round_trip_and_take_script_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cfg/http-global-environments.json");
        let mut g = GlobalEnvironments::default();
        g.environments.push(Environment {
            name: "Shared".into(),
            vars: vec![
                EnvVar::new("region", "eu"),
                EnvVar {
                    secret: true,
                    ..EnvVar::new("apiKey", "k-1")
                },
            ],
            ..Environment::default()
        });
        g.active = Some("Shared".into());
        g.save(&path).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let mut back = GlobalEnvironments::load(&path);
        assert_eq!(back, g);
        assert_eq!(back.vars()["region"], json!("eu"));
        assert_eq!(back.secrets().keys().collect::<Vec<_>>(), ["apiKey"]);

        let before = back.vars();
        let mut after = before.clone();
        after.insert("region".into(), json!("us"));
        after.insert("count".into(), json!(2));
        after.remove("apiKey");
        assert!(back.set_vars(&before, &after));
        let env = back.active_environment().unwrap();
        let pairs: Vec<(&str, &str)> = env
            .vars
            .iter()
            .map(|v| (v.name.as_str(), v.value.as_str()))
            .collect();
        assert_eq!(pairs, [("region", "us"), ("count", "2")]);
        assert!(!back.set_vars(&after, &after));
        // An unknown active name is dropped on load.
        std::fs::write(&path, r#"{"active": "Gone", "environments": []}"#).unwrap();
        assert_eq!(GlobalEnvironments::load(&path).active, None);
    }
}
