//! OAuth 2 (19.3): client credentials, password, authorization code (with
//! PKCE, the browser and a local port for the redirect) and refresh, with
//! Bruno's fields; and the token put on the request.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::{Duration, Instant, SystemTime};

use url::Url;

use crate::client::{self, CancelToken, Response, WireRequest};
use crate::model::OAuth2;
use crate::prepare::basic_auth;

/// A token from the token endpoint.
#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub access_token: String,
    pub token_type: String,
    pub refresh_token: Option<String>,
    pub expires_at: Option<SystemTime>,
    pub scope: String,
    /// The endpoint's answer, as it came.
    pub raw: String,
}

impl Token {
    /// Expired, or about to (30 s).
    pub fn expired(&self) -> bool {
        self.expires_at
            .is_some_and(|at| at <= SystemTime::now() + Duration::from_secs(30))
    }
}

/// Sends a request (the transport, or a stand-in in tests).
pub type Send<'a> = &'a dyn Fn(&WireRequest) -> Result<Response, client::Error>;

/// A label for the grant (`client_credentials` → "Client Credentials").
pub fn grant_label(grant: &str) -> &'static str {
    match grant {
        "client_credentials" => "Client Credentials",
        "password" => "Password Credentials",
        "authorization_code" => "Authorization Code",
        "implicit" => "Implicit",
        _ => "Unknown",
    }
}

/// The key a token is cached under: one per endpoint, client, grant and
/// scope.
pub fn cache_key(collection: &std::path::Path, cfg: &OAuth2) -> String {
    format!(
        "{}|{}|{}|{}|{}|{}",
        collection.display(),
        cfg.grant_type,
        cfg.access_token_url,
        cfg.client_id,
        cfg.scope,
        cfg.username
    )
}

fn token_request(cfg: &OAuth2, fields: &[(&str, &str)]) -> Result<WireRequest, String> {
    let url = if cfg.access_token_url.trim().is_empty() {
        return Err("Enter the access token URL".into());
    } else {
        cfg.access_token_url.trim()
    };
    let mut wire = WireRequest::new("POST", url);
    let mut form = url::form_urlencoded::Serializer::new(String::new());
    for (name, value) in fields {
        form.append_pair(name, value);
    }
    if !cfg.scope.trim().is_empty() {
        form.append_pair("scope", cfg.scope.trim());
    }
    if cfg.credentials_placement == "basic_auth_header" {
        wire.set_header(
            "Authorization",
            basic_auth(&cfg.client_id, &cfg.client_secret),
        );
    } else {
        form.append_pair("client_id", &cfg.client_id);
        if !cfg.client_secret.is_empty() {
            form.append_pair("client_secret", &cfg.client_secret);
        }
    }
    wire.body = form.finish().into_bytes();
    wire.set_header("Content-Type", "application/x-www-form-urlencoded");
    wire.set_header("Accept", "application/json");
    Ok(wire)
}

/// A token from the endpoint's answer (JSON, or a form as GitHub sends).
pub fn parse_token(response: &Response) -> Result<Token, String> {
    let text = String::from_utf8_lossy(&response.body).into_owned();
    let fields: Vec<(String, String)> = match serde_json::from_str::<serde_json::Value>(&text) {
        Ok(serde_json::Value::Object(map)) => map
            .into_iter()
            .map(|(k, v)| {
                let v = match v {
                    serde_json::Value::String(s) => s,
                    other => other.to_string(),
                };
                (k, v)
            })
            .collect(),
        _ => url::form_urlencoded::parse(text.as_bytes())
            .into_owned()
            .collect(),
    };
    let field = |name: &str| {
        fields
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
    };
    if !(200..300).contains(&response.status) || field("access_token").is_none() {
        let reason = field("error_description")
            .or_else(|| field("error"))
            .unwrap_or_else(|| text.chars().take(200).collect());
        return Err(format!(
            "The token endpoint answered {}: {reason}",
            response.status
        ));
    }
    Ok(Token {
        access_token: field("access_token").unwrap_or_default(),
        token_type: field("token_type").unwrap_or_else(|| "Bearer".into()),
        refresh_token: field("refresh_token").filter(|t| !t.is_empty()),
        expires_at: field("expires_in")
            .and_then(|s| s.parse::<u64>().ok())
            .map(|s| SystemTime::now() + Duration::from_secs(s)),
        scope: field("scope").unwrap_or_default(),
        raw: text,
    })
}

fn request_token(wire: WireRequest, send: Send) -> Result<Token, String> {
    let response = send(&wire).map_err(|e| format!("Token request to {}: {e}", wire.url))?;
    parse_token(&response)
}

pub fn client_credentials(cfg: &OAuth2, send: Send) -> Result<Token, String> {
    request_token(
        token_request(cfg, &[("grant_type", "client_credentials")])?,
        send,
    )
}

pub fn password(cfg: &OAuth2, send: Send) -> Result<Token, String> {
    request_token(
        token_request(
            cfg,
            &[
                ("grant_type", "password"),
                ("username", &cfg.username),
                ("password", &cfg.password),
            ],
        )?,
        send,
    )
}

pub fn refresh(cfg: &OAuth2, refresh_token: &str, send: Send) -> Result<Token, String> {
    let mut cfg = cfg.clone();
    if !cfg.refresh_token_url.trim().is_empty() {
        cfg.access_token_url = cfg.refresh_token_url.clone();
    }
    request_token(
        token_request(
            &cfg,
            &[
                ("grant_type", "refresh_token"),
                ("refresh_token", refresh_token),
            ],
        )?,
        send,
    )
}

/// A PKCE verifier and its S256 challenge.
#[derive(Debug, Clone, PartialEq)]
pub struct Pkce {
    pub verifier: String,
    pub challenge: String,
}

pub fn pkce() -> Pkce {
    use base64::Engine;
    use sha2::Digest;
    let verifier = crate::vars::random_string(64, true);
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(sha2::Sha256::digest(verifier.as_bytes()));
    Pkce {
        verifier,
        challenge,
    }
}

/// The browser's address for the authorization code grant.
pub fn authorization_url(
    cfg: &OAuth2,
    redirect_uri: &str,
    state: &str,
    pkce: Option<&Pkce>,
) -> Result<String, String> {
    let mut url = Url::parse(cfg.authorization_url.trim())
        .map_err(|e| format!("Invalid authorization URL: {e}"))?;
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("response_type", "code");
        q.append_pair("client_id", &cfg.client_id);
        q.append_pair("redirect_uri", redirect_uri);
        if !cfg.scope.trim().is_empty() {
            q.append_pair("scope", cfg.scope.trim());
        }
        q.append_pair("state", state);
        if let Some(p) = pkce {
            q.append_pair("code_challenge", &p.challenge);
            q.append_pair("code_challenge_method", "S256");
        }
    }
    Ok(url.to_string())
}

pub fn exchange_code(
    cfg: &OAuth2,
    code: &str,
    redirect_uri: &str,
    pkce: Option<&Pkce>,
    send: Send,
) -> Result<Token, String> {
    let mut fields = vec![
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", redirect_uri),
    ];
    if let Some(p) = pkce {
        fields.push(("code_verifier", &p.verifier));
    }
    request_token(token_request(cfg, &fields)?, send)
}

/// The local end of the redirect: the callback URL must be a loopback
/// address (`http://127.0.0.1:8765/callback`, `http://localhost:…`), where
/// the IDE listens for the browser.
#[derive(Debug)]
pub struct Callback {
    listener: TcpListener,
    pub redirect_uri: String,
    path: String,
}

pub fn listen(cfg: &OAuth2) -> Result<Callback, String> {
    let url = Url::parse(cfg.callback_url.trim()).map_err(|_| {
        "Set the callback URL to a local address, such as http://127.0.0.1:8765/callback"
            .to_string()
    })?;
    let host = url.host_str().unwrap_or_default();
    let local = host == "localhost"
        || host
            .trim_matches(['[', ']'])
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    if url.scheme() != "http" || !local {
        return Err(format!(
            "The callback URL {url} is not a local http address: the IDE receives the code on this machine (http://127.0.0.1:<port>/callback)"
        ));
    }
    let port = url.port().unwrap_or(80);
    let bind = if host == "localhost" {
        "127.0.0.1"
    } else {
        host.trim_matches(['[', ']'])
    };
    let listener = TcpListener::bind((bind, port))
        .map_err(|e| format!("Could not listen on {bind}:{port} for the callback: {e}"))?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let mut redirect_uri = url.clone();
    if url.port().is_none() {
        let actual = listener.local_addr().map(|a| a.port()).unwrap_or(port);
        let _ = redirect_uri.set_port(Some(actual));
    }
    Ok(Callback {
        listener,
        redirect_uri: redirect_uri.to_string(),
        path: url.path().to_string(),
    })
}

impl Callback {
    /// Waits for the browser to come back with the code (checks `state`).
    pub fn wait(
        &self,
        state: &str,
        timeout: Duration,
        cancel: &CancelToken,
    ) -> Result<String, String> {
        let deadline = Instant::now() + timeout;
        loop {
            if cancel.is_cancelled() {
                return Err("Cancelled".into());
            }
            if Instant::now() >= deadline {
                return Err("Timed out waiting for the browser to return".into());
            }
            match self.listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                    let mut buf = vec![0u8; 16 * 1024];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    let head = String::from_utf8_lossy(&buf[..n]).into_owned();
                    let target = head
                        .lines()
                        .next()
                        .and_then(|l| l.split(' ').nth(1))
                        .unwrap_or("/")
                        .to_string();
                    let url = Url::parse(&format!("http://local{target}")).ok();
                    if url.as_ref().map(|u| u.path()) != Some(self.path.as_str()) {
                        let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                        continue;
                    }
                    let params: Vec<(String, String)> = url
                        .map(|u| u.query_pairs().into_owned().collect())
                        .unwrap_or_default();
                    let get = |k: &str| params.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
                    let (title, result) = match (get("code"), get("error")) {
                        (_, Some(error)) => (
                            "Authorization failed",
                            Err(format!(
                                "The provider answered {error}{}",
                                get("error_description").map(|d| format!(": {d}")).unwrap_or_default()
                            )),
                        ),
                        (Some(code), None) if get("state").as_deref() == Some(state) => {
                            ("Authorization complete", Ok(code))
                        }
                        (Some(_), None) => (
                            "Authorization failed",
                            Err("The state in the callback does not match: the request was not the IDE's".into()),
                        ),
                        (None, None) => ("Authorization failed", Err("The callback has no code".into())),
                    };
                    let page = format!(
                        "<!doctype html><meta charset=utf-8><title>{title}</title><body style=\"font-family:sans-serif;margin:3em\"><h2>{title}</h2><p>You can close this tab and go back to PHP IDE.</p></body>"
                    );
                    let _ = stream.write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
                            page.len()
                        )
                        .as_bytes(),
                    );
                    return result;
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(e) => return Err(format!("Callback: {e}")),
            }
        }
    }
}

/// The whole authorization code grant: listen, open the browser (the
/// caller's `open`), wait, exchange.
pub fn authorization_code(
    cfg: &OAuth2,
    open: &dyn Fn(&str) -> Result<(), String>,
    send: Send,
    cancel: &CancelToken,
) -> Result<Token, String> {
    let callback = listen(cfg)?;
    let state = if cfg.state.trim().is_empty() {
        crate::vars::random_string(24, false)
    } else {
        cfg.state.trim().to_string()
    };
    let pkce = cfg.pkce.then(pkce);
    let url = authorization_url(cfg, &callback.redirect_uri, &state, pkce.as_ref())?;
    open(&url)?;
    let code = callback.wait(&state, Duration::from_secs(300), cancel)?;
    exchange_code(cfg, &code, &callback.redirect_uri, pkce.as_ref(), send)
}

/// Gets a token for `cfg` by its grant.
pub fn fetch(
    cfg: &OAuth2,
    open: &dyn Fn(&str) -> Result<(), String>,
    send: Send,
    cancel: &CancelToken,
) -> Result<Token, String> {
    match cfg.grant_type.as_str() {
        "client_credentials" => client_credentials(cfg, send),
        "password" => password(cfg, send),
        "authorization_code" => authorization_code(cfg, open, send, cancel),
        "" => Err("Choose the OAuth 2 grant type".into()),
        other => Err(format!("The {other} grant is not supported")),
    }
}

/// Puts the token on the request: a header (`Bearer` unless the prefix
/// says otherwise) or a query parameter.
pub fn apply(token: &Token, cfg: &OAuth2, wire: &mut WireRequest) {
    if cfg.token_placement == "url" {
        let key = if cfg.token_query_key.trim().is_empty() {
            "access_token"
        } else {
            cfg.token_query_key.trim()
        };
        if let Ok(mut url) = Url::parse(&wire.url) {
            url.query_pairs_mut().append_pair(key, &token.access_token);
            wire.url = url.to_string();
        }
    } else {
        let prefix = if cfg.token_header_prefix.is_empty() && cfg.token_placement.is_empty() {
            "Bearer"
        } else {
            cfg.token_header_prefix.trim()
        };
        let value = if prefix.is_empty() {
            token.access_token.clone()
        } else {
            format!("{prefix} {}", token.access_token)
        };
        wire.set_header("Authorization", value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{send as transport, Options};
    use crate::testing::{TestServer, ACCESS_TOKEN, CLIENT_ID, CLIENT_SECRET};

    fn cfg(server: &TestServer, grant: &str) -> OAuth2 {
        OAuth2 {
            grant_type: grant.into(),
            access_token_url: server.url("/token"),
            authorization_url: server.url("/authorize"),
            client_id: CLIENT_ID.into(),
            client_secret: CLIENT_SECRET.into(),
            scope: "read".into(),
            username: "ana".into(),
            password: "pw".into(),
            ..OAuth2::default()
        }
    }

    fn http(wire: &WireRequest) -> Result<Response, client::Error> {
        transport(wire, &Options::default(), None, &CancelToken::new())
    }

    #[test]
    fn client_credentials_and_password_grants() {
        let server = TestServer::api();
        let token = client_credentials(&cfg(&server, "client_credentials"), &http).unwrap();
        assert_eq!(token.access_token, ACCESS_TOKEN);
        assert_eq!(token.scope, "read");
        assert!(!token.expired());
        let mut basic = cfg(&server, "client_credentials");
        basic.credentials_placement = "basic_auth_header".into();
        assert!(client_credentials(&basic, &http).is_ok());
        assert!(password(&cfg(&server, "password"), &http).is_ok());
        let mut wrong = cfg(&server, "password");
        wrong.password = "bad".into();
        assert_eq!(
            password(&wrong, &http).unwrap_err(),
            "The token endpoint answered 400: invalid_grant"
        );
        let refreshed = refresh(
            &cfg(&server, "client_credentials"),
            "test-refresh-token",
            &http,
        )
        .unwrap();
        assert_eq!(refreshed.access_token, ACCESS_TOKEN);
        // The token on the request.
        let mut wire = WireRequest::new("GET", &server.url("/secure"));
        apply(&token, &OAuth2::default(), &mut wire);
        assert_eq!(http(&wire).unwrap().status, 200);
        let mut in_url = WireRequest::new("GET", "http://h/x?a=1");
        apply(
            &token,
            &OAuth2 {
                token_placement: "url".into(),
                ..OAuth2::default()
            },
            &mut in_url,
        );
        assert_eq!(
            in_url.url,
            format!("http://h/x?a=1&access_token={ACCESS_TOKEN}")
        );
    }

    #[test]
    fn authorization_code_with_pkce_through_a_fake_browser() {
        let server = TestServer::api();
        let port = {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let mut c = cfg(&server, "authorization_code");
        c.callback_url = format!("http://localhost:{port}/callback");
        c.pkce = true;
        // The "browser" follows the provider's redirect to the callback.
        let browser = |url: &str| {
            let url = url.to_string();
            std::thread::spawn(move || {
                let _ = transport(
                    &WireRequest::new("GET", &url),
                    &Options::default(),
                    None,
                    &CancelToken::new(),
                );
            });
            Ok(())
        };
        let token = authorization_code(&c, &browser, &http, &CancelToken::new()).unwrap();
        assert_eq!(token.access_token, ACCESS_TOKEN);
        let p = pkce();
        assert_eq!(p.verifier.len(), 64);
        assert_eq!(p.challenge.len(), 43);
        // A callback that is not local is refused before anything.
        c.callback_url = "https://oauth.example.com/cb".into();
        assert!(listen(&c).unwrap_err().contains("not a local http address"));
    }
}
