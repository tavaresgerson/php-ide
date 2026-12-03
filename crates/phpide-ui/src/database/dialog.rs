//! Data source dialog: driver, connection fields and the URL kept in step,
//! TLS, SSH tunnel, color and read-only; Test Connection runs in the
//! background. The password is saved next to the user, in the project's
//! `.phpide/datasources.local.json` (this machine only, out of Git).

use eframe::egui;
use phpide_db::datasource::{DataSource, SourceColor, SshSettings, TlsMode};
use phpide_db::env_detect::Detected;
use phpide_db::DriverKind;

use super::PasswordChange;
use crate::design::components::{Button, ButtonKind, Checkbox, Dialog, Select, Spinner, TextInput};
use crate::design::tokens::{space, typography};
use crate::PhpIdeApp;

const DRIVERS: [DriverKind; 8] = [
    DriverKind::PostgreSql,
    DriverKind::MySql,
    DriverKind::SqlServer,
    DriverKind::Oracle,
    DriverKind::ClickHouse,
    DriverKind::Sqlite,
    DriverKind::Redis,
    DriverKind::MongoDb,
];
/// Oracle's connection roles (`privilege=` in the URL).
/// Oracle: where the Instant Client is, or a button that downloads it
/// (L-38).
fn oracle_client(ui: &mut egui::Ui, dialog: &mut SourceDialog) {
    use phpide_db::drivers::{oracle, oracle_client};
    if let Some(download) = &dialog.oracle_download {
        match download.try_recv() {
            Ok(Ok(folder)) => {
                dialog.oracle_client = Some(Some(folder));
                dialog.oracle_download = None;
                dialog.oracle_error = None;
            }
            Ok(Err(error)) => {
                dialog.oracle_download = None;
                dialog.oracle_error = Some(error);
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(200));
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => dialog.oracle_download = None,
        }
    }
    let found = dialog
        .oracle_client
        .get_or_insert_with(oracle::client_folder)
        .clone();
    let p = crate::design::current(ui.ctx()).palette;
    field(ui, "Client", |ui| {
        ui.horizontal_wrapped(|ui| match &found {
            Some(folder) => {
                ui.label(
                    egui::RichText::new(format!("Instant Client: {}", folder.display()))
                        .size(typography::SMALL)
                        .color(p.text_secondary),
                );
            }
            None if dialog.oracle_download.is_some() => {
                let _ = Spinner::show(ui, 14.0);
                ui.label(
                    egui::RichText::new(
                        "Downloading Instant Client Basic Light from download.oracle.com…",
                    )
                    .size(typography::SMALL)
                    .color(p.text_secondary),
                );
            }
            None => {
                ui.label(
                    egui::RichText::new("Oracle Instant Client not found")
                        .size(typography::SMALL)
                        .color(p.warning),
                );
                if oracle_client::download_url().is_some()
                    && Button::new("Download Instant Client")
                        .kind(ButtonKind::Secondary)
                        .show(ui)
                        .on_hover_text(
                            "Oracle's Instant Client Basic Light, under Oracle's license, \
                                 into the IDE's data folder",
                        )
                        .clicked()
                {
                    let (sender, receiver) = std::sync::mpsc::channel();
                    let _ = std::thread::Builder::new()
                        .name("oracle-client-download".into())
                        .spawn(move || {
                            let result = oracle_client::download()
                                .map_err(|error| format!("{}: {}", error.message, error.action));
                            let _ = sender.send(result);
                        });
                    dialog.oracle_download = Some(receiver);
                    dialog.oracle_error = None;
                }
            }
        });
    });
    if let Some(error) = &dialog.oracle_error {
        field(ui, "", |ui| {
            ui.label(
                egui::RichText::new(error)
                    .size(typography::SMALL)
                    .color(p.error),
            );
        });
    }
}

/// SQL Server logins (L-33): the `authentication` value of each, and
/// its label. Windows logins only in the IDE on Windows.
const SQLSERVER_LOGINS: &[(&str, &str)] = &[
    ("", "SQL Server login"),
    ("ActiveDirectoryInteractive", "Microsoft Entra ID (browser)"),
    ("ActiveDirectoryPassword", "Microsoft Entra ID (password)"),
    (
        "ActiveDirectoryServicePrincipal",
        "Microsoft Entra ID (service principal)",
    ),
    ("ActiveDirectoryAzCli", "Microsoft Entra ID (Azure CLI)"),
    (
        "ActiveDirectoryAccessToken",
        "Microsoft Entra ID (access token)",
    ),
    #[cfg(windows)]
    ("integrated", "Windows (the user logged in)"),
    #[cfg(windows)]
    ("windows", "Windows (DOMAIN\\user and password)"),
];

/// The SQL Server login: how, and the Entra ID tenant.
fn sqlserver_login(ui: &mut egui::Ui, dialog: &mut SourceDialog, changed: &mut bool) {
    let current = dialog
        .source
        .options
        .get("authentication")
        .cloned()
        .unwrap_or_default();
    let mut index = SQLSERVER_LOGINS
        .iter()
        .position(|(value, _)| value.eq_ignore_ascii_case(&current))
        .unwrap_or(0);
    field(ui, "Authentication", |ui| {
        let labels: Vec<&str> = SQLSERVER_LOGINS.iter().map(|(_, label)| *label).collect();
        if Select::new(("db-dialog", "authentication"), &mut index, &labels)
            .width(280.0)
            .show(ui)
            .changed()
        {
            let value = SQLSERVER_LOGINS[index].0;
            if value.is_empty() {
                dialog.source.options.remove("authentication");
            } else {
                dialog
                    .source
                    .options
                    .insert("authentication".into(), value.into());
            }
            *changed = true;
        }
    });
    let value = SQLSERVER_LOGINS[index].0;
    if value.starts_with("ActiveDirectory") && value != "ActiveDirectoryAccessToken" {
        field(ui, "Tenant", |ui| {
            let mut tenant = dialog
                .source
                .options
                .get("tenant")
                .cloned()
                .unwrap_or_default();
            let hint = if value == "ActiveDirectoryServicePrincipal" {
                "contoso.onmicrosoft.com or the tenant id (required)"
            } else {
                "organizations (optional)"
            };
            let response = TextInput::new(&mut tenant)
                .label("Tenant")
                .hint(hint)
                .id_salt(("db-dialog", "tenant"))
                .show(ui);
            if response.changed() {
                if tenant.trim().is_empty() {
                    dialog.source.options.remove("tenant");
                } else {
                    dialog.source.options.insert("tenant".into(), tenant);
                }
                *changed = true;
            }
        });
        let note = match value {
            "ActiveDirectoryInteractive" => {
                "The browser opens to sign in; the user (optional) is suggested there."
            }
            "ActiveDirectoryServicePrincipal" => {
                "User: the application (client) id; password: its secret."
            }
            "ActiveDirectoryAzCli" => "Uses the Azure CLI's login (run az login first).",
            _ => {
                "User name@domain and password, of an account without multi-factor authentication."
            }
        };
        field(ui, "", |ui| {
            ui.label(
                egui::RichText::new(note)
                    .size(crate::design::tokens::typography::SMALL)
                    .color(crate::design::current(ui.ctx()).palette.text_muted),
            );
        });
    } else if value == "ActiveDirectoryAccessToken" {
        field(ui, "", |ui| {
            ui.label(
                egui::RichText::new("Paste the access token in the password field.")
                    .size(crate::design::tokens::typography::SMALL)
                    .color(crate::design::current(ui.ctx()).palette.text_muted),
            );
        });
    }
}

const ORACLE_ROLES: [&str; 8] = [
    "Normal",
    "SYSDBA",
    "SYSOPER",
    "SYSASM",
    "SYSBACKUP",
    "SYSDG",
    "SYSKM",
    "SYSRAC",
];
const LABEL_WIDTH: f32 = 112.0;

pub(crate) struct SourceDialog {
    /// Editing a saved data source (else it is new).
    editing: bool,
    pub(crate) source: DataSource,
    pub(crate) password: String,
    /// The password field was edited.
    password_touched: bool,
    pub(crate) url: String,
    url_error: Option<String>,
    port: String,
    ssh: bool,
    ssh_settings: SshSettings,
    ssh_port: String,
    test: Option<u64>,
    error: Option<String>,
    /// `.env (Laravel)` when the settings came from the project.
    origin: Option<String>,
    /// Oracle: the Instant Client found (`None`: not looked for yet).
    oracle_client: Option<Option<std::path::PathBuf>>,
    /// Oracle: the Instant Client download running (L-38).
    oracle_download: Option<std::sync::mpsc::Receiver<Result<std::path::PathBuf, String>>>,
    oracle_error: Option<String>,
}

impl SourceDialog {
    fn from_source(source: DataSource, editing: bool) -> Self {
        let ssh_settings = source.ssh.clone().unwrap_or_default();
        SourceDialog {
            editing,
            password: String::new(),
            password_touched: false,
            url: String::new(),
            url_error: None,
            port: source.port.map(|port| port.to_string()).unwrap_or_default(),
            ssh: source.ssh.is_some(),
            ssh_port: ssh_settings
                .port
                .map(|port| port.to_string())
                .unwrap_or_default(),
            ssh_settings,
            test: None,
            error: None,
            origin: None,
            oracle_client: None,
            oracle_download: None,
            oracle_error: None,
            source,
        }
    }

    pub fn new_source(driver: DriverKind) -> Self {
        let mut source = DataSource::new("", driver);
        if driver == DriverKind::Sqlite {
            source.database = "database/database.sqlite".into();
        }
        Self::from_source(source, false)
    }

    pub fn from_detected(detected: Detected) -> Self {
        let mut dialog = Self::from_source(detected.source, false);
        if let Some(password) = detected.password {
            dialog.password = password;
            dialog.password_touched = true;
        }
        dialog.origin = Some(detected.origin);
        dialog
    }

    pub fn edit(source: DataSource) -> Self {
        Self::from_source(source, true)
    }

    pub fn duplicate(source: DataSource) -> Self {
        let mut copy = source.clone();
        copy.id = DataSource::new("", source.driver).id;
        copy.name = format!("{} (copy)", source.name);
        Self::from_source(copy, false)
    }

    fn password_change(&self) -> PasswordChange {
        match (self.password_touched, self.password.is_empty()) {
            (false, _) => PasswordChange::Keep,
            (true, true) if self.editing => PasswordChange::Clear,
            (true, true) => PasswordChange::Keep,
            (true, false) => PasswordChange::Set(self.password.clone()),
        }
    }

    /// The password to test with: the typed one, or `None` for the saved one.
    fn typed_password(&self) -> Option<String> {
        self.password_touched.then(|| self.password.clone())
    }

    /// Fields → source (port, SSH), then the URL.
    fn sync_from_fields(&mut self, root: &std::path::Path) {
        self.source.port = self.port.trim().parse().ok();
        self.ssh_settings.port = self.ssh_port.trim().parse().ok();
        self.source.ssh = self.ssh.then(|| self.ssh_settings.clone());
        self.url = self.source.url(root);
        self.url_error = None;
    }

    /// URL → fields.
    fn sync_from_url(&mut self, root: &std::path::Path) {
        match self.source.apply_url(&self.url, root) {
            Ok(password) => {
                if let Some(password) = password {
                    self.password = password;
                    self.password_touched = true;
                }
                self.port = self
                    .source
                    .port
                    .map(|port| port.to_string())
                    .unwrap_or_default();
                self.ssh = self.source.ssh.is_some();
                if let Some(ssh) = &self.source.ssh {
                    self.ssh_settings = ssh.clone();
                    self.ssh_port = ssh.port.map(|port| port.to_string()).unwrap_or_default();
                }
                self.url_error = None;
            }
            Err(error) => self.url_error = Some(error.message),
        }
    }
}

enum Outcome {
    Save,
    Cancel,
    Test,
}

fn field(ui: &mut egui::Ui, label: &str, body: impl FnOnce(&mut egui::Ui)) {
    let p = crate::design::current(ui.ctx()).palette;
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(
            egui::vec2(
                LABEL_WIDTH,
                crate::design::current(ui.ctx()).metrics.control,
            ),
            egui::Sense::hover(),
        );
        ui.painter().text(
            rect.left_center(),
            egui::Align2::LEFT_CENTER,
            label,
            egui::FontId::proportional(typography::LABEL),
            p.text_secondary,
        );
        body(ui);
    });
    ui.add_space(space::S2);
}

fn section(ui: &mut egui::Ui, title: &str) {
    let p = crate::design::current(ui.ctx()).palette;
    ui.add_space(space::S4);
    ui.label(
        egui::RichText::new(title)
            .size(typography::SMALL)
            .strong()
            .color(p.text_secondary),
    );
    ui.add_space(space::S2);
}

/// Text field filling the row; `changed` records edits.
fn text(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut String,
    hint: &str,
    salt: &str,
    changed: &mut bool,
) {
    let response = TextInput::new(value)
        .label(label)
        .hint(hint)
        .id_salt(("db-dialog", salt))
        .show(ui);
    *changed |= response.changed();
}

fn body(
    dialog: &mut SourceDialog,
    ui: &mut egui::Ui,
    root: &std::path::Path,
    db: &super::DatabaseState,
) {
    let p = crate::design::current(ui.ctx()).palette;
    if dialog.url.is_empty() && dialog.url_error.is_none() {
        dialog.sync_from_fields(root);
    }
    if let Some(origin) = &dialog.origin {
        ui.label(
            egui::RichText::new(format!(
                "Settings read from {origin}. Review them and save."
            ))
            .color(p.text_secondary),
        );
        ui.add_space(space::S3);
    }
    let mut changed = false;
    field(ui, "Name", |ui| {
        let hint = dialog.source.target();
        let response = TextInput::new(&mut dialog.source.name)
            .hint(if hint.is_empty() {
                "Name".to_string()
            } else {
                hint
            })
            .label("Name")
            .id_salt(("db-dialog", "name"))
            .show(ui);
        if dialog.source.name.is_empty() && response.lost_focus() {
            dialog.source.name = dialog.source.target();
        }
    });
    field(ui, "Driver", |ui| {
        let labels: Vec<&str> = DRIVERS.iter().map(|driver| driver.label()).collect();
        let mut index = DRIVERS
            .iter()
            .position(|driver| *driver == dialog.source.driver)
            .unwrap_or(0);
        if Select::new(("db-dialog", "driver"), &mut index, &labels)
            .width(200.0)
            .show(ui)
            .changed()
        {
            let driver = DRIVERS[index];
            if driver.is_network() && dialog.source.host.is_empty() {
                dialog.source.host = "localhost".into();
            }
            if !driver.is_network() && dialog.source.database.is_empty() {
                dialog.source.database = "database/database.sqlite".into();
            }
            dialog.source.driver = driver;
            dialog.port.clear();
            changed = true;
        }
    });
    if dialog.source.driver.is_network() {
        field(ui, "Host", |ui| {
            let width = ui.available_width() - 120.0;
            let response = TextInput::new(&mut dialog.source.host)
                .hint("localhost")
                .label("Host")
                .id_salt(("db-dialog", "host"))
                .width(width)
                .show(ui);
            changed |= response.changed();
            ui.add_space(space::S3);
            ui.label(egui::RichText::new("Port").color(p.text_secondary));
            let default = DataSource::default_port(dialog.source.driver)
                .map(|port| port.to_string())
                .unwrap_or_default();
            let invalid =
                !dialog.port.trim().is_empty() && dialog.port.trim().parse::<u16>().is_err();
            let response = TextInput::new(&mut dialog.port)
                .hint(default)
                .label("Port")
                .id_salt(("db-dialog", "port"))
                .invalid(invalid)
                .show(ui);
            changed |= response.changed();
        });
        let (database_label, database_hint) = match dialog.source.driver {
            DriverKind::Redis => ("Database", "0"),
            DriverKind::MongoDb => ("Database", "admin"),
            DriverKind::SqlServer => ("Database", "master"),
            // Easy Connect's service name (the PDB).
            DriverKind::Oracle => ("Service", "FREEPDB1"),
            DriverKind::ClickHouse => ("Database", "default"),
            _ => ("Database", ""),
        };
        field(ui, database_label, |ui| {
            text(
                ui,
                "File",
                &mut dialog.source.database,
                database_hint,
                "database",
                &mut changed,
            )
        });
        match dialog.source.driver {
            DriverKind::SqlServer => {
                sqlserver_login(ui, dialog, &mut changed);
                field(ui, "Instance", |ui| {
                    let mut instance = dialog
                        .source
                        .options
                        .get("instance")
                        .cloned()
                        .unwrap_or_default();
                    let response = TextInput::new(&mut instance)
                        .label("Instance")
                        .hint("Named instance (optional)")
                        .id_salt(("db-dialog", "instance"))
                        .show(ui);
                    if response.changed() {
                        if instance.trim().is_empty() {
                            dialog.source.options.remove("instance");
                        } else {
                            dialog.source.options.insert("instance".into(), instance);
                        }
                        changed = true;
                    }
                })
            }
            DriverKind::Oracle => {
                oracle_client(ui, dialog);
                field(ui, "Role", |ui| {
                    let current = dialog
                        .source
                        .options
                        .get("privilege")
                        .map(|role| role.to_ascii_uppercase());
                    let mut index = current
                        .and_then(|role| ORACLE_ROLES.iter().position(|known| *known == role))
                        .unwrap_or(0);
                    if Select::new(("db-dialog", "privilege"), &mut index, &ORACLE_ROLES)
                        .width(140.0)
                        .show(ui)
                        .changed()
                    {
                        if index == 0 {
                            dialog.source.options.remove("privilege");
                        } else {
                            dialog.source.options.insert(
                                "privilege".into(),
                                ORACLE_ROLES[index].to_ascii_lowercase(),
                            );
                        }
                        changed = true;
                    }
                })
            }
            _ => {}
        }
        field(ui, "User", |ui| {
            text(
                ui,
                "User",
                &mut dialog.source.user,
                "",
                "user",
                &mut changed,
            )
        });
        field(ui, "Password", |ui| {
            let hint = if dialog.editing && !dialog.password_touched {
                "Saved — type to replace"
            } else {
                "Saved in .phpide/datasources.local.json"
            };
            let response = TextInput::new(&mut dialog.password)
                .hint(hint)
                .password(true)
                .label("Password")
                .id_salt(("db-dialog", "password"))
                .show(ui);
            if response.changed() {
                dialog.password_touched = true;
            }
        });
    } else {
        field(ui, "File", |ui| {
            text(
                ui,
                "File",
                &mut dialog.source.database,
                "database/database.sqlite",
                "file",
                &mut changed,
            )
        });
    }
    field(ui, "URL", |ui| {
        let response = TextInput::new(&mut dialog.url)
            .label("URL")
            .id_salt(("db-dialog", "url"))
            .invalid(dialog.url_error.is_some())
            .show(ui);
        if response.changed() {
            dialog.sync_from_url(root);
        }
        // Once left, the URL is written again from the fields: a password
        // typed in it moves to the password field and leaves the URL.
        if response.lost_focus() && dialog.url_error.is_none() {
            dialog.url = dialog.source.url(root);
        }
    });
    if let Some(error) = &dialog.url_error {
        ui.horizontal(|ui| {
            ui.add_space(LABEL_WIDTH + space::S3);
            ui.label(
                egui::RichText::new(error)
                    .size(typography::SMALL)
                    .color(p.error),
            );
        });
    }
    field(ui, "Color", |ui| {
        let mut labels = vec!["None"];
        labels.extend(SourceColor::ALL.iter().map(|color| color.label()));
        let theme = crate::design::current(ui.ctx());
        let mut swatches = vec![None];
        swatches.extend(
            SourceColor::ALL
                .iter()
                .map(|color| Some(super::explorer::source_color(&theme, *color))),
        );
        let mut index = dialog
            .source
            .color
            .and_then(|color| SourceColor::ALL.iter().position(|c| *c == color))
            .map_or(0, |index| index + 1);
        if Select::new(("db-dialog", "color"), &mut index, &labels)
            .swatches(&swatches)
            .width(140.0)
            .show(ui)
            .changed()
        {
            dialog.source.color = index.checked_sub(1).map(|index| SourceColor::ALL[index]);
        }
        ui.add_space(space::S5);
        Checkbox::new(&mut dialog.source.read_only, "Read-only").show(ui);
    });

    if dialog.source.driver.is_network() {
        section(ui, "SSL / TLS");
        field(ui, "Mode", |ui| {
            let labels: Vec<&str> = TlsMode::ALL.iter().map(|mode| mode.label()).collect();
            let mut index = TlsMode::ALL
                .iter()
                .position(|mode| *mode == dialog.source.tls.mode)
                .unwrap_or(1);
            if Select::new(("db-dialog", "tls"), &mut index, &labels)
                .width(220.0)
                .show(ui)
                .changed()
            {
                dialog.source.tls.mode = TlsMode::ALL[index];
                changed = true;
            }
        });
        // Oracle's certificates are in a wallet folder.
        let oracle = dialog.source.driver == DriverKind::Oracle;
        for (label, value, salt) in [
            ("CA file", &mut dialog.source.tls.ca, "ca"),
            ("Client certificate", &mut dialog.source.tls.cert, "cert"),
            ("Client key", &mut dialog.source.tls.key, "key"),
        ] {
            if oracle && salt != "ca" {
                continue;
            }
            let (label, hint) = if oracle {
                ("Wallet", "Oracle wallet folder (optional)")
            } else {
                (label, "PEM file (optional)")
            };
            field(ui, label, |ui| {
                let mut path = value.clone().unwrap_or_default();
                let response = TextInput::new(&mut path)
                    .label(label)
                    .hint(hint)
                    .id_salt(("db-dialog", salt))
                    .show(ui);
                if response.changed() {
                    *value = (!path.trim().is_empty()).then_some(path);
                    changed = true;
                }
            });
        }
        // An encrypted client key (PKCS#8 or OpenSSL's traditional form):
        // its password stays in the local file, next to the user's.
        if !oracle && dialog.source.tls.key.is_some() {
            field(ui, "Key password", |ui| {
                let mut password = dialog.source.tls.key_password.clone().unwrap_or_default();
                let response = TextInput::new(&mut password)
                    .label("Key password")
                    .hint("Only for an encrypted key")
                    .password(true)
                    .id_salt(("db-dialog", "key-password"))
                    .show(ui);
                if response.changed() {
                    dialog.source.tls.key_password = (!password.is_empty()).then_some(password);
                    changed = true;
                }
            });
        }

        section(ui, "SSH tunnel");
        ui.horizontal(|ui| {
            ui.add_space(LABEL_WIDTH + space::S3);
            if Checkbox::new(&mut dialog.ssh, "Connect through an SSH tunnel")
                .show(ui)
                .changed()
            {
                changed = true;
            }
        });
        ui.add_space(space::S2);
        if dialog.ssh {
            field(ui, "SSH host", |ui| {
                let width = ui.available_width() - 120.0;
                let response = TextInput::new(&mut dialog.ssh_settings.host)
                    .hint("Host or ~/.ssh/config alias")
                    .label("SSH host")
                    .id_salt(("db-dialog", "ssh-host"))
                    .width(width)
                    .show(ui);
                changed |= response.changed();
                ui.add_space(space::S3);
                ui.label(egui::RichText::new("Port").color(p.text_secondary));
                text(
                    ui,
                    "SSH port",
                    &mut dialog.ssh_port,
                    "22",
                    "ssh-port",
                    &mut changed,
                );
            });
            for (label, value, salt, hint) in [
                (
                    "SSH user",
                    &mut dialog.ssh_settings.user,
                    "ssh-user",
                    "From ~/.ssh/config",
                ),
                (
                    "Private key",
                    &mut dialog.ssh_settings.key,
                    "ssh-key",
                    "Agent or ~/.ssh/config",
                ),
            ] {
                field(ui, label, |ui| {
                    let mut current = value.clone().unwrap_or_default();
                    let response = TextInput::new(&mut current)
                        .label(label)
                        .hint(hint)
                        .id_salt(("db-dialog", salt))
                        .show(ui);
                    if response.changed() {
                        *value = (!current.trim().is_empty()).then_some(current);
                        changed = true;
                    }
                });
            }
        }
    }
    if changed {
        dialog.sync_from_fields(root);
    }

    // Test Connection result.
    if let Some(test) = dialog.test {
        ui.add_space(space::S4);
        ui.horizontal_wrapped(|ui| match db.test_result(test) {
            None => {
                let _ = Spinner::show(ui, 14.0);
                ui.label(egui::RichText::new("Testing the connection…").color(p.text_secondary));
            }
            Some(Ok(version)) => {
                ui.label(egui::RichText::new(format!("Connected: {version}")).color(p.success));
            }
            Some(Err(error)) => {
                ui.label(egui::RichText::new(error).color(p.error));
            }
        });
    }
    if let Some(error) = &dialog.error {
        ui.add_space(space::S3);
        ui.label(egui::RichText::new(error).color(p.error));
    }
}

pub(crate) fn show(app: &mut PhpIdeApp, ctx: &egui::Context) {
    let Some(mut dialog) = app.db.dialog.take() else {
        return;
    };
    let root = app.db.root().to_path_buf();
    let title = match (dialog.editing, dialog.source.driver) {
        (true, _) => format!("Data Source — {}", dialog.source.name),
        (false, driver) => format!("New {} Data Source", driver.label()),
    };
    let mut outcome = None;
    let testing = dialog
        .test
        .is_some_and(|test| app.db.test_result(test).is_none());
    let response = Dialog::new("db-source-dialog", title).width(560.0).show(
        ctx,
        |ui| {
            egui::ScrollArea::vertical()
                .max_height((ctx.content_rect().height() - 220.0).max(240.0))
                .show(ui, |ui| body(&mut dialog, ui, &root, &app.db));
        },
        |ui| {
            if Button::primary("Save").show(ui).clicked() {
                outcome = Some(Outcome::Save);
            }
            if Button::new("Cancel").show(ui).clicked() {
                outcome = Some(Outcome::Cancel);
            }
            if Button::new("Test Connection")
                .kind(ButtonKind::Secondary)
                .enabled(!testing)
                .show(ui)
                .clicked()
            {
                outcome = Some(Outcome::Test);
            }
        },
    );
    if response.dismissed {
        outcome = Some(Outcome::Cancel);
    }
    match outcome {
        Some(Outcome::Cancel) => {}
        Some(Outcome::Test) => {
            dialog.sync_from_fields(&root);
            let typed = dialog.typed_password();
            dialog.test = Some(app.db.start_test(dialog.source.clone(), typed));
            app.db.dialog = Some(dialog);
        }
        Some(Outcome::Save) => {
            dialog.sync_from_fields(&root);
            if dialog.source.name.trim().is_empty() {
                dialog.source.name = dialog.source.target();
            }
            let id = dialog.source.id.clone();
            match app
                .db
                .save_source(dialog.source.clone(), dialog.password_change())
            {
                Ok(()) => {
                    let node = super::explorer::Node::Source(id);
                    app.db.tree.selected = Some(node);
                }
                Err(error) => {
                    dialog.error = Some(error);
                    app.db.dialog = Some(dialog);
                }
            }
        }
        None => app.db.dialog = Some(dialog),
    }
}
