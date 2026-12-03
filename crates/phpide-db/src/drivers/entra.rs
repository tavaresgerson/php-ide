//! Microsoft Entra ID (Azure AD) logins for SQL Server (L-33): an access
//! token for Azure SQL (`https://database.windows.net/`), sent in the TDS
//! login. The `authentication` parameter of the URL says how:
//!
//! - `ActiveDirectoryInteractive`: the browser, with the authorization code
//!   grant (PKCE, a local port for the redirect); the user, if any, is the
//!   login hint;
//! - `ActiveDirectoryPassword`: the user and password (accounts without
//!   multi-factor authentication);
//! - `ActiveDirectoryServicePrincipal`: the application (client) id as the
//!   user and its secret as the password, with `tenant`;
//! - `ActiveDirectoryAzCli` and `ActiveDirectoryDefault`: the Azure CLI's
//!   login (`az account get-access-token`);
//! - `ActiveDirectoryAccessToken`: a token, as the password.
//!
//! `tenant` (default `organizations`) and `clientid` (default the Azure
//! CLI's public client, as Microsoft's own libraries do) are URL
//! parameters. Tokens are kept for the IDE's session, renewed with their
//! refresh token, so opening the connection again does not ask again.

use std::collections::HashMap;
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use phpide_core::{Component, ErrorKind, IdeError};
use phpide_http::client::{self, CancelToken, Response, WireRequest};
use phpide_http::model::OAuth2;
use phpide_http::oauth2::{self, Token};

/// Azure SQL, as a resource and as a scope.
const RESOURCE: &str = "https://database.windows.net/";
const SCOPE: &str = "https://database.windows.net//.default";
/// The Azure CLI's public client (Microsoft's developer sign-on client).
pub const PUBLIC_CLIENT: &str = "04b07795-8ddb-461a-bbee-02f9e1bf7b46";
const AUTHORITY: &str = "https://login.microsoftonline.com";

/// How to get the token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Method {
    Interactive,
    Password,
    ServicePrincipal,
    AzCli,
    AccessToken,
}

impl Method {
    /// The method of an `authentication` value (`None`: not Entra ID).
    pub fn parse(value: &str) -> Option<Method> {
        Some(match value.to_ascii_lowercase().as_str() {
            "activedirectoryinteractive" | "entra-interactive" => Method::Interactive,
            "activedirectorypassword" | "entra-password" => Method::Password,
            "activedirectoryserviceprincipal" | "entra-service-principal" => {
                Method::ServicePrincipal
            }
            "activedirectoryazcli" | "activedirectorydefault" | "entra-azcli" => Method::AzCli,
            "activedirectoryaccesstoken" | "entra-token" => Method::AccessToken,
            _ => return None,
        })
    }
}

/// An Entra ID login of a data source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Login {
    pub method: Method,
    pub user: String,
    pub password: String,
    pub tenant: String,
    pub client_id: String,
}

impl Login {
    fn key(&self) -> String {
        format!(
            "{:?}|{}|{}|{}",
            self.method, self.tenant, self.client_id, self.user
        )
    }

    fn config(&self) -> OAuth2 {
        let tenant = if self.tenant.is_empty() {
            "organizations"
        } else {
            &self.tenant
        };
        let scope = match self.method {
            // A refresh token comes with offline_access.
            Method::Interactive | Method::Password => format!("{SCOPE} offline_access"),
            _ => SCOPE.to_string(),
        };
        OAuth2 {
            authorization_url: format!("{AUTHORITY}/{tenant}/oauth2/v2.0/authorize"),
            access_token_url: format!("{AUTHORITY}/{tenant}/oauth2/v2.0/token"),
            client_id: if self.client_id.is_empty() {
                PUBLIC_CLIENT.into()
            } else {
                self.client_id.clone()
            },
            scope,
            username: self.user.clone(),
            password: self.password.clone(),
            pkce: true,
            credentials_placement: "body".into(),
            ..OAuth2::default()
        }
    }
}

fn entra_error(message: impl Into<String>, action: &str) -> IdeError {
    IdeError::new(
        Component::Db,
        "sqlserver.entra",
        ErrorKind::PermissionDenied,
        message.into(),
        action.to_string(),
    )
}

/// Tokens got in this session, by login.
fn tokens() -> &'static Mutex<HashMap<String, Token>> {
    static TOKENS: OnceLock<Mutex<HashMap<String, Token>>> = OnceLock::new();
    TOKENS.get_or_init(Default::default)
}

/// Sends a request to Microsoft's endpoints.
pub fn send(wire: &WireRequest) -> Result<Response, client::Error> {
    let options = client::Options {
        timeout: Some(Duration::from_secs(60)),
        ..client::Options::default()
    };
    client::send(wire, &options, None, &CancelToken::new())
}

/// Opens `url` in the default web browser.
pub fn open_browser(url: &str) -> Result<(), String> {
    let mut tries: Vec<Command> = Vec::new();
    if cfg!(windows) {
        let mut cmd = Command::new("cmd");
        cmd.args(["/C", "start", "", url]);
        tries.push(cmd);
    } else if cfg!(target_os = "macos") {
        let mut cmd = Command::new("open");
        cmd.arg(url);
        tries.push(cmd);
    } else {
        let mut cmd = Command::new("xdg-open");
        cmd.arg(url);
        tries.push(cmd);
        let mut cmd = Command::new("gio");
        cmd.args(["open", url]);
        tries.push(cmd);
    }
    for mut cmd in tries {
        cmd.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        if cmd.spawn().is_ok() {
            return Ok(());
        }
    }
    Err("no web browser found (xdg-open is missing)".into())
}

/// The access token for `login`: kept from before while it lasts, renewed
/// with its refresh token, or got anew (`open` shows the browser, `send`
/// talks to Microsoft).
pub fn token(
    login: &Login,
    send: oauth2::Send,
    open: &dyn Fn(&str) -> Result<(), String>,
) -> Result<String, IdeError> {
    if login.method == Method::AccessToken {
        if login.password.trim().is_empty() {
            return Err(entra_error(
                "ActiveDirectoryAccessToken needs the token as the password",
                "paste the access token in the password field",
            ));
        }
        return Ok(login.password.trim().to_string());
    }
    let key = login.key();
    let kept = tokens()
        .lock()
        .ok()
        .and_then(|tokens| tokens.get(&key).cloned());
    if let Some(token) = &kept {
        if !token.expired() {
            return Ok(token.access_token.clone());
        }
    }
    let config = login.config();
    let renewed = kept
        .as_ref()
        .and_then(|token| token.refresh_token.as_deref())
        .and_then(|refresh| oauth2::refresh(&config, refresh, send).ok());
    let token = match renewed {
        Some(token) => token,
        None => fetch(login, &config, send, open)?,
    };
    if let Ok(mut tokens) = tokens().lock() {
        tokens.insert(key, token.clone());
    }
    Ok(token.access_token)
}

fn fetch(
    login: &Login,
    config: &OAuth2,
    send: oauth2::Send,
    open: &dyn Fn(&str) -> Result<(), String>,
) -> Result<Token, IdeError> {
    let refused = |reason: String| {
        entra_error(
            format!("Microsoft Entra ID refused the login: {reason}"),
            "check the user, password, tenant and that the account may use the database",
        )
    };
    match login.method {
        Method::Password => {
            if login.user.is_empty() {
                return Err(entra_error(
                    "ActiveDirectoryPassword needs the user (name@domain)",
                    "enter the user and password of the account",
                ));
            }
            oauth2::password(config, send).map_err(refused)
        }
        Method::ServicePrincipal => {
            if login.tenant.is_empty() || login.user.is_empty() {
                return Err(entra_error(
                    "ActiveDirectoryServicePrincipal needs the tenant, the application id and its secret",
                    "set tenant= in the URL, the application (client) id as the user and the secret as the password",
                ));
            }
            let config = OAuth2 {
                client_id: login.user.clone(),
                client_secret: login.password.clone(),
                ..config.clone()
            };
            oauth2::client_credentials(&config, send).map_err(refused)
        }
        Method::Interactive => {
            // A free local port for the redirect.
            let port = std::net::TcpListener::bind(("127.0.0.1", 0))
                .and_then(|listener| listener.local_addr())
                .map(|address| address.port())
                .map_err(|error| {
                    entra_error(
                        "cannot listen on a local port for the browser",
                        "check the firewall",
                    )
                    .with_detail(error.to_string())
                })?;
            let config = OAuth2 {
                callback_url: format!("http://localhost:{port}/"),
                ..config.clone()
            };
            let hint = login.user.clone();
            let open_with_hint = |url: &str| {
                let url = if hint.is_empty() {
                    url.to_string()
                } else {
                    let mut with = url::Url::parse(url).map_err(|error| error.to_string())?;
                    with.query_pairs_mut().append_pair("login_hint", &hint);
                    with.to_string()
                };
                open(&url)
            };
            oauth2::authorization_code(&config, &open_with_hint, send, &CancelToken::new())
                .map_err(refused)
        }
        Method::AzCli => az_cli(login),
        Method::AccessToken => unreachable!("handled before"),
    }
}

/// The Azure CLI's token (`az login` first).
fn az_cli(login: &Login) -> Result<Token, IdeError> {
    let program = if cfg!(windows) { "az.cmd" } else { "az" };
    let mut cmd = Command::new(program);
    cmd.args([
        "account",
        "get-access-token",
        "--resource",
        RESOURCE,
        "--output",
        "json",
    ]);
    if !login.tenant.is_empty() {
        cmd.args(["--tenant", &login.tenant]);
    }
    let output = phpide_core::host::on_host(cmd).output().map_err(|error| {
        entra_error(
            "the Azure CLI (az) was not found",
            "install the Azure CLI and run az login, or choose another authentication",
        )
        .with_detail(error.to_string())
    })?;
    if !output.status.success() {
        return Err(entra_error(
            "the Azure CLI gave no token",
            "run az login (with the account that may use the database)",
        )
        .with_detail(String::from_utf8_lossy(&output.stderr).trim().to_string()));
    }
    az_token(&String::from_utf8_lossy(&output.stdout)).ok_or_else(|| {
        entra_error(
            "the Azure CLI answered without a token",
            "update the Azure CLI",
        )
    })
}

/// The token in `az account get-access-token`'s JSON.
fn az_token(json: &str) -> Option<Token> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let access = value["accessToken"].as_str()?.to_string();
    let expires_at = value["expires_on"]
        .as_i64()
        .or_else(|| value["expires_on"].as_str()?.parse().ok())
        .and_then(|seconds| u64::try_from(seconds).ok())
        .map(|seconds| SystemTime::UNIX_EPOCH + Duration::from_secs(seconds));
    Some(Token {
        access_token: access,
        token_type: "Bearer".into(),
        refresh_token: None,
        expires_at,
        scope: SCOPE.into(),
        raw: String::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn answer(body: &str) -> Response {
        Response {
            status: 200,
            body: body.as_bytes().to_vec(),
            ..Response::default()
        }
    }

    fn login(method: Method, user: &str) -> Login {
        Login {
            method,
            user: user.into(),
            password: "pw".into(),
            tenant: String::new(),
            client_id: String::new(),
        }
    }

    #[test]
    fn methods_by_name() {
        assert_eq!(
            Method::parse("ActiveDirectoryInteractive"),
            Some(Method::Interactive)
        );
        assert_eq!(Method::parse("activedirectorydefault"), Some(Method::AzCli));
        assert_eq!(Method::parse("sql"), None);
    }

    #[test]
    fn password_tokens_are_kept_and_renewed() {
        let sent = RefCell::new(Vec::<String>::new());
        let send = |wire: &WireRequest| {
            let body = String::from_utf8_lossy(&wire.body).into_owned();
            sent.borrow_mut().push(format!("{} {body}", wire.url));
            // Expires at once: the next call renews it.
            Ok(answer(
                r#"{"access_token":"t1","refresh_token":"r1","expires_in":0,"token_type":"Bearer"}"#,
            ))
        };
        let no_browser = |_: &str| -> Result<(), String> { panic!("no browser for a password") };
        let mine = login(Method::Password, "ana-password-test@contoso.com");
        assert_eq!(token(&mine, &send, &no_browser).unwrap(), "t1");
        assert_eq!(token(&mine, &send, &no_browser).unwrap(), "t1");
        let sent = sent.borrow();
        assert_eq!(sent.len(), 2);
        assert!(sent[0].starts_with(
            "https://login.microsoftonline.com/organizations/oauth2/v2.0/token grant_type=password"
        ));
        assert!(sent[0].contains("username=ana-password-test%40contoso.com"));
        assert!(sent[0]
            .contains("scope=https%3A%2F%2Fdatabase.windows.net%2F%2F.default+offline_access"));
        assert!(sent[0].contains(&format!("client_id={PUBLIC_CLIENT}")));
        assert!(sent[1].contains("grant_type=refresh_token"), "{}", sent[1]);
        assert!(sent[1].contains("refresh_token=r1"));
    }

    #[test]
    fn a_service_principal_needs_its_tenant() {
        let send = |wire: &WireRequest| {
            assert!(wire.url.contains("/contoso.onmicrosoft.com/"));
            let body = String::from_utf8_lossy(&wire.body).into_owned();
            assert!(body.contains("grant_type=client_credentials"));
            assert!(body.contains("client_id=app-id-sp-test"));
            assert!(body.contains("client_secret=pw"));
            Ok(answer(r#"{"access_token":"sp","expires_in":3600}"#))
        };
        let never = |_: &str| -> Result<(), String> { unreachable!() };
        let mut app = login(Method::ServicePrincipal, "app-id-sp-test");
        assert!(token(&app, &send, &never).is_err(), "no tenant");
        app.tenant = "contoso.onmicrosoft.com".into();
        assert_eq!(token(&app, &send, &never).unwrap(), "sp");
    }

    #[test]
    fn refusals_say_why() {
        let send = |_: &WireRequest| {
            Ok(Response {
                status: 400,
                body:
                    br#"{"error":"invalid_grant","error_description":"AADSTS50126: bad password"}"#
                        .to_vec(),
                ..Response::default()
            })
        };
        let never = |_: &str| -> Result<(), String> { unreachable!() };
        let error = token(
            &login(Method::Password, "bob-refused@contoso.com"),
            &send,
            &never,
        )
        .unwrap_err();
        assert!(error.message.contains("AADSTS50126"), "{error:?}");
    }

    #[test]
    fn the_browser_login_comes_back_with_a_code() {
        let opened = RefCell::new(String::new());
        let open = |url: &str| -> Result<(), String> {
            *opened.borrow_mut() = url.to_string();
            // The browser comes back to the local port.
            let parsed = url::Url::parse(url).unwrap();
            let pairs: HashMap<String, String> = parsed.query_pairs().into_owned().collect();
            let redirect = url::Url::parse(&pairs["redirect_uri"]).unwrap();
            let state = pairs["state"].clone();
            std::thread::spawn(move || {
                use std::io::{Read, Write};
                let mut stream =
                    std::net::TcpStream::connect(("127.0.0.1", redirect.port().unwrap())).unwrap();
                stream
                    .write_all(
                        format!(
                            "GET /?code=c0de&state={state} HTTP/1.1\r\nHost: localhost\r\n\r\n"
                        )
                        .as_bytes(),
                    )
                    .unwrap();
                let mut page = String::new();
                let _ = stream.read_to_string(&mut page);
            });
            Ok(())
        };
        let send = |wire: &WireRequest| {
            let body = String::from_utf8_lossy(&wire.body).into_owned();
            assert!(body.contains("grant_type=authorization_code"), "{body}");
            assert!(body.contains("code=c0de"));
            assert!(body.contains("code_verifier="));
            Ok(answer(r#"{"access_token":"browser","expires_in":3600}"#))
        };
        let mine = login(Method::Interactive, "carla-browser@contoso.com");
        assert_eq!(token(&mine, &send, &open).unwrap(), "browser");
        let url = opened.borrow();
        assert!(url
            .starts_with("https://login.microsoftonline.com/organizations/oauth2/v2.0/authorize?"));
        assert!(url.contains("code_challenge_method=S256"));
        assert!(url.contains("login_hint=carla-browser%40contoso.com"));
        assert!(url.contains("redirect_uri=http%3A%2F%2Flocalhost%3A"));
        // Kept: no browser the second time.
        let never = |_: &str| -> Result<(), String> { panic!("asked again") };
        assert_eq!(token(&mine, &send, &never).unwrap(), "browser");
    }

    #[test]
    fn a_pasted_token_and_the_azure_cli_answer() {
        let never_send = |_: &WireRequest| -> Result<Response, client::Error> { unreachable!() };
        let never = |_: &str| -> Result<(), String> { unreachable!() };
        let mut pasted = login(Method::AccessToken, "");
        pasted.password = " eyJ0 ".into();
        assert_eq!(token(&pasted, &never_send, &never).unwrap(), "eyJ0");
        let az = az_token(
            r#"{"accessToken":"az-token","expiresOn":"2030-01-01 00:00:00.000000","expires_on":1893456000,"tokenType":"Bearer"}"#,
        )
        .unwrap();
        assert_eq!(az.access_token, "az-token");
        assert!(!az.expired());
    }
}
