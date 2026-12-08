//! The transport's settings in the HTTP Client (L-22, L-23, L-24): the
//! IDE's preferences — the default HTTP version, the proxy the
//! collections inherit (none, the system's, or one set here), a CA file
//! and client certificates for every collection — kept in the IDE's
//! config folder (`http-client.json`, as Bruno keeps them in its app
//! preferences), and the editors the collection's settings use too.

use std::path::{Path, PathBuf};

use eframe::egui;
use phpide_http::client::HttpVersion;
use phpide_http::config::{CertEntry, GlobalProxy, Preferences, ProxySettings, PROXY_PROTOCOLS};

use super::dialogs::Picker;
use super::request_view::{field, label, name, tick};
use crate::design::components::{Button, ButtonKind, Dialog, Select, TextInput};
use crate::design::tokens::{space, typography};
use crate::PhpIdeApp;

/// The preferences' file in the IDE's config folder.
pub(crate) const FILE: &str = "http-client.json";

#[cfg(test)]
thread_local! {
    /// The preferences' file of a test on this thread (`use_file`).
    static TEST_FILE: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// For a test: its own preferences' file, on this thread.
#[cfg(test)]
pub(crate) fn use_file(path: &Path) {
    TEST_FILE.with(|f| *f.borrow_mut() = Some(path.to_path_buf()));
}

pub(crate) fn preferences_path() -> PathBuf {
    #[cfg(test)]
    if let Some(path) = TEST_FILE.with(|f| f.borrow().clone()) {
        return path;
    }
    crate::settings::config_dir().join(FILE)
}

pub(crate) fn load_preferences() -> Preferences {
    let fallback = || {
        // Tests never take the machine's proxy (environment, desktop).
        #[cfg(test)]
        {
            Preferences {
                proxy_mode: GlobalProxy::Off,
                ..Preferences::default()
            }
        }
        #[cfg(not(test))]
        {
            Preferences::default()
        }
    };
    std::fs::read_to_string(preferences_path())
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .map(|v| Preferences::from_json(&v))
        .unwrap_or_else(fallback)
}

pub(crate) fn save_preferences(prefs: &Preferences) -> Result<(), String> {
    let path = preferences_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let text = serde_json::to_string_pretty(&prefs.to_json()).map_err(|e| e.to_string())?;
    phpide_core::fsutil::write_atomic(&path, text.as_bytes())
        .map_err(|e| format!("Could not save {}: {e}", path.display()))
}

fn note(ui: &mut egui::Ui, text: &str) {
    let p = crate::design::current(ui.ctx()).palette;
    ui.add(
        egui::Label::new(
            egui::RichText::new(text)
                .size(typography::SMALL)
                .color(p.text_muted),
        )
        .wrap(),
    );
}

/// The HTTP version: `inherit` names what "Inherit" stands for (none: no
/// such choice).
pub(crate) fn version_select(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash + std::fmt::Debug,
    value: &mut Option<HttpVersion>,
    inherit: Option<&str>,
) -> bool {
    let mut choices: Vec<(String, Option<HttpVersion>)> = Vec::new();
    if let Some(inherit) = inherit {
        choices.push((format!("Inherit ({inherit})"), None));
    }
    for v in HttpVersion::ALL {
        choices.push((v.label().to_string(), Some(v)));
    }
    let labels: Vec<&str> = choices.iter().map(|(l, _)| l.as_str()).collect();
    let current = choices.iter().position(|(_, v)| *v == *value).unwrap_or(0);
    let mut index = current;
    let response = Select::new(id, &mut index, &labels).width(360.0).show(ui);
    name(ui, &response, "HTTP version");
    if index != current {
        *value = choices[index].1;
        return true;
    }
    false
}

/// What a Browse… button is choosing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    Ca,
    Pac,
    Cert(usize),
    Key(usize),
    Pfx(usize),
}

/// The file chooser of the certificate fields.
#[derive(Default)]
pub(crate) struct Files {
    picker: Picker,
    target: Option<Target>,
    pub error: Option<String>,
}

impl Files {
    fn browse(&mut self, target: Target, current: &str, base: Option<&Path>) {
        let start = match (PathBuf::from(current.trim()), base) {
            (p, Some(base)) if p.is_relative() => base.join(p),
            (p, _) => p,
        };
        self.picker.start("Choose a File", start, false);
        self.target = Some(target);
    }

    /// A file chosen: written where it was asked for (relative to `base`
    /// when it is inside it, as Bruno writes the collection's paths).
    pub(crate) fn poll_pac(&mut self, ctx: &egui::Context, pac: &mut String) {
        if self.target == Some(Target::Pac) {
            match self.picker.poll(ctx) {
                Ok(Some(path)) => {
                    *pac = path.display().to_string();
                    self.target = None;
                }
                Ok(None) => {}
                Err(e) => self.error = Some(e),
            }
        }
    }

    pub(crate) fn poll(
        &mut self,
        ctx: &egui::Context,
        ca: Option<&mut String>,
        certs: Option<&mut Vec<CertEntry>>,
        base: Option<&Path>,
    ) {
        if self.target == Some(Target::Pac) {
            return;
        }
        match self.picker.poll(ctx) {
            Ok(Some(path)) => {
                let shown = match base.and_then(|b| path.strip_prefix(b).ok()) {
                    Some(rel) => rel.display().to_string(),
                    None => path.display().to_string(),
                };
                match (self.target.take(), ca, certs) {
                    (Some(Target::Ca), Some(ca), _) => *ca = shown,
                    (Some(Target::Cert(i)), _, Some(certs)) => {
                        if let Some(c) = certs.get_mut(i) {
                            c.cert_file = shown;
                        }
                    }
                    (Some(Target::Key(i)), _, Some(certs)) => {
                        if let Some(c) = certs.get_mut(i) {
                            c.key_file = shown;
                        }
                    }
                    (Some(Target::Pfx(i)), _, Some(certs)) => {
                        if let Some(c) = certs.get_mut(i) {
                            c.pfx_file = shown;
                        }
                    }
                    _ => {}
                }
            }
            Ok(None) => {}
            Err(e) => self.error = Some(e),
        }
    }
}

/// A text field in a labeled row.
fn text_row(
    ui: &mut egui::Ui,
    label_text: &str,
    name_text: &str,
    value: &mut String,
    hint: &str,
    password: bool,
    salt: impl std::hash::Hash + std::fmt::Debug,
) -> bool {
    let mut changed = false;
    field(ui, label_text, |ui| {
        changed = TextInput::new(value)
            .label(name_text)
            .hint(hint)
            .password(password)
            .id_salt(salt)
            .width(360.0)
            .show(ui)
            .changed();
    });
    changed
}

/// A proxy set by hand: protocol, host, port, credentials, bypass list.
pub(crate) fn proxy_editor(ui: &mut egui::Ui, id: u64, s: &mut ProxySettings) -> bool {
    let mut changed = false;
    field(ui, "Protocol", |ui| {
        let current = PROXY_PROTOCOLS
            .iter()
            .position(|p| p.eq_ignore_ascii_case(&s.protocol))
            .unwrap_or(0);
        let mut index = current;
        let labels = ["HTTP", "HTTPS", "SOCKS4", "SOCKS5"];
        let response = Select::new(("http-proxy-protocol", id), &mut index, &labels)
            .width(160.0)
            .show(ui);
        name(ui, &response, "Proxy protocol");
        if index != current || !PROXY_PROTOCOLS.contains(&s.protocol.as_str()) {
            s.protocol = PROXY_PROTOCOLS[index].to_string();
            changed = true;
        }
    });
    changed |= text_row(
        ui,
        "Host",
        "Proxy host",
        &mut s.hostname,
        "proxy.example.com",
        false,
        ("http-proxy-host", id),
    );
    changed |= text_row(
        ui,
        "Port",
        "Proxy port",
        &mut s.port,
        "3128",
        false,
        ("http-proxy-port", id),
    );
    field(ui, "Authentication", |ui| {
        changed |= tick(ui, &mut s.auth, "Proxy authentication");
    });
    if s.auth {
        changed |= text_row(
            ui,
            "Username",
            "Proxy username",
            &mut s.username,
            "",
            false,
            ("http-proxy-user", id),
        );
        changed |= text_row(
            ui,
            "Password",
            "Proxy password",
            &mut s.password,
            "",
            true,
            ("http-proxy-password", id),
        );
    }
    changed |= text_row(
        ui,
        "Bypass",
        "Proxy bypass list",
        &mut s.bypass,
        "localhost, *.internal, 10.0.0.0/8",
        false,
        ("http-proxy-bypass", id),
    );
    note(
        ui,
        "Addresses in the bypass list go direct: host names, *.domain, host:port, IP ranges; \
         separated by commas. Fields take {{variables}}.",
    );
    changed
}

/// The client certificates: for each, its domain (`*` for any text, a
/// port too), a PEM certificate and key or a PKCS#12 (PFX) file, and the
/// passphrase.
pub(crate) fn certs_editor(
    ui: &mut egui::Ui,
    id: u64,
    certs: &mut Vec<CertEntry>,
    files: &mut Files,
    base: Option<&Path>,
) -> bool {
    let mut changed = false;
    let mut remove = None;
    for (i, c) in certs.iter_mut().enumerate() {
        let n = i + 1;
        ui.add_space(space::S2);
        ui.horizontal(|ui| {
            label(ui, &format!("Certificate {n}"));
            let mut enabled = !c.disabled;
            if tick(ui, &mut enabled, &format!("Certificate {n} enabled")) {
                c.disabled = !enabled;
                changed = true;
            }
            if Button::new("Remove")
                .kind(ButtonKind::Ghost)
                .show(ui)
                .clicked()
            {
                remove = Some(i);
            }
        });
        changed |= text_row(
            ui,
            "Domain",
            &format!("Certificate {n} domain"),
            &mut c.domain,
            "api.example.com, *.example.com, localhost:8443",
            false,
            ("http-cert-domain", id, i),
        );
        field(ui, "Type", |ui| {
            let mut index = usize::from(c.pfx);
            let labels = ["PEM certificate and key", "PKCS#12 (PFX)"];
            let response = Select::new(("http-cert-type", id, i), &mut index, &labels)
                .width(240.0)
                .show(ui);
            name(ui, &response, format!("Certificate {n} type"));
            if (index == 1) != c.pfx {
                c.pfx = index == 1;
                changed = true;
            }
        });
        let file_row = |ui: &mut egui::Ui,
                        what: &str,
                        value: &mut String,
                        target: Target,
                        files: &mut Files| {
            let mut changed = false;
            field(ui, what, |ui| {
                changed = TextInput::new(value)
                    .label(format!("Certificate {n} {}", what.to_lowercase()))
                    .hint("certs/client.pem")
                    .id_salt(("http-cert-file", id, i, what))
                    .width(280.0)
                    .show(ui)
                    .changed();
                if Button::new("Browse…")
                    .kind(ButtonKind::Secondary)
                    .show(ui)
                    .clicked()
                {
                    files.browse(target, value, base);
                }
            });
            changed
        };
        if c.pfx {
            changed |= file_row(ui, "PFX file", &mut c.pfx_file, Target::Pfx(i), files);
        } else {
            changed |= file_row(
                ui,
                "Certificate file",
                &mut c.cert_file,
                Target::Cert(i),
                files,
            );
            changed |= file_row(ui, "Key file", &mut c.key_file, Target::Key(i), files);
        }
        changed |= text_row(
            ui,
            "Passphrase",
            &format!("Certificate {n} passphrase"),
            &mut c.passphrase,
            "None",
            true,
            ("http-cert-passphrase", id, i),
        );
    }
    if let Some(i) = remove {
        certs.remove(i);
        changed = true;
    }
    ui.add_space(space::S3);
    if Button::new("Add Client Certificate")
        .kind(ButtonKind::Secondary)
        .show(ui)
        .clicked()
    {
        certs.push(CertEntry::default());
        changed = true;
    }
    note(
        ui,
        "The first enabled certificate whose domain starts the request's address is sent \
         (as Bruno does). Paths may be relative to the collection; fields take {{variables}}.",
    );
    if let Some(e) = &files.error {
        let p = crate::design::current(ui.ctx()).palette;
        ui.colored_label(p.error, e);
    }
    changed
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    Http,
    Proxy,
    Certificates,
    Collections,
}

/// HTTP Client Preferences.
pub(crate) struct PreferencesDialog {
    pub(crate) prefs: Preferences,
    original: Preferences,
    section: Section,
    files: Files,
    error: Option<String>,
    /// The skipped folders as typed (comma-separated).
    excluded: String,
}

pub(crate) fn open(app: &mut PhpIdeApp) {
    app.http.prefs_dialog = Some(PreferencesDialog {
        prefs: app.http.prefs.clone(),
        original: app.http.prefs.clone(),
        section: Section::Http,
        files: Files::default(),
        error: None,
        excluded: app.http.prefs.collections.excluded.join(", "),
    });
}

/// Draws the Preferences dialog when it is open.
pub(crate) fn show(app: &mut PhpIdeApp, ctx: &egui::Context) {
    let Some(mut dialog) = app.http.prefs_dialog.take() else {
        return;
    };
    let (mut save, mut close) = (false, false);
    let id = egui::Id::new("http-preferences").value();
    let response = Dialog::new("http-preferences", "HTTP Client Preferences")
        .width(700.0)
        .show(
            ctx,
            |ui| {
                ui.horizontal(|ui| {
                    for (section, text) in [
                        (Section::Http, "HTTP"),
                        (Section::Proxy, "Proxy"),
                        (Section::Certificates, "Certificates"),
                        (Section::Collections, "Collections"),
                    ] {
                        if ui
                            .selectable_label(dialog.section == section, text)
                            .clicked()
                        {
                            dialog.section = section;
                        }
                    }
                });
                ui.add_space(space::S3);
                egui::ScrollArea::vertical()
                    .id_salt("http-preferences-body")
                    .min_scrolled_height(380.0)
                    .max_height(380.0)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let p = &mut dialog.prefs;
                        match dialog.section {
                            Section::Http => {
                                field(ui, "HTTP version", |ui| {
                                    let mut v = Some(p.http_version);
                                    if version_select(ui, "http-preferences-version", &mut v, None)
                                    {
                                        p.http_version = v.unwrap_or_default();
                                    }
                                });
                                note(
                                    ui,
                                    "For collections and requests that do not choose one. \
                                     HTTP/3 goes over QUIC (UDP) and not through proxies.",
                                );
                                ui.add_space(space::S4);
                                let mut mib = p.memory_mib.to_string();
                                field(ui, "Body in memory", |ui| {
                                    let changed = TextInput::new(&mut mib)
                                        .label("Response body kept in memory (MiB)")
                                        .hint("64")
                                        .id_salt("http-preferences-memory")
                                        .width(100.0)
                                        .show(ui)
                                        .changed();
                                    ui.label("MiB");
                                    if changed {
                                        if let Ok(n) = mib.trim().parse::<u64>() {
                                            p.memory_mib = n.clamp(1, 1 << 20);
                                        }
                                    }
                                });
                                note(
                                    ui,
                                    "Larger response bodies go to a temporary file: shown, \
                                     searched and pretty-printed a page at a time.",
                                );
                                ui.add_space(space::S4);
                                field(ui, "NTLM", |ui| {
                                    tick(ui, &mut p.allow_ntlm_v1, "Allow NTLMv1");
                                    ui.label("Allow NTLMv1");
                                });
                                note(
                                    ui,
                                    "Only when a server or proxy refuses NTLMv2. NTLMv1 is weak \
                                     (its answers can be cracked): leave it off but for old \
                                     servers.",
                                );
                            }
                            Section::Proxy => {
                                field(ui, "Proxy", |ui| {
                                    let modes = [
                                        (GlobalProxy::Off, "No proxy"),
                                        (GlobalProxy::System, "System proxy (environment)"),
                                        (GlobalProxy::Manual, "Manual"),
                                        (GlobalProxy::Pac, "Automatic configuration (PAC file)"),
                                        (GlobalProxy::Detect, "Auto-detect (WPAD)"),
                                    ];
                                    let labels: Vec<&str> = modes.iter().map(|m| m.1).collect();
                                    let current =
                                        modes.iter().position(|m| m.0 == p.proxy_mode).unwrap_or(1);
                                    let mut index = current;
                                    let response =
                                        Select::new("http-preferences-proxy", &mut index, &labels)
                                            .width(260.0)
                                            .show(ui);
                                    name(ui, &response, "Proxy mode");
                                    p.proxy_mode = modes[index].0;
                                });
                                match p.proxy_mode {
                                    GlobalProxy::Off => note(ui, "Requests go direct."),
                                    GlobalProxy::System => {
                                        let env = phpide_http::client::Proxy::from_env();
                                        let shown = |v: &Option<String>| {
                                            v.clone().unwrap_or_else(|| "(not set)".into())
                                        };
                                        note(
                                            ui,
                                            &format!(
                                                "HTTP_PROXY: {} · HTTPS_PROXY: {} · NO_PROXY: {}. \
                                                 Without them, the desktop's settings \
                                                 (GNOME: manual, PAC file or WPAD). Local \
                                                 addresses go direct.",
                                                shown(&env.http),
                                                shown(&env.https),
                                                if env.no_proxy.is_empty() {
                                                    "(not set)".to_string()
                                                } else {
                                                    env.no_proxy.join(",")
                                                }
                                            ),
                                        );
                                    }
                                    GlobalProxy::Pac | GlobalProxy::Detect => {
                                        if p.proxy_mode == GlobalProxy::Pac {
                                            dialog.files.poll_pac(ui.ctx(), &mut p.pac_url);
                                            field(ui, "PAC file", |ui| {
                                                TextInput::new(&mut p.pac_url)
                                                    .label("PAC file URL")
                                                    .hint("http://wpad.corp/proxy.pac or a file")
                                                    .id_salt("http-preferences-pac")
                                                    .width(280.0)
                                                    .show(ui);
                                                if Button::new("Browse…")
                                                    .kind(ButtonKind::Secondary)
                                                    .show(ui)
                                                    .clicked()
                                                {
                                                    let current = p.pac_url.clone();
                                                    dialog.files.browse(
                                                        Target::Pac,
                                                        &current,
                                                        None,
                                                    );
                                                }
                                            });
                                        }
                                        text_row(
                                            ui,
                                            "Bypass",
                                            "Proxy bypass list",
                                            &mut p.proxy.bypass,
                                            "localhost, *.internal",
                                            false,
                                            ("http-pac-bypass", id),
                                        );
                                        field(ui, "Local addresses", |ui| {
                                            tick(
                                                ui,
                                                &mut p.bypass_local,
                                                "Local addresses go direct",
                                            );
                                            ui.label("Go direct (localhost, 127.0.0.1, ::1)");
                                        });
                                        note(
                                            ui,
                                            "FindProxyForURL decides each address (DIRECT, \
                                             PROXY, HTTPS, SOCKS, SOCKS5, tried in order). \
                                             WPAD looks for http://wpad.<domain>/wpad.dat.",
                                        );
                                    }
                                    GlobalProxy::Manual => {
                                        proxy_editor(ui, id, &mut p.proxy);
                                        field(ui, "Local addresses", |ui| {
                                            tick(
                                                ui,
                                                &mut p.bypass_local,
                                                "Local addresses go direct",
                                            );
                                            ui.label("Go direct (localhost, 127.0.0.1, ::1)");
                                        });
                                    }
                                }
                                note(
                                    ui,
                                    "Collections inherit this proxy unless their settings \
                                     turn theirs on or off (Collection Settings → Proxy).",
                                );
                            }
                            Section::Certificates => {
                                dialog.files.poll(
                                    ui.ctx(),
                                    Some(&mut p.ca_file),
                                    Some(&mut p.client_certs),
                                    None,
                                );
                                label(ui, "CA certificates");
                                field(ui, "CA file", |ui| {
                                    TextInput::new(&mut p.ca_file)
                                        .label("CA certificate file")
                                        .hint("A PEM file with CA certificates")
                                        .id_salt("http-preferences-ca")
                                        .width(280.0)
                                        .show(ui);
                                    if Button::new("Browse…")
                                        .kind(ButtonKind::Secondary)
                                        .show(ui)
                                        .clicked()
                                    {
                                        let current = p.ca_file.clone();
                                        dialog.files.browse(Target::Ca, &current, None);
                                    }
                                });
                                field(ui, "System CAs", |ui| {
                                    tick(
                                        ui,
                                        &mut p.keep_system_roots,
                                        "Keep the system's CA certificates",
                                    );
                                    ui.label("Keep trusting the system's CA certificates");
                                });
                                note(
                                    ui,
                                    "Servers signed by this CA are trusted (with Verify TLS \
                                     certificates on). Without the system's, only this CA is.",
                                );
                                ui.add_space(space::S4);
                                label(ui, "Client certificates for every collection");
                                certs_editor(ui, id, &mut p.client_certs, &mut dialog.files, None);
                            }
                            Section::Collections => {
                                // Where collections are looked for (L-28).
                                field(ui, "Skip folders", |ui| {
                                    let changed = TextInput::new(&mut dialog.excluded)
                                        .label("Folders not searched for collections")
                                        .hint("vendor, node_modules, target")
                                        .id_salt("http-preferences-excluded")
                                        .width(360.0)
                                        .show(ui)
                                        .changed();
                                    if changed {
                                        p.collections.excluded = dialog
                                            .excluded
                                            .split(',')
                                            .map(|n| n.trim().trim_matches('/').to_string())
                                            .filter(|n| !n.is_empty())
                                            .collect();
                                    }
                                });
                                field(ui, ".gitignore", |ui| {
                                    tick(
                                        ui,
                                        &mut p.collections.gitignore,
                                        "Skip what .gitignore leaves out",
                                    );
                                    ui.label("Skip what .gitignore leaves out (Git projects)");
                                });
                                note(
                                    ui,
                                    "Collections are looked for at any depth of the project \
                                     and of the projects attached to it, hidden folders and \
                                     these aside. A collection inside another's folder is a \
                                     collection of its own. New Collection → Open \
                                     Collection… adds one from anywhere.",
                                );
                            }
                        }
                    });
                if let Some(error) = &dialog.error {
                    let p = crate::design::current(ui.ctx()).palette;
                    ui.colored_label(p.error, error);
                }
            },
            |ui| {
                if Button::primary("Save").show(ui).clicked() {
                    save = true;
                }
                if Button::new("Cancel").show(ui).clicked() {
                    close = true;
                }
            },
        );
    if close || response.dismissed {
        return;
    }
    if save {
        if dialog.prefs.proxy_mode == GlobalProxy::Manual
            && dialog.prefs.proxy.hostname.trim().is_empty()
        {
            dialog.error = Some("Enter the proxy's host (Proxy), or choose another mode".into());
            dialog.section = Section::Proxy;
            app.http.prefs_dialog = Some(dialog);
            return;
        }
        if dialog.prefs.proxy_mode == GlobalProxy::Pac && dialog.prefs.pac_url.trim().is_empty() {
            dialog.error = Some("Enter the PAC file's URL (Proxy), or choose another mode".into());
            dialog.section = Section::Proxy;
            app.http.prefs_dialog = Some(dialog);
            return;
        }
        if dialog.prefs != dialog.original {
            if let Err(e) = save_preferences(&dialog.prefs) {
                dialog.error = Some(e);
                app.http.prefs_dialog = Some(dialog);
                return;
            }
            app.http.spill_after = dialog.prefs.spill_after();
            let rescan = dialog.prefs.collections != app.http.prefs.collections;
            app.http.prefs = dialog.prefs;
            app.http.status = "HTTP Client preferences saved".into();
            if rescan {
                app.http.start_scan();
            }
        }
        return;
    }
    app.http.prefs_dialog = Some(dialog);
}
