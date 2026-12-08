//! The transport's settings (L-22, L-23, L-24): the collection's — the
//! HTTP version, the proxy and the client certificates, where Bruno keeps
//! them (`bruno.json`: `http.version`, `proxy`, `clientCertificates`;
//! `opencollection.yml`: `extensions.bruno.http.version`, `config.proxy`,
//! `config.clientCertificates`) — and the IDE's own, as Bruno's app
//! preferences: the default version, the proxy every collection inherits
//! (none, the system's, or one set by hand), a CA file and client
//! certificates for every collection.
//!
//! What a request is sent with: its own `httpVersion` setting, else the
//! collection's, else the IDE's; the collection's proxy, unless it
//! inherits the IDE's; the collection's client certificates, then the
//! IDE's. Proxy fields and certificate paths take `{{variables}}`;
//! relative paths are the collection's (Bruno's `cert-utils.js`).

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::client::{ClientCert, ClientCertKind, HttpVersion, Options, Proxy, TlsOptions};
use crate::collection::Format;
use crate::vars::Vars;
use crate::yaml::{self, Node};

/// Whether the collection uses its own proxy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProxyUse {
    /// The IDE's (Bruno's `inherit: true`, the old `enabled: "global"`).
    #[default]
    Inherit,
    /// None at all (`disabled: true`).
    Off,
    /// The collection's own.
    On,
}

/// A proxy set by hand.
#[derive(Debug, Clone, PartialEq)]
pub struct ProxySettings {
    /// `http`, `https`, `socks4`, `socks5`.
    pub protocol: String,
    pub hostname: String,
    pub port: String,
    /// Send the user and password.
    pub auth: bool,
    pub username: String,
    pub password: String,
    /// Addresses that go direct: `localhost,*.example.com,10.0.0.0/8`.
    pub bypass: String,
}

impl Default for ProxySettings {
    fn default() -> Self {
        ProxySettings {
            protocol: "http".into(),
            hostname: String::new(),
            port: String::new(),
            auth: true,
            username: String::new(),
            password: String::new(),
            bypass: String::new(),
        }
    }
}

pub const PROXY_PROTOCOLS: [&str; 4] = ["http", "https", "socks4", "socks5"];

impl ProxySettings {
    /// The proxy as a URL (`socks5://user:pw@host:1080`), its fields'
    /// variables replaced; `None` without a host.
    pub fn url(&self, vars: &Vars) -> Option<String> {
        let host = vars.interpolate(self.hostname.trim());
        if host.is_empty() {
            return None;
        }
        let protocol = match vars
            .interpolate(self.protocol.trim())
            .to_lowercase()
            .as_str()
        {
            "" => "http".to_string(),
            p => p.to_string(),
        };
        let encode = |s: &str| {
            percent_encoding::utf8_percent_encode(s, percent_encoding::NON_ALPHANUMERIC).to_string()
        };
        let user = vars.interpolate(&self.username);
        let credentials = if self.auth && !user.is_empty() {
            format!(
                "{}:{}@",
                encode(&user),
                encode(&vars.interpolate(&self.password))
            )
        } else {
            String::new()
        };
        let host = if host.contains(':') && !host.starts_with('[') {
            format!("[{host}]")
        } else {
            host
        };
        let port = vars.interpolate(self.port.trim());
        let port = if port.is_empty() {
            String::new()
        } else {
            format!(":{port}")
        };
        Some(format!("{protocol}://{credentials}{host}{port}"))
    }
}

/// The collection's proxy: whether, and the one set (kept while it
/// inherits, as Bruno does).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CollectionProxy {
    pub mode: ProxyUse,
    pub settings: ProxySettings,
}

/// A client certificate as written in the files.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CertEntry {
    pub disabled: bool,
    /// `api.example.com`, `*.example.com`, `localhost:8443`.
    pub domain: String,
    /// PKCS#12/PFX instead of a PEM certificate and key.
    pub pfx: bool,
    pub cert_file: String,
    pub key_file: String,
    pub pfx_file: String,
    pub passphrase: String,
}

impl CertEntry {
    /// For the transport: variables replaced, paths relative to `base`.
    pub fn resolve(&self, base: Option<&Path>, vars: &Vars) -> ClientCert {
        let path = |p: &str| {
            let p = PathBuf::from(vars.interpolate(p.trim()));
            match base {
                Some(base) if p.is_relative() => base.join(p),
                _ => p,
            }
        };
        ClientCert {
            domain: vars.interpolate(self.domain.trim()),
            kind: if self.pfx {
                ClientCertKind::Pkcs12 {
                    file: path(&self.pfx_file),
                }
            } else {
                ClientCertKind::Pem {
                    cert: path(&self.cert_file),
                    key: path(&self.key_file),
                }
            },
            passphrase: vars.interpolate(&self.passphrase),
        }
    }
}

/// A collection's transport settings.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CollectionConfig {
    /// `None`: the IDE's.
    pub http_version: Option<HttpVersion>,
    pub proxy: CollectionProxy,
    pub client_certs: Vec<CertEntry>,
}

/// The IDE's proxy for the collections that inherit it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GlobalProxy {
    Off,
    /// `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`, `NO_PROXY`; without them,
    /// the desktop's (GNOME: manual, a PAC URL or WPAD).
    #[default]
    System,
    Manual,
    /// A PAC file ([`Preferences::pac_url`]).
    Pac,
    /// The PAC file WPAD finds.
    Detect,
}

/// Response bodies kept in memory up to this size by default (MiB).
pub const DEFAULT_MEMORY_MIB: u64 = 64;

/// The IDE's transport preferences.
#[derive(Debug, Clone, PartialEq)]
pub struct Preferences {
    pub http_version: HttpVersion,
    pub proxy_mode: GlobalProxy,
    pub proxy: ProxySettings,
    /// A proxy set by hand leaves local addresses alone.
    pub bypass_local: bool,
    /// The PAC file of [`GlobalProxy::Pac`]: `http(s)://`, `file://` or a
    /// path.
    pub pac_url: String,
    /// Response bodies larger than this many MiB go to a temporary file.
    pub memory_mib: u64,
    /// A PEM file of CA certificates to trust ("" none).
    pub ca_file: String,
    /// Keep trusting the system's CA certificates with it.
    pub keep_system_roots: bool,
    /// For every collection, after the collection's own.
    pub client_certs: Vec<CertEntry>,
    /// NTLMv1 when a server refuses NTLMv2 (weak: off).
    pub allow_ntlm_v1: bool,
    /// Where collections are looked for in a project (L-28).
    pub collections: crate::ops::Discovery,
}

impl Default for Preferences {
    fn default() -> Self {
        Preferences {
            http_version: HttpVersion::Auto,
            proxy_mode: GlobalProxy::System,
            proxy: ProxySettings::default(),
            bypass_local: true,
            pac_url: String::new(),
            memory_mib: DEFAULT_MEMORY_MIB,
            ca_file: String::new(),
            keep_system_roots: true,
            client_certs: Vec::new(),
            allow_ntlm_v1: false,
            collections: crate::ops::Discovery::default(),
        }
    }
}

fn str_of(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

fn proxy_settings_json(v: &Value) -> ProxySettings {
    ProxySettings {
        protocol: Some(str_of(v.get("protocol")))
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| "http".into()),
        hostname: str_of(v.get("hostname")),
        port: str_of(v.get("port")),
        auth: v.pointer("/auth/disabled").and_then(Value::as_bool) != Some(true)
            && v.pointer("/auth/enabled").and_then(Value::as_bool) != Some(false),
        username: str_of(v.pointer("/auth/username")),
        password: str_of(v.pointer("/auth/password")),
        bypass: str_of(v.get("bypassProxy")),
    }
}

fn cert_json(v: &Value) -> CertEntry {
    CertEntry {
        disabled: v.get("disabled").and_then(Value::as_bool) == Some(true),
        domain: str_of(v.get("domain")),
        pfx: v.get("type").and_then(Value::as_str) == Some("pfx"),
        cert_file: str_of(v.get("certFilePath")),
        key_file: str_of(v.get("keyFilePath")),
        pfx_file: str_of(v.get("pfxFilePath")),
        passphrase: str_of(v.get("passphrase")),
    }
}

fn cert_to_json(c: &CertEntry) -> Value {
    let mut m = serde_json::Map::new();
    m.insert("domain".into(), Value::from(c.domain.clone()));
    if c.pfx {
        m.insert("type".into(), Value::from("pfx"));
        m.insert("pfxFilePath".into(), Value::from(c.pfx_file.clone()));
    } else {
        m.insert("type".into(), Value::from("cert"));
        m.insert("certFilePath".into(), Value::from(c.cert_file.clone()));
        m.insert("keyFilePath".into(), Value::from(c.key_file.clone()));
    }
    m.insert("passphrase".into(), Value::from(c.passphrase.clone()));
    if c.disabled {
        m.insert("disabled".into(), Value::Bool(true));
    }
    Value::Object(m)
}

/// Bruno's `proxy` of `bruno.json`, old (`enabled: true | false |
/// "global"`) or new (`disabled`, `inherit`, `config`) format.
fn proxy_json(v: &Value) -> CollectionProxy {
    if let Some(enabled) = v.get("enabled") {
        let mode = match enabled {
            Value::Bool(true) => ProxyUse::On,
            Value::Bool(false) => ProxyUse::Off,
            _ => ProxyUse::Inherit,
        };
        return CollectionProxy {
            mode,
            settings: proxy_settings_json(v),
        };
    }
    let mode = if v.get("disabled").and_then(Value::as_bool) == Some(true) {
        ProxyUse::Off
    } else if v.get("inherit").and_then(Value::as_bool) == Some(false) {
        ProxyUse::On
    } else {
        ProxyUse::Inherit
    };
    CollectionProxy {
        mode,
        settings: v.get("config").map(proxy_settings_json).unwrap_or_default(),
    }
}

/// The collection's config from `bruno.json`'s text.
pub fn from_bruno_json(text: &str) -> CollectionConfig {
    let Ok(v) = serde_json::from_str::<Value>(text) else {
        return CollectionConfig::default();
    };
    CollectionConfig {
        http_version: v
            .pointer("/http/version")
            .and_then(Value::as_str)
            .and_then(HttpVersion::parse),
        proxy: v.get("proxy").map(proxy_json).unwrap_or_default(),
        client_certs: v
            .pointer("/clientCertificates/certs")
            .and_then(Value::as_array)
            .map(|a| a.iter().map(cert_json).collect())
            .unwrap_or_default(),
    }
}

fn yaml_text(n: Option<&Node>) -> String {
    n.map(Node::text).unwrap_or_default()
}

/// The collection's config from `opencollection.yml`.
pub fn from_yaml(doc: &Node) -> CollectionConfig {
    let proxy = doc.at(&["config", "proxy"]);
    let mode = match proxy {
        Some(p) if p.get("disabled").and_then(Node::as_bool) == Some(true) => ProxyUse::Off,
        Some(p) if p.get("inherit").and_then(Node::as_bool) == Some(false) => ProxyUse::On,
        _ => ProxyUse::Inherit,
    };
    let settings = match proxy.and_then(|p| p.get("config")) {
        Some(c) => ProxySettings {
            protocol: Some(yaml_text(c.get("protocol")))
                .filter(|p| !p.is_empty())
                .unwrap_or_else(|| "http".into()),
            hostname: yaml_text(c.get("hostname")),
            port: yaml_text(c.get("port")),
            auth: c.at(&["auth", "disabled"]).and_then(Node::as_bool) != Some(true),
            username: yaml_text(c.at(&["auth", "username"])),
            password: yaml_text(c.at(&["auth", "password"])),
            bypass: yaml_text(c.get("bypassProxy")),
        },
        None => ProxySettings::default(),
    };
    let client_certs = doc
        .at(&["config", "clientCertificates"])
        .map(Node::as_seq)
        .unwrap_or_default()
        .iter()
        .filter_map(|c| {
            let pfx = match c.get("type").and_then(Node::as_str) {
                Some("pkcs12") => true,
                Some("pem") => false,
                _ => return None,
            };
            Some(CertEntry {
                disabled: c.get("disabled").and_then(Node::as_bool) == Some(true),
                domain: yaml_text(c.get("domain")),
                pfx,
                cert_file: yaml_text(c.get("certificateFilePath")),
                key_file: yaml_text(c.get("privateKeyFilePath")),
                pfx_file: yaml_text(c.get("pkcs12FilePath")),
                passphrase: yaml_text(c.get("passphrase")),
            })
        })
        .collect();
    CollectionConfig {
        http_version: doc
            .at(&["extensions", "bruno", "http", "version"])
            .or_else(|| doc.at(&["config", "http", "version"]))
            .and_then(Node::as_str)
            .and_then(HttpVersion::parse),
        proxy: CollectionProxy { mode, settings },
        client_certs,
    }
}

/// The collection's config, as its files say (the defaults without them).
pub fn read(root: &Path, format: Format) -> CollectionConfig {
    match format {
        Format::Bru => std::fs::read_to_string(root.join("bruno.json"))
            .map(|t| from_bruno_json(&t))
            .unwrap_or_default(),
        Format::Yaml => std::fs::read_to_string(root.join("opencollection.yml"))
            .ok()
            .and_then(|t| yaml::parse(&t).ok())
            .map(|d| from_yaml(&d))
            .unwrap_or_default(),
    }
}

/// Writes what changed from `old` to `new` in the collection's file; the
/// rest of the file stays as it was (keys, their order, other settings).
pub fn write(
    root: &Path,
    format: Format,
    old: &CollectionConfig,
    new: &CollectionConfig,
) -> Result<(), String> {
    let msg = |e: std::io::Error| e.to_string();
    match format {
        Format::Bru => {
            let path = root.join("bruno.json");
            let text = std::fs::read_to_string(&path).map_err(msg)?;
            let text = write_bruno_json(&text, old, new)?;
            phpide_core::fsutil::write_atomic(&path, text.as_bytes()).map_err(msg)
        }
        Format::Yaml => {
            let path = root.join("opencollection.yml");
            let text = std::fs::read_to_string(&path).map_err(msg)?;
            let mut doc = yaml::parse(&text).map_err(|e| e.to_string())?;
            write_yaml(&mut doc, old, new);
            phpide_core::fsutil::write_atomic(&path, yaml::emit(&doc).as_bytes()).map_err(msg)
        }
    }
}

/// `bruno.json`'s text with the changes, its keys in their order.
pub fn write_bruno_json(
    text: &str,
    old: &CollectionConfig,
    new: &CollectionConfig,
) -> Result<String, String> {
    let mut doc: ordered::Json =
        serde_json::from_str(text).map_err(|e| format!("bruno.json: {e}"))?;
    if old.http_version != new.http_version {
        match new.http_version {
            Some(v) => {
                let http = doc.object_at("http");
                http.set("version", ordered::Json::from(Value::from(v.as_str())));
            }
            None => {
                let empty = {
                    let http = doc.object_at("http");
                    http.remove("version");
                    http.is_empty_object()
                };
                if empty {
                    doc.remove("http");
                }
            }
        }
    }
    if old.proxy != new.proxy {
        use ordered::Json;
        let s = &new.proxy.settings;
        let text = |v: &str| Json::from(Value::from(v));
        let mut auth = vec![
            ("username".to_string(), text(&s.username)),
            ("password".to_string(), text(&s.password)),
        ];
        if !s.auth {
            auth.push(("disabled".into(), Json::from(Value::Bool(true))));
        }
        let port = match s.port.trim().parse::<u16>() {
            Ok(p) => Value::from(p),
            Err(_) if s.port.trim().is_empty() => Value::Null,
            Err(_) => Value::from(s.port.trim()),
        };
        let config = Json::Obj(vec![
            ("protocol".into(), text(&s.protocol)),
            ("hostname".into(), text(&s.hostname)),
            ("port".into(), Json::from(port)),
            ("auth".into(), Json::Obj(auth)),
            ("bypassProxy".into(), text(&s.bypass)),
        ]);
        let mut proxy = Json::Obj(Vec::new());
        if new.proxy.mode == ProxyUse::Off {
            proxy.set("disabled", Json::from(Value::Bool(true)));
        }
        proxy.set(
            "inherit",
            Json::from(Value::Bool(new.proxy.mode == ProxyUse::Inherit)),
        );
        proxy.set("config", config);
        doc.set("proxy", proxy);
    }
    if old.client_certs != new.client_certs {
        let certs = ordered::Json::Arr(
            new.client_certs
                .iter()
                .map(|c| {
                    ordered::Json::ordered(
                        cert_to_json(c),
                        &[
                            "domain",
                            "type",
                            "certFilePath",
                            "keyFilePath",
                            "pfxFilePath",
                            "passphrase",
                            "disabled",
                        ],
                    )
                })
                .collect(),
        );
        let section = doc.object_at("clientCertificates");
        if section.get("enabled").is_none() {
            section.set("enabled", ordered::Json::from(Value::Bool(true)));
        }
        section.set("certs", certs);
    }
    let mut out = serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?;
    if text.ends_with('\n') {
        out.push('\n');
    }
    Ok(out)
}

const CONFIG_KEYS: &[&str] = &["environments", "protobuf", "proxy", "clientCertificates"];
const PROXY_KEYS: &[&str] = &["inherit", "config", "disabled"];
const PROXY_CONFIG_KEYS: &[&str] = &["protocol", "hostname", "port", "auth", "bypassProxy"];
const AUTH_KEYS: &[&str] = &["username", "password", "disabled"];
const COLLECTION_KEYS: &[&str] = &[
    "opencollection",
    "info",
    "config",
    "request",
    "docs",
    "bundled",
    "extensions",
];

/// `opencollection.yml` with the changes (Bruno's `stringifyCollection`).
pub fn write_yaml(doc: &mut Node, old: &CollectionConfig, new: &CollectionConfig) {
    if old.http_version != new.http_version {
        match new.http_version {
            Some(v) => {
                doc.map_at("extensions", COLLECTION_KEYS)
                    .map_at("bruno", &[])
                    .map_at("http", &[])
                    .set("version", Node::str(v.as_str()), &[]);
            }
            None => {
                if let Some(bruno) = doc.get_mut("extensions").and_then(|e| e.get_mut("bruno")) {
                    bruno.remove("http");
                }
            }
        }
    }
    if old.proxy != new.proxy {
        let s = &new.proxy.settings;
        let config = doc.map_at("config", COLLECTION_KEYS);
        let proxy = config.map_at("proxy", CONFIG_KEYS);
        proxy.set(
            "inherit",
            Node::Bool(new.proxy.mode == ProxyUse::Inherit),
            PROXY_KEYS,
        );
        let c = proxy.map_at("config", PROXY_KEYS);
        c.set("protocol", Node::str(&s.protocol), PROXY_CONFIG_KEYS);
        c.set("hostname", Node::str(&s.hostname), PROXY_CONFIG_KEYS);
        c.set(
            "port",
            match s.port.trim().parse::<i64>() {
                Ok(p) => Node::Int(p),
                Err(_) => Node::str(s.port.trim()),
            },
            PROXY_CONFIG_KEYS,
        );
        let auth = c.map_at("auth", PROXY_CONFIG_KEYS);
        auth.set("username", Node::str(&s.username), AUTH_KEYS);
        auth.set("password", Node::str(&s.password), AUTH_KEYS);
        auth.set_or_remove("disabled", (!s.auth).then_some(Node::Bool(true)), AUTH_KEYS);
        c.set("bypassProxy", Node::str(&s.bypass), PROXY_CONFIG_KEYS);
        proxy.set_or_remove(
            "disabled",
            (new.proxy.mode == ProxyUse::Off).then_some(Node::Bool(true)),
            PROXY_KEYS,
        );
    }
    if old.client_certs != new.client_certs {
        let certs: Vec<Node> = new
            .client_certs
            .iter()
            .map(|c| {
                let mut entries = vec![("domain".to_string(), Node::str(&c.domain))];
                if c.pfx {
                    entries.push(("type".into(), Node::str("pkcs12")));
                    entries.push(("pkcs12FilePath".into(), Node::str(&c.pfx_file)));
                } else {
                    entries.push(("type".into(), Node::str("pem")));
                    entries.push(("certificateFilePath".into(), Node::str(&c.cert_file)));
                    entries.push(("privateKeyFilePath".into(), Node::str(&c.key_file)));
                }
                if !c.passphrase.is_empty() {
                    entries.push(("passphrase".into(), Node::str(&c.passphrase)));
                }
                if c.disabled {
                    entries.push(("disabled".into(), Node::Bool(true)));
                }
                Node::Map(entries)
            })
            .collect();
        let config = doc.map_at("config", COLLECTION_KEYS);
        config.set_or_remove(
            "clientCertificates",
            (!certs.is_empty()).then_some(Node::Seq(certs)),
            CONFIG_KEYS,
        );
        if config.is_empty_map() {
            doc.remove("config");
        }
    }
}

impl Preferences {
    pub fn from_json(v: &Value) -> Preferences {
        let d = Preferences::default();
        Preferences {
            http_version: v
                .get("httpVersion")
                .and_then(Value::as_str)
                .and_then(HttpVersion::parse)
                .unwrap_or(d.http_version),
            proxy_mode: match v.pointer("/proxy/mode").and_then(Value::as_str) {
                Some("off") => GlobalProxy::Off,
                Some("manual") => GlobalProxy::Manual,
                Some("pac") => GlobalProxy::Pac,
                Some("auto") => GlobalProxy::Detect,
                _ => GlobalProxy::System,
            },
            pac_url: str_of(v.pointer("/proxy/pacUrl")),
            memory_mib: v
                .get("responseMemoryMiB")
                .and_then(Value::as_u64)
                .filter(|m| *m > 0)
                .unwrap_or(d.memory_mib),
            proxy: v
                .pointer("/proxy/config")
                .map(proxy_settings_json)
                .unwrap_or_default(),
            bypass_local: v
                .pointer("/proxy/bypassLocal")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            ca_file: str_of(v.pointer("/customCaCertificate/filePath")),
            keep_system_roots: v
                .pointer("/customCaCertificate/keepDefaultCaCertificates")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            client_certs: v
                .get("clientCertificates")
                .and_then(Value::as_array)
                .map(|a| a.iter().map(cert_json).collect())
                .unwrap_or_default(),
            allow_ntlm_v1: v.pointer("/ntlm/allowV1").and_then(Value::as_bool) == Some(true),
            collections: crate::ops::Discovery {
                excluded: v
                    .pointer("/collections/excludedFolders")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or(d.collections.excluded),
                gitignore: v
                    .pointer("/collections/gitignore")
                    .and_then(Value::as_bool)
                    .unwrap_or(true),
            },
        }
    }

    pub fn to_json(&self) -> Value {
        let p = &self.proxy;
        serde_json::json!({
            "httpVersion": self.http_version.as_str(),
            "responseMemoryMiB": self.memory_mib,
            "proxy": {
                "mode": match self.proxy_mode {
                    GlobalProxy::Off => "off",
                    GlobalProxy::System => "system",
                    GlobalProxy::Manual => "manual",
                    GlobalProxy::Pac => "pac",
                    GlobalProxy::Detect => "auto",
                },
                "pacUrl": self.pac_url,
                "config": {
                    "protocol": p.protocol,
                    "hostname": p.hostname,
                    "port": p.port,
                    "auth": {
                        "username": p.username,
                        "password": p.password,
                        "disabled": !p.auth,
                    },
                    "bypassProxy": p.bypass,
                },
                "bypassLocal": self.bypass_local,
            },
            "customCaCertificate": {
                "filePath": self.ca_file,
                "keepDefaultCaCertificates": self.keep_system_roots,
            },
            "clientCertificates": self.client_certs.iter().map(cert_to_json).collect::<Vec<_>>(),
            "ntlm": { "allowV1": self.allow_ntlm_v1 },
            "collections": {
                "excludedFolders": self.collections.excluded,
                "gitignore": self.collections.gitignore,
            },
        })
    }

    /// The proxy every collection inherits.
    pub fn proxy(&self) -> Proxy {
        match self.proxy_mode {
            GlobalProxy::Off => Proxy::none(),
            GlobalProxy::System => {
                let env = Proxy::from_env();
                if env.is_set() {
                    env
                } else {
                    crate::pac::desktop_proxy().unwrap_or(env)
                }
            }
            GlobalProxy::Pac if !self.pac_url.trim().is_empty() => {
                Proxy::pac(self.pac_url.trim(), &self.proxy.bypass, self.bypass_local)
            }
            GlobalProxy::Pac => Proxy::none(),
            GlobalProxy::Detect => {
                Proxy::pac(crate::pac::AUTO, &self.proxy.bypass, self.bypass_local)
            }
            GlobalProxy::Manual => match self.proxy.url(&Vars::new()) {
                Some(url) => Proxy::manual(&url, &self.proxy.bypass, self.bypass_local),
                None => Proxy::none(),
            },
        }
    }

    /// Bodies larger than this go to a temporary file (bytes).
    pub fn spill_after(&self) -> usize {
        (self.memory_mib.max(1) as usize).saturating_mul(1 << 20)
    }

    /// The transport's options for every request (the collection and the
    /// request add theirs): the proxy, the CA, the IDE's client
    /// certificates, the HTTP version, TLS checked or not.
    pub fn options(&self, verify_tls: bool) -> Options {
        let ca = self.ca_file.trim();
        Options {
            verify_tls,
            proxy: self.proxy(),
            http_version: self.http_version,
            tls: TlsOptions {
                ca_files: if ca.is_empty() {
                    Vec::new()
                } else {
                    vec![PathBuf::from(ca)]
                },
                system_roots: ca.is_empty() || self.keep_system_roots,
                client_certs: self
                    .client_certs
                    .iter()
                    .filter(|c| !c.disabled)
                    .map(|c| c.resolve(None, &Vars::new()))
                    .collect(),
            },
            allow_ntlm_v1: self.allow_ntlm_v1,
            ..Options::default()
        }
    }
}

/// Puts the collection's settings (and the request's version) over the
/// IDE's `options`. Fails on a proxy turned on without a host.
pub fn apply(
    options: &mut Options,
    config: &CollectionConfig,
    root: &Path,
    vars: &Vars,
    request_version: Option<HttpVersion>,
) -> Result<(), String> {
    if let Some(v) = request_version.or(config.http_version) {
        options.http_version = v;
    }
    match config.proxy.mode {
        ProxyUse::Inherit => {}
        ProxyUse::Off => options.proxy = Proxy::none(),
        ProxyUse::On => {
            let url = config.proxy.settings.url(vars).ok_or(
                "The collection's proxy is on but has no host name (Collection Settings → Proxy)",
            )?;
            let bypass = vars.interpolate(&config.proxy.settings.bypass);
            options.proxy = Proxy::manual(&url, &bypass, false);
        }
    }
    let mut certs: Vec<ClientCert> = config
        .client_certs
        .iter()
        .filter(|c| !c.disabled)
        .map(|c| c.resolve(Some(root), vars))
        .collect();
    for cert in &options.tls.client_certs {
        // The IDE's, with this request's variables too.
        let entry = CertEntry {
            domain: cert.domain.clone(),
            passphrase: cert.passphrase.clone(),
            ..match &cert.kind {
                ClientCertKind::Pem { cert, key } => CertEntry {
                    cert_file: cert.to_string_lossy().into_owned(),
                    key_file: key.to_string_lossy().into_owned(),
                    ..CertEntry::default()
                },
                ClientCertKind::Pkcs12 { file } => CertEntry {
                    pfx: true,
                    pfx_file: file.to_string_lossy().into_owned(),
                    ..CertEntry::default()
                },
            }
        };
        certs.push(entry.resolve(None, vars));
    }
    options.tls.client_certs = certs;
    Ok(())
}

/// JSON that keeps the order of its keys (`bruno.json` is written back as
/// it was, Bruno's key order included).
mod ordered {
    use serde::de::{Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
    use serde::ser::{Serialize, SerializeMap, SerializeSeq, Serializer};
    use serde_json::Value;

    #[derive(Debug, Clone, PartialEq)]
    pub enum Json {
        Leaf(Value),
        Arr(Vec<Json>),
        Obj(Vec<(String, Json)>),
    }

    impl From<Value> for Json {
        fn from(v: Value) -> Json {
            match v {
                Value::Array(items) => Json::Arr(items.into_iter().map(Json::from).collect()),
                Value::Object(map) => {
                    Json::Obj(map.into_iter().map(|(k, v)| (k, Json::from(v))).collect())
                }
                leaf => Json::Leaf(leaf),
            }
        }
    }

    impl Json {
        /// An object with its keys in `order` (the rest after them).
        pub fn ordered(v: Value, order: &[&str]) -> Json {
            match Json::from(v) {
                Json::Obj(mut entries) => {
                    entries.sort_by_key(|(k, _)| {
                        order.iter().position(|o| o == k).unwrap_or(order.len())
                    });
                    Json::Obj(entries)
                }
                other => other,
            }
        }

        pub fn get(&self, key: &str) -> Option<&Json> {
            match self {
                Json::Obj(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
                _ => None,
            }
        }

        /// Sets `key`, in its place when it is there, else at the end.
        pub fn set(&mut self, key: &str, value: Json) {
            if !matches!(self, Json::Obj(_)) {
                *self = Json::Obj(Vec::new());
            }
            if let Json::Obj(entries) = self {
                match entries.iter_mut().find(|(k, _)| k == key) {
                    Some((_, v)) => *v = value,
                    None => entries.push((key.to_string(), value)),
                }
            }
        }

        pub fn remove(&mut self, key: &str) {
            if let Json::Obj(entries) = self {
                entries.retain(|(k, _)| k != key);
            }
        }

        pub fn is_empty_object(&self) -> bool {
            matches!(self, Json::Obj(e) if e.is_empty())
        }

        /// The object at `key`, made when it is not one.
        pub fn object_at(&mut self, key: &str) -> &mut Json {
            if !matches!(self.get(key), Some(Json::Obj(_))) {
                self.set(key, Json::Obj(Vec::new()));
            }
            match self {
                Json::Obj(entries) => {
                    &mut entries
                        .iter_mut()
                        .find(|(k, _)| k == key)
                        .expect("just set")
                        .1
                }
                _ => unreachable!("an object"),
            }
        }
    }

    impl Serialize for Json {
        fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
            match self {
                Json::Leaf(v) => v.serialize(s),
                Json::Arr(items) => {
                    let mut seq = s.serialize_seq(Some(items.len()))?;
                    for item in items {
                        seq.serialize_element(item)?;
                    }
                    seq.end()
                }
                Json::Obj(entries) => {
                    let mut map = s.serialize_map(Some(entries.len()))?;
                    for (k, v) in entries {
                        map.serialize_entry(k, v)?;
                    }
                    map.end()
                }
            }
        }
    }

    struct JsonVisitor;

    impl<'de> Visitor<'de> for JsonVisitor {
        type Value = Json;

        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("JSON")
        }

        fn visit_bool<E>(self, v: bool) -> Result<Json, E> {
            Ok(Json::Leaf(Value::Bool(v)))
        }

        fn visit_i64<E>(self, v: i64) -> Result<Json, E> {
            Ok(Json::Leaf(Value::from(v)))
        }

        fn visit_u64<E>(self, v: u64) -> Result<Json, E> {
            Ok(Json::Leaf(Value::from(v)))
        }

        fn visit_f64<E>(self, v: f64) -> Result<Json, E> {
            Ok(Json::Leaf(Value::from(v)))
        }

        fn visit_str<E>(self, v: &str) -> Result<Json, E> {
            Ok(Json::Leaf(Value::from(v)))
        }

        fn visit_string<E>(self, v: String) -> Result<Json, E> {
            Ok(Json::Leaf(Value::from(v)))
        }

        fn visit_unit<E>(self) -> Result<Json, E> {
            Ok(Json::Leaf(Value::Null))
        }

        fn visit_none<E>(self) -> Result<Json, E> {
            Ok(Json::Leaf(Value::Null))
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Json, A::Error> {
            let mut items = Vec::new();
            while let Some(item) = seq.next_element()? {
                items.push(item);
            }
            Ok(Json::Arr(items))
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Json, A::Error> {
            let mut entries = Vec::new();
            while let Some((k, v)) = map.next_entry::<String, Json>()? {
                entries.push((k, v));
            }
            Ok(Json::Obj(entries))
        }
    }

    impl<'de> Deserialize<'de> for Json {
        fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Json, D::Error> {
            d.deserialize_any(JsonVisitor)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bruno_json_old_and_new_proxy_formats_and_certificates() {
        let old = r#"{
  "version": "1",
  "name": "API",
  "proxy": {
    "enabled": true,
    "protocol": "socks5",
    "hostname": "{{proxyHost}}",
    "port": 1080,
    "auth": { "enabled": true, "username": "ana", "password": "p@ss" },
    "bypassProxy": "localhost,*.internal"
  },
  "clientCertificates": {
    "enabled": true,
    "certs": [
      { "domain": "*.example.com", "type": "cert", "certFilePath": "certs/c.pem", "keyFilePath": "certs/k.pem", "passphrase": "" },
      { "domain": "pay.test:8443", "type": "pfx", "pfxFilePath": "/abs/p.pfx", "passphrase": "{{pfxPass}}" }
    ]
  },
  "http": { "version": "http2" }
}"#;
        let c = from_bruno_json(old);
        assert_eq!(c.http_version, Some(HttpVersion::Http2));
        assert_eq!(c.proxy.mode, ProxyUse::On);
        assert_eq!(c.proxy.settings.protocol, "socks5");
        assert_eq!(c.proxy.settings.port, "1080");
        assert_eq!(c.client_certs.len(), 2);
        assert!(c.client_certs[1].pfx);
        let mut vars = Vars::new();
        vars.push(
            crate::vars::Scope::Environment,
            vec![
                ("proxyHost".to_string(), "10.0.0.5".to_string()),
                ("pfxPass".to_string(), "s3".to_string()),
            ],
        );
        let mut options = Preferences::default().options(true);
        options.tls.client_certs.clear();
        apply(&mut options, &c, Path::new("/col"), &vars, None).unwrap();
        assert_eq!(options.http_version, HttpVersion::Http2);
        assert_eq!(
            options.proxy.https.as_deref(),
            Some("socks5://ana:p%40ss@10.0.0.5:1080")
        );
        assert!(!options.proxy.bypass_local);
        assert_eq!(options.proxy.no_proxy, vec!["localhost", "*.internal"]);
        assert_eq!(
            options.tls.client_certs[0].kind,
            ClientCertKind::Pem {
                cert: PathBuf::from("/col/certs/c.pem"),
                key: PathBuf::from("/col/certs/k.pem")
            }
        );
        assert_eq!(options.tls.client_certs[1].passphrase, "s3");
        // The request's own version wins.
        apply(
            &mut options,
            &c,
            Path::new("/col"),
            &vars,
            Some(HttpVersion::Http3),
        )
        .unwrap();
        assert_eq!(options.http_version, HttpVersion::Http3);

        let global = r#"{"proxy": {"enabled": "global"}}"#;
        assert_eq!(from_bruno_json(global).proxy.mode, ProxyUse::Inherit);
        let new_off = r#"{"proxy": {"disabled": true, "inherit": false, "config": {"protocol": "http", "hostname": "p", "port": 3128, "auth": {"username": "", "password": "", "disabled": true}, "bypassProxy": ""}}}"#;
        let c = from_bruno_json(new_off);
        assert_eq!(c.proxy.mode, ProxyUse::Off);
        assert!(!c.proxy.settings.auth);
        let mut options = Options {
            proxy: Proxy::manual("http://x:1", "", true),
            ..Options::default()
        };
        apply(&mut options, &c, Path::new("/"), &Vars::new(), None).unwrap();
        assert!(!options.proxy.is_set());
        // On without a host: said plainly.
        let mut on = c.clone();
        on.proxy.mode = ProxyUse::On;
        on.proxy.settings.hostname.clear();
        assert!(apply(&mut options, &on, Path::new("/"), &Vars::new(), None).is_err());
    }

    #[test]
    fn bruno_json_is_written_in_place_keeping_its_keys() {
        let text = "{\n  \"version\": \"1\",\n  \"name\": \"API\",\n  \"type\": \"collection\",\n  \"ignore\": [\n    \"node_modules\"\n  ],\n  \"zeta\": 1\n}\n";
        let old = from_bruno_json(text);
        let new = CollectionConfig {
            http_version: Some(HttpVersion::Http3),
            proxy: CollectionProxy {
                mode: ProxyUse::On,
                settings: ProxySettings {
                    hostname: "proxy.local".into(),
                    port: "3128".into(),
                    ..ProxySettings::default()
                },
            },
            client_certs: vec![CertEntry {
                domain: "localhost".into(),
                cert_file: "c.pem".into(),
                key_file: "k.pem".into(),
                ..CertEntry::default()
            }],
        };
        let out = write_bruno_json(text, &old, &new).unwrap();
        assert!(out.starts_with("{\n  \"version\": \"1\",\n  \"name\": \"API\",\n  \"type\": \"collection\",\n  \"ignore\": [\n    \"node_modules\"\n  ],\n  \"zeta\": 1,\n"), "{out}");
        assert!(out.ends_with("}\n"));
        assert!(
            out.contains("\"username\": \"\",\n        \"password\""),
            "{out}"
        );
        assert_eq!(from_bruno_json(&out), new);
        // Back to inherit and no version: the version goes.
        let back = CollectionConfig {
            http_version: None,
            proxy: CollectionProxy {
                mode: ProxyUse::Inherit,
                ..new.proxy.clone()
            },
            ..new.clone()
        };
        let out2 = write_bruno_json(&out, &new, &back).unwrap();
        assert!(!out2.contains("\"http\":"), "{out2}");
        assert_eq!(from_bruno_json(&out2), back);
        // Nothing changed: the text as it was.
        assert_eq!(
            write_bruno_json(text, &old, &old).unwrap().trim(),
            text.trim()
        );
    }

    #[test]
    fn opencollection_yaml_round_trip() {
        let text = "opencollection: 1.0.0\ninfo:\n  name: API\nbundled: false\nextensions: {}\n";
        let mut doc = yaml::parse(text).unwrap();
        let old = from_yaml(&doc);
        assert_eq!(old, CollectionConfig::default());
        let new = CollectionConfig {
            http_version: Some(HttpVersion::Http2Upgrade),
            proxy: CollectionProxy {
                mode: ProxyUse::Off,
                settings: ProxySettings {
                    protocol: "socks5".into(),
                    hostname: "s".into(),
                    port: "1080".into(),
                    auth: false,
                    ..ProxySettings::default()
                },
            },
            client_certs: vec![
                CertEntry {
                    domain: "a.test".into(),
                    pfx: true,
                    pfx_file: "p.p12".into(),
                    passphrase: "x".into(),
                    ..CertEntry::default()
                },
                CertEntry {
                    disabled: true,
                    domain: "b.test".into(),
                    cert_file: "c.pem".into(),
                    key_file: "k.pem".into(),
                    ..CertEntry::default()
                },
            ],
        };
        write_yaml(&mut doc, &old, &new);
        let emitted = yaml::emit(&doc);
        assert!(emitted.contains("type: pkcs12"), "{emitted}");
        assert!(emitted.contains("certificateFilePath: c.pem"), "{emitted}");
        let config_at = emitted.find("config:").unwrap();
        assert!(config_at < emitted.find("bundled:").unwrap(), "{emitted}");
        let again = from_yaml(&yaml::parse(&emitted).unwrap());
        assert_eq!(again, new);
    }

    #[test]
    fn preferences_round_trip_and_make_the_base_options() {
        let prefs = Preferences {
            http_version: HttpVersion::Http1,
            proxy_mode: GlobalProxy::Manual,
            proxy: ProxySettings {
                protocol: "https".into(),
                hostname: "corp-proxy".into(),
                port: "8443".into(),
                bypass: "*.corp".into(),
                ..ProxySettings::default()
            },
            bypass_local: true,
            pac_url: "file:///etc/proxy.pac".into(),
            memory_mib: 128,
            ca_file: "/etc/corp-ca.pem".into(),
            keep_system_roots: false,
            client_certs: vec![CertEntry {
                domain: "*".into(),
                pfx: true,
                pfx_file: "/me.p12".into(),
                ..CertEntry::default()
            }],
            allow_ntlm_v1: true,
            collections: crate::ops::Discovery {
                excluded: vec!["vendor".into(), "build".into()],
                gitignore: false,
            },
        };
        assert_eq!(Preferences::from_json(&prefs.to_json()), prefs);
        // Without the key, the defaults.
        assert_eq!(
            Preferences::from_json(&serde_json::json!({})).collections,
            crate::ops::Discovery::default()
        );
        let options = prefs.options(false);
        assert!(options.allow_ntlm_v1);
        assert!(!options.verify_tls);
        assert_eq!(options.http_version, HttpVersion::Http1);
        assert_eq!(
            options.proxy.http.as_deref(),
            Some("https://corp-proxy:8443")
        );
        assert!(options.proxy.bypass_local);
        assert_eq!(
            options.tls.ca_files,
            vec![PathBuf::from("/etc/corp-ca.pem")]
        );
        assert!(!options.tls.system_roots);
        assert_eq!(options.tls.client_certs.len(), 1);
        assert_eq!(Preferences::from_json(&Value::Null), Preferences::default());
        assert_eq!(prefs.spill_after(), 128 << 20);
        let pac = Preferences {
            proxy_mode: GlobalProxy::Pac,
            ..prefs.clone()
        };
        assert_eq!(pac.proxy().pac.as_deref(), Some("file:///etc/proxy.pac"));
        let detect = Preferences {
            proxy_mode: GlobalProxy::Detect,
            ..prefs
        };
        assert_eq!(detect.proxy().pac.as_deref(), Some(crate::pac::AUTO));
    }
}
