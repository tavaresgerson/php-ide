//! cURL in and out, and PHP out (19.7): a pasted `curl` command becomes a
//! request; a request becomes a `curl` command, Guzzle code or ext-curl
//! code. Also the query and path parameters kept in step with the URL, as
//! Bruno's editor does.

use crate::client::WireRequest;
use crate::model::*;

// ---------------------------------------------------------------------------
// Query and path parameters

/// The query parameters written in `url` (all enabled).
pub fn query_params(url: &str) -> Vec<KeyValue> {
    let Some((_, query)) = url.split_once('?') else {
        return Vec::new();
    };
    let query = query.split('#').next().unwrap_or("");
    query
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            KeyValue::new(name, value)
        })
        .collect()
}

/// `url` with its query written from the enabled `params` (names and
/// values as typed: `{{vars}}` stay readable).
pub fn with_query(url: &str, params: &[KeyValue]) -> String {
    let (base, fragment) = match url.split_once('#') {
        Some((b, f)) => (b, Some(f)),
        None => (url, None),
    };
    let base = base.split('?').next().unwrap_or(base);
    let query: Vec<String> = params
        .iter()
        .filter(|p| p.enabled && !(p.name.is_empty() && p.value.is_empty()))
        .map(|p| {
            if p.value.is_empty() {
                p.name.clone()
            } else {
                format!("{}={}", p.name, p.value)
            }
        })
        .collect();
    let mut out = base.to_string();
    if !query.is_empty() {
        out.push('?');
        out.push_str(&query.join("&"));
    }
    if let Some(f) = fragment {
        out.push('#');
        out.push_str(f);
    }
    out
}

/// The URL's query merged into `existing`: the enabled ones follow the
/// URL; the disabled ones stay.
pub fn merge_query(url: &str, existing: &[KeyValue]) -> Vec<KeyValue> {
    let mut out: Vec<KeyValue> = query_params(url);
    for (i, p) in out.iter_mut().enumerate() {
        if let Some(old) = existing.iter().filter(|e| e.enabled).nth(i) {
            p.description = old.description.clone();
            p.annotations = old.annotations.clone();
        }
    }
    out.extend(existing.iter().filter(|e| !e.enabled).cloned());
    out
}

/// The `:name` segments of the URL's path, keeping the values already set.
pub fn path_params(url: &str, existing: &[KeyValue]) -> Vec<KeyValue> {
    let without_scheme = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let path = without_scheme.split(['?', '#']).next().unwrap_or("");
    path.split('/')
        .skip(1)
        .filter_map(|s| s.strip_prefix(':'))
        .filter(|n| !n.is_empty())
        .map(|name| {
            existing
                .iter()
                .find(|e| e.name == name)
                .cloned()
                .unwrap_or_else(|| KeyValue::new(name, ""))
        })
        .collect()
}

// ---------------------------------------------------------------------------
// cURL in

/// Splits a shell command line: quotes, `$'…'`, backslashes and line
/// continuations.
pub fn shell_words(text: &str) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut in_word = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some('\n') => {}
                Some('\r') => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                }
                Some(other) => {
                    current.push(other);
                    in_word = true;
                }
                None => {}
            },
            '\'' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(ch) => current.push(ch),
                        None => return Err("A single quote is not closed".into()),
                    }
                }
            }
            '"' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            Some(ch @ ('"' | '\\' | '$' | '`')) => current.push(ch),
                            Some('\n') => {}
                            Some(ch) => {
                                current.push('\\');
                                current.push(ch);
                            }
                            None => return Err("A double quote is not closed".into()),
                        },
                        Some(ch) => current.push(ch),
                        None => return Err("A double quote is not closed".into()),
                    }
                }
            }
            '$' if chars.peek() == Some(&'\'') => {
                chars.next();
                in_word = true;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some('\\') => match chars.next() {
                            Some('n') => current.push('\n'),
                            Some('t') => current.push('\t'),
                            Some('r') => current.push('\r'),
                            Some('x') => {
                                let hex: String = chars.by_ref().take(2).collect();
                                if let Ok(b) = u8::from_str_radix(&hex, 16) {
                                    current.push(b as char);
                                }
                            }
                            Some('u') => {
                                let hex: String = chars.by_ref().take(4).collect();
                                if let Some(ch) =
                                    u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32)
                                {
                                    current.push(ch);
                                }
                            }
                            Some(ch) => current.push(ch),
                            None => return Err("A $' quote is not closed".into()),
                        },
                        Some(ch) => current.push(ch),
                        None => return Err("A $' quote is not closed".into()),
                    }
                }
            }
            c if c.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut current));
                    in_word = false;
                }
            }
            c => {
                current.push(c);
                in_word = true;
            }
        }
    }
    if in_word {
        words.push(current);
    }
    Ok(words)
}

/// A request from a `curl` command (as browsers copy them).
pub fn parse_curl(command: &str) -> Result<Request, String> {
    let words = shell_words(command.trim())?;
    let mut args = words.into_iter().peekable();
    match args.next() {
        Some(first) if first == "curl" || first.ends_with("/curl") => {}
        _ => return Err("This is not a curl command".into()),
    }
    let mut method: Option<String> = None;
    let mut url: Option<String> = None;
    let mut headers: Vec<KeyValue> = Vec::new();
    let mut data: Vec<String> = Vec::new();
    let mut form: Vec<MultipartField> = Vec::new();
    let mut user: Option<String> = None;
    let mut get = false;
    let mut json = false;
    let value = |args: &mut std::iter::Peekable<std::vec::IntoIter<String>>, flag: &str| {
        args.next().ok_or_else(|| format!("{flag} needs a value"))
    };
    while let Some(arg) = args.next() {
        // `-XPOST`, `--request=POST`.
        let (flag, inline) =
            if let Some((f, v)) = arg.split_once('=').filter(|_| arg.starts_with("--")) {
                (f.to_string(), Some(v.to_string()))
            } else if arg.len() > 2
                && arg.starts_with('-')
                && !arg.starts_with("--")
                && "XHdbuAeF".contains(&arg[1..2])
            {
                (arg[..2].to_string(), Some(arg[2..].to_string()))
            } else {
                (arg.clone(), None)
            };
        let take = |args: &mut std::iter::Peekable<std::vec::IntoIter<String>>| match &inline {
            Some(v) => Ok(v.clone()),
            None => value(args, &flag),
        };
        match flag.as_str() {
            "-X" | "--request" => method = Some(take(&mut args)?.to_uppercase()),
            "-H" | "--header" => {
                let h = take(&mut args)?;
                if let Some((n, v)) = h.split_once(':') {
                    headers.push(KeyValue::new(n.trim(), v.trim()));
                }
            }
            "-d" | "--data" | "--data-raw" | "--data-ascii" | "--data-binary" => {
                data.push(take(&mut args)?)
            }
            "--data-urlencode" => {
                let d = take(&mut args)?;
                let encoded = match d.split_once('=') {
                    Some((n, v)) => format!(
                        "{n}={}",
                        url::form_urlencoded::byte_serialize(v.as_bytes()).collect::<String>()
                    ),
                    None => url::form_urlencoded::byte_serialize(d.as_bytes()).collect(),
                };
                data.push(encoded);
            }
            "--json" => {
                data.push(take(&mut args)?);
                json = true;
            }
            "-F" | "--form" | "--form-string" => {
                let f = take(&mut args)?;
                let (name, value) = f.split_once('=').unwrap_or((&f, ""));
                let is_file = flag != "--form-string" && value.starts_with('@');
                let (value, content_type) = match value.split_once(";type=") {
                    Some((v, t)) => (v.to_string(), t.to_string()),
                    None => (value.to_string(), String::new()),
                };
                form.push(MultipartField {
                    name: name.to_string(),
                    value: if is_file {
                        String::new()
                    } else {
                        value.clone()
                    },
                    files: if is_file {
                        vec![value.trim_start_matches('@').to_string()]
                    } else {
                        Vec::new()
                    },
                    is_file,
                    content_type,
                    enabled: true,
                    ..MultipartField::default()
                });
            }
            "-u" | "--user" => user = Some(take(&mut args)?),
            "-A" | "--user-agent" => headers.push(KeyValue::new("User-Agent", take(&mut args)?)),
            "-e" | "--referer" => headers.push(KeyValue::new("Referer", take(&mut args)?)),
            "-b" | "--cookie" => headers.push(KeyValue::new("Cookie", take(&mut args)?)),
            "--url" => url = Some(take(&mut args)?),
            "-G" | "--get" => get = true,
            "-I" | "--head" => method = Some("HEAD".into()),
            // Options without a value that do not change the request.
            "-L" | "--location" | "-k" | "--insecure" | "-s" | "--silent" | "-S"
            | "--show-error" | "-v" | "--verbose" | "-i" | "--include" | "--compressed" | "-f"
            | "--fail" | "-g" | "--globoff" | "-N" | "--no-buffer" | "--http1.1" | "--http2" => {}
            // Options with a value that do not change the request.
            "-o" | "--output" | "-m" | "--max-time" | "--connect-timeout" | "-w"
            | "--write-out" | "--retry" | "-x" | "--proxy" | "--cacert" | "--cert" | "--key" => {
                take(&mut args)?;
            }
            other if other.starts_with('-') => {}
            _ => {
                if url.is_none() {
                    url = Some(arg.clone());
                }
            }
        }
    }
    let mut url = url.ok_or("The curl command has no URL")?;
    let mut request = Request::new("", "get", "");
    if json {
        if !headers
            .iter()
            .any(|h| h.name.eq_ignore_ascii_case("content-type"))
        {
            headers.push(KeyValue::new("Content-Type", "application/json"));
        }
        if !headers
            .iter()
            .any(|h| h.name.eq_ignore_ascii_case("accept"))
        {
            headers.push(KeyValue::new("Accept", "application/json"));
        }
    }
    let content_type = headers
        .iter()
        .find(|h| h.name.eq_ignore_ascii_case("content-type"))
        .map(|h| h.value.to_ascii_lowercase())
        .unwrap_or_default();
    let joined = data.join("&");
    if get && !data.is_empty() {
        url.push(if url.contains('?') { '&' } else { '?' });
        url.push_str(&joined);
    } else if !form.is_empty() {
        request.body.mode = BodyMode::MultipartForm;
        request.body.multipart = form;
        headers.retain(|h| !h.name.eq_ignore_ascii_case("content-type"));
    } else if !data.is_empty() {
        let body = if json || content_type.contains("json") {
            data.join("")
        } else {
            joined
        };
        let looks_json = body.trim_start().starts_with(['{', '[']);
        if content_type.contains("json") || json || (content_type.is_empty() && looks_json) {
            request.body.mode = BodyMode::Json;
            request.body.json = body;
            if content_type.is_empty() {
                headers.push(KeyValue::new("Content-Type", "application/json"));
            }
        } else if content_type.contains("xml") {
            request.body.mode = BodyMode::Xml;
            request.body.xml = body;
        } else if (content_type.is_empty() || content_type.contains("x-www-form-urlencoded"))
            && body.split('&').all(|pair| pair.contains('='))
        {
            request.body.mode = BodyMode::FormUrlEncoded;
            request.body.form_urlencoded = url::form_urlencoded::parse(body.as_bytes())
                .map(|(n, v)| KeyValue::new(n, v))
                .collect();
            headers.retain(|h| !h.name.eq_ignore_ascii_case("content-type"));
        } else {
            // Not name=value pairs: sent as written, as curl does.
            request.body.mode = BodyMode::Text;
            request.body.text = body;
            if content_type.is_empty() {
                headers.push(KeyValue::new(
                    "Content-Type",
                    "application/x-www-form-urlencoded",
                ));
            }
        }
    }
    let method = method.unwrap_or_else(|| {
        if !get && (!data.is_empty() || request.body.mode == BodyMode::MultipartForm) {
            "POST".into()
        } else {
            "GET".into()
        }
    });
    if let Some(user) = user {
        let (u, p) = user.split_once(':').unwrap_or((&user, ""));
        request.auth.mode = AuthMode::Basic;
        request.auth.basic = Some(Credentials {
            username: u.into(),
            password: p.into(),
        });
    }
    // An Authorization: Bearer header becomes bearer auth.
    if let Some(i) = headers.iter().position(|h| {
        h.name.eq_ignore_ascii_case("authorization") && h.value.starts_with("Bearer ")
    }) {
        let h = headers.remove(i);
        request.auth.mode = AuthMode::Bearer;
        request.auth.bearer = Some(h.value["Bearer ".len()..].to_string());
    }
    request.method = method;
    request.query = query_params(&url);
    request.path = path_params(&url, &[]);
    request.url = url;
    request.headers = headers;
    request.name = default_name(&request);
    Ok(request)
}

/// "GET /users/{id}"-like name for an imported request.
pub fn default_name(request: &Request) -> String {
    let url = request.url.split(['?', '#']).next().unwrap_or("");
    let path = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let path = path.find('/').map(|i| &path[i..]).unwrap_or("/");
    format!("{} {}", request.method, path)
}

// ---------------------------------------------------------------------------
// cURL and PHP out

/// A multipart field as the code generators need it.
#[derive(Debug, Clone, PartialEq)]
pub struct FormPart {
    pub name: String,
    pub value: String,
    pub is_file: bool,
}

fn sh_quote(s: &str) -> String {
    if !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./:=@%+,".contains(c))
    {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// What curl does by itself (with its flags) instead of the ready-made
/// headers: the auths that answer a challenge or sign, and the proxy.
#[derive(Debug, Clone, Default)]
pub struct CurlAuth {
    /// `--digest --user user:password`.
    pub digest: Option<(String, String)>,
    /// `--ntlm --user 'DOMAIN\user:password'`.
    pub ntlm: Option<crate::ntlm::Credentials>,
    /// `--aws-sigv4 aws:amz:<region>:<service> --user key:secret` (the
    /// session token stays as `x-amz-security-token`).
    pub aws: Option<crate::aws::Config>,
    /// `--proxy <url>`, with `--proxy-ntlm` when the proxy asked for NTLM.
    pub proxy: Option<url::Url>,
}

impl CurlAuth {
    /// What `prepared` leaves to curl, and the proxy `proxy` picks for its
    /// URL.
    pub fn of(prepared: &crate::prepare::Prepared, proxy: &crate::client::Proxy) -> CurlAuth {
        CurlAuth {
            digest: prepared.digest.clone(),
            ntlm: prepared.ntlm.clone(),
            aws: prepared.aws.clone(),
            proxy: url::Url::parse(&prepared.wire.url)
                .ok()
                .and_then(|url| proxy.for_url(&url)),
        }
    }
}

/// A `curl` command for the request as it would be sent; `form` replaces
/// a multipart body by its fields.
pub fn to_curl(wire: &WireRequest, form: Option<&[FormPart]>) -> String {
    to_curl_with(wire, form, &CurlAuth::default())
}

/// [`to_curl`], with curl's own flags for `auth` (Digest, NTLM, AWS v4,
/// the proxy) in place of what the IDE computed.
pub fn to_curl_with(wire: &WireRequest, form: Option<&[FormPart]>, auth: &CurlAuth) -> String {
    let mut lines = vec![format!(
        "curl --request {} {}",
        wire.method,
        sh_quote(&wire.url)
    )];
    if let Some((user, password)) = &auth.digest {
        lines.push("--digest".into());
        lines.push(format!(
            "--user {}",
            sh_quote(&format!("{user}:{password}"))
        ));
    } else if let Some(n) = &auth.ntlm {
        let user = if n.domain.is_empty() {
            n.user.clone()
        } else {
            format!("{}\\{}", n.domain, n.user)
        };
        lines.push("--ntlm".into());
        lines.push(format!(
            "--user {}",
            sh_quote(&format!("{user}:{}", n.password))
        ));
    } else if let Some(a) = &auth.aws {
        let (service, region) = url::Url::parse(&wire.url)
            .map(|u| crate::aws::scope_of(a, &u))
            .unwrap_or_default();
        lines.push(format!(
            "--aws-sigv4 {}",
            sh_quote(&format!("aws:amz:{region}:{service}"))
        ));
        lines.push(format!(
            "--user {}",
            sh_quote(&format!("{}:{}", a.access_key_id, a.secret_access_key))
        ));
    }
    if let Some(proxy) = &auth.proxy {
        lines.push(format!("--proxy {}", sh_quote(proxy.as_str())));
        if crate::ntlm::proxy_wants_ntlm(proxy) {
            lines.push("--proxy-ntlm".into());
        }
    }
    for (name, value) in &wire.headers {
        if form.is_some() && name.eq_ignore_ascii_case("content-type") {
            continue;
        }
        // curl signs: its own Authorization and X-Amz-Date.
        if auth.aws.is_some()
            && (name.eq_ignore_ascii_case("authorization")
                || name.eq_ignore_ascii_case("x-amz-date"))
        {
            continue;
        }
        lines.push(format!(
            "--header {}",
            sh_quote(&format!("{name}: {value}"))
        ));
    }
    match form {
        Some(parts) => {
            for p in parts {
                let v = if p.is_file {
                    format!("@{}", p.value)
                } else {
                    p.value.clone()
                };
                lines.push(format!("--form {}", sh_quote(&format!("{}={v}", p.name))));
            }
        }
        None if !wire.body.is_empty() => {
            lines.push(format!(
                "--data-raw {}",
                sh_quote(&String::from_utf8_lossy(&wire.body))
            ));
        }
        None => {}
    }
    lines.join(" \\\n  ")
}

fn php_quote(s: &str) -> String {
    format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"))
}

fn header_value<'a>(wire: &'a WireRequest, name: &str) -> Option<&'a str> {
    wire.header(name)
}

/// The request with Guzzle.
pub fn to_guzzle(wire: &WireRequest, form: Option<&[FormPart]>) -> String {
    let mut options = Vec::new();
    let headers: Vec<&(String, String)> = wire
        .headers
        .iter()
        .filter(|(n, _)| !(form.is_some() && n.eq_ignore_ascii_case("content-type")))
        .collect();
    let form_urlencoded = header_value(wire, "content-type")
        .is_some_and(|ct| ct.starts_with("application/x-www-form-urlencoded"));
    if !headers.is_empty() {
        let mut h = String::from("    'headers' => [\n");
        for (n, v) in headers {
            h.push_str(&format!("        {} => {},\n", php_quote(n), php_quote(v)));
        }
        h.push_str("    ],\n");
        options.push(h);
    }
    if let Some(parts) = form {
        let mut m = String::from("    'multipart' => [\n");
        for p in parts {
            let contents = if p.is_file {
                format!("Utils::tryFopen({}, 'r')", php_quote(&p.value))
            } else {
                php_quote(&p.value)
            };
            m.push_str(&format!(
                "        ['name' => {}, 'contents' => {contents}],\n",
                php_quote(&p.name)
            ));
        }
        m.push_str("    ],\n");
        options.push(m);
    } else if form_urlencoded && !wire.body.is_empty() {
        let mut f = String::from("    'form_params' => [\n");
        for (n, v) in url::form_urlencoded::parse(&wire.body) {
            f.push_str(&format!(
                "        {} => {},\n",
                php_quote(&n),
                php_quote(&v)
            ));
        }
        f.push_str("    ],\n");
        options.push(f);
    } else if !wire.body.is_empty() {
        options.push(format!(
            "    'body' => {},\n",
            php_quote(&String::from_utf8_lossy(&wire.body))
        ));
    }
    let uses = if form.is_some_and(|p| p.iter().any(|p| p.is_file)) {
        "use GuzzleHttp\\Client;\nuse GuzzleHttp\\Psr7\\Utils;\n"
    } else {
        "use GuzzleHttp\\Client;\n"
    };
    let call = if options.is_empty() {
        format!(
            "$client->request({}, {});",
            php_quote(&wire.method),
            php_quote(&wire.url)
        )
    } else {
        format!(
            "$client->request({}, {}, [\n{}]);",
            php_quote(&wire.method),
            php_quote(&wire.url),
            options.concat()
        )
    };
    format!(
        "<?php\n\n{uses}\n$client = new Client();\n$response = {call}\n\necho $response->getStatusCode(), \"\\n\";\necho $response->getBody();\n"
    )
}

/// A JavaScript (JSON) string literal.
fn js_quote(s: &str) -> String {
    serde_json::Value::String(s.to_string()).to_string()
}

/// A Python string literal.
fn py_quote(s: &str) -> String {
    let mut out = String::from("'");
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\'' => out.push_str("\\'"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('\'');
    out
}

/// The request with the `fetch` of browsers and Node.js.
pub fn to_fetch(wire: &WireRequest, form: Option<&[FormPart]>) -> String {
    let mut out = String::new();
    if let Some(parts) = form {
        out.push_str("const form = new FormData();\n");
        for p in parts {
            if p.is_file {
                out.push_str(&format!(
                    "form.append({}, fileInput.files[0]); // {}\n",
                    js_quote(&p.name),
                    p.value
                ));
            } else {
                out.push_str(&format!(
                    "form.append({}, {});\n",
                    js_quote(&p.name),
                    js_quote(&p.value)
                ));
            }
        }
        out.push('\n');
    }
    let headers: Vec<&(String, String)> = wire
        .headers
        .iter()
        .filter(|(n, _)| !(form.is_some() && n.eq_ignore_ascii_case("content-type")))
        .collect();
    let mut options = vec![format!("  method: {},", js_quote(&wire.method))];
    if !headers.is_empty() {
        let mut h = String::from("  headers: {\n");
        for (n, v) in headers {
            h.push_str(&format!("    {}: {},\n", js_quote(n), js_quote(v)));
        }
        h.push_str("  },");
        options.push(h);
    }
    if form.is_some() {
        options.push("  body: form,".into());
    } else if !wire.body.is_empty() {
        options.push(format!(
            "  body: {},",
            js_quote(&String::from_utf8_lossy(&wire.body))
        ));
    }
    out.push_str(&format!(
        "const response = await fetch({}, {{\n{}\n}});\n\nconsole.log(response.status);\nconsole.log(await response.text());\n",
        js_quote(&wire.url),
        options.join("\n")
    ));
    out
}

/// The request with Python's `requests`.
pub fn to_python(wire: &WireRequest, form: Option<&[FormPart]>) -> String {
    let mut out = String::from("import requests\n\n");
    let headers: Vec<&(String, String)> = wire
        .headers
        .iter()
        .filter(|(n, _)| !(form.is_some() && n.eq_ignore_ascii_case("content-type")))
        .collect();
    let mut args = vec![py_quote(&wire.method), py_quote(&wire.url)];
    if !headers.is_empty() {
        out.push_str("headers = {\n");
        for (n, v) in headers {
            out.push_str(&format!("    {}: {},\n", py_quote(n), py_quote(v)));
        }
        out.push_str("}\n");
        args.push("headers=headers".into());
    }
    if let Some(parts) = form {
        let (files, fields): (Vec<&FormPart>, Vec<&FormPart>) =
            parts.iter().partition(|p| p.is_file);
        if !fields.is_empty() {
            out.push_str("data = {\n");
            for p in &fields {
                out.push_str(&format!(
                    "    {}: {},\n",
                    py_quote(&p.name),
                    py_quote(&p.value)
                ));
            }
            out.push_str("}\n");
            args.push("data=data".into());
        }
        if !files.is_empty() {
            out.push_str("files = {\n");
            for p in &files {
                out.push_str(&format!(
                    "    {}: open({}, 'rb'),\n",
                    py_quote(&p.name),
                    py_quote(&p.value)
                ));
            }
            out.push_str("}\n");
            args.push("files=files".into());
        }
    } else if !wire.body.is_empty() {
        out.push_str(&format!(
            "data = {}\n",
            py_quote(&String::from_utf8_lossy(&wire.body))
        ));
        args.push("data=data.encode('utf-8')".into());
    }
    out.push_str(&format!(
        "\nresponse = requests.request({})\n\nprint(response.status_code)\nprint(response.text)\n",
        args.join(", ")
    ));
    out
}

/// The request with ext-curl.
pub fn to_php_curl(wire: &WireRequest, form: Option<&[FormPart]>) -> String {
    let mut opts = vec![
        format!("    CURLOPT_URL => {},", php_quote(&wire.url)),
        "    CURLOPT_RETURNTRANSFER => true,".to_string(),
    ];
    match wire.method.as_str() {
        "GET" => {}
        "POST" => opts.push("    CURLOPT_POST => true,".into()),
        "HEAD" => opts.push("    CURLOPT_NOBODY => true,".into()),
        m => opts.push(format!("    CURLOPT_CUSTOMREQUEST => {},", php_quote(m))),
    }
    let headers: Vec<String> = wire
        .headers
        .iter()
        .filter(|(n, _)| !(form.is_some() && n.eq_ignore_ascii_case("content-type")))
        .map(|(n, v)| format!("        {},", php_quote(&format!("{n}: {v}"))))
        .collect();
    if !headers.is_empty() {
        opts.push(format!(
            "    CURLOPT_HTTPHEADER => [\n{}\n    ],",
            headers.join("\n")
        ));
    }
    if let Some(parts) = form {
        let fields: Vec<String> = parts
            .iter()
            .map(|p| {
                let v = if p.is_file {
                    format!("new CURLFile({})", php_quote(&p.value))
                } else {
                    php_quote(&p.value)
                };
                format!("        {} => {v},", php_quote(&p.name))
            })
            .collect();
        opts.push(format!(
            "    CURLOPT_POSTFIELDS => [\n{}\n    ],",
            fields.join("\n")
        ));
    } else if !wire.body.is_empty() {
        opts.push(format!(
            "    CURLOPT_POSTFIELDS => {},",
            php_quote(&String::from_utf8_lossy(&wire.body))
        ));
    }
    format!(
        "<?php\n\n$curl = curl_init();\ncurl_setopt_array($curl, [\n{}\n]);\n$response = curl_exec($curl);\n$status = curl_getinfo($curl, CURLINFO_RESPONSE_CODE);\ncurl_close($curl);\n\necho $status, \"\\n\";\necho $response;\n",
        opts.join("\n")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn params_follow_the_url() {
        let q = query_params("http://h/p?a=1&b={{x}}&c#frag");
        let names: Vec<(&str, &str)> = q
            .iter()
            .map(|p| (p.name.as_str(), p.value.as_str()))
            .collect();
        assert_eq!(names, [("a", "1"), ("b", "{{x}}"), ("c", "")]);
        let mut params = q.clone();
        params[1].enabled = false;
        assert_eq!(
            with_query("http://h/p?old=1#frag", &params),
            "http://h/p?a=1&c#frag"
        );
        let merged = merge_query("http://h/p?a=2", &params);
        assert_eq!(merged.len(), 2);
        assert!(!merged[1].enabled && merged[1].name == "b");
        let path = path_params(
            "{{base}}/users/:id/posts/:post?x=:no",
            &[KeyValue::new("id", "7")],
        );
        assert_eq!(
            path.iter()
                .map(|p| (p.name.as_str(), p.value.as_str()))
                .collect::<Vec<_>>(),
            [("id", "7"), ("post", "")]
        );
    }

    #[test]
    fn curl_from_a_browser() {
        let r = parse_curl(
            "curl 'https://api.test/users?page=2' \\\n  -H 'Accept: application/json' \\\n  -H $'X-Note: it\\'s' \\\n  -H 'Authorization: Bearer abc' \\\n  --data-raw '{\"name\":\"Ana\"}' \\\n  --compressed",
        )
        .unwrap();
        assert_eq!(r.method, "POST");
        assert_eq!(r.url, "https://api.test/users?page=2");
        assert_eq!(r.query[0].name, "page");
        assert_eq!(r.body.mode, BodyMode::Json);
        assert_eq!(r.body.json, "{\"name\":\"Ana\"}");
        assert_eq!(r.auth.mode, AuthMode::Bearer);
        assert_eq!(r.auth.bearer.as_deref(), Some("abc"));
        assert_eq!(
            r.headers
                .iter()
                .map(|h| h.name.as_str())
                .collect::<Vec<_>>(),
            ["Accept", "X-Note", "Content-Type"]
        );
        assert_eq!(r.headers[1].value, "it's");
        assert_eq!(r.name, "POST /users");
        let form = parse_curl("curl -X PUT http://h/x -d a=1 -d 'b=two words' -u ana:pw").unwrap();
        assert_eq!(form.method, "PUT");
        assert_eq!(form.body.mode, BodyMode::FormUrlEncoded);
        assert_eq!(form.body.form_urlencoded[1].value, "two words");
        // Data that is not name=value pairs goes as written.
        let raw = parse_curl("curl -X PUT https://x.test/a --data-raw 'plain text'").unwrap();
        assert_eq!(
            (raw.body.mode.clone(), raw.body.text.as_str()),
            (BodyMode::Text, "plain text")
        );
        assert_eq!(raw.headers[0].value, "application/x-www-form-urlencoded");
        assert_eq!(form.auth.basic.as_ref().unwrap().password, "pw");
        let multipart =
            parse_curl("curl http://h/up -F title=Hi -F 'doc=@/tmp/a.pdf;type=application/pdf'")
                .unwrap();
        assert_eq!(multipart.method, "POST");
        assert_eq!(multipart.body.multipart[1].files, ["/tmp/a.pdf"]);
        assert_eq!(multipart.body.multipart[1].content_type, "application/pdf");
        let get = parse_curl("curl -G http://h/s --data-urlencode 'q=a b'").unwrap();
        assert_eq!(
            (get.method.as_str(), get.url.as_str()),
            ("GET", "http://h/s?q=a+b")
        );
        assert!(parse_curl("wget http://x").is_err());
        assert!(parse_curl("curl -H 'x").is_err());
    }

    #[test]
    fn curl_and_php_out() {
        let mut wire = WireRequest::new("POST", "https://api.test/users?x=1");
        wire.set_header("Content-Type", "application/json");
        wire.set_header("Authorization", "Bearer it's");
        wire.body = br#"{"name":"Ana"}"#.to_vec();
        let curl = to_curl(&wire, None);
        assert_eq!(
            curl,
            "curl --request POST 'https://api.test/users?x=1' \\\n  --header 'Content-Type: application/json' \\\n  --header 'Authorization: Bearer it'\\''s' \\\n  --data-raw '{\"name\":\"Ana\"}'"
        );
        // What it writes reads back.
        let back = parse_curl(&curl).unwrap();
        assert_eq!(back.body.json, r#"{"name":"Ana"}"#);
        assert_eq!(back.auth.bearer.as_deref(), Some("it's"));
        let guzzle = to_guzzle(&wire, None);
        assert!(guzzle.contains("$client->request('POST', 'https://api.test/users?x=1', [\n    'headers' => [\n        'Content-Type' => 'application/json',\n        'Authorization' => 'Bearer it\\'s',\n    ],\n    'body' => '{\"name\":\"Ana\"}',\n]);"), "{guzzle}");
        let curl_php = to_php_curl(&wire, None);
        assert!(
            curl_php.contains("    CURLOPT_POST => true,\n"),
            "{curl_php}"
        );
        assert!(curl_php.contains("CURLOPT_POSTFIELDS => '{\"name\":\"Ana\"}',"));
        let parts = [
            FormPart {
                name: "title".into(),
                value: "Hi".into(),
                is_file: false,
            },
            FormPart {
                name: "doc".into(),
                value: "/tmp/a.pdf".into(),
                is_file: true,
            },
        ];
        let mut upload = WireRequest::new("PUT", "http://h/up");
        upload.set_header("Content-Type", "multipart/form-data; boundary=x");
        assert!(to_curl(&upload, Some(&parts))
            .ends_with("--form title=Hi \\\n  --form doc=@/tmp/a.pdf"));
        assert!(to_guzzle(&upload, Some(&parts))
            .contains("['name' => 'doc', 'contents' => Utils::tryFopen('/tmp/a.pdf', 'r')],"));
        assert!(to_php_curl(&upload, Some(&parts)).contains("'doc' => new CURLFile('/tmp/a.pdf'),"));
        let mut form = WireRequest::new("POST", "http://h/f");
        form.set_header("Content-Type", "application/x-www-form-urlencoded");
        form.body = b"a=1&b=x+y".to_vec();
        assert!(to_guzzle(&form, None).contains(
            "    'form_params' => [\n        'a' => '1',\n        'b' => 'x y',\n    ],\n"
        ));
    }
}

#[cfg(test)]
mod code_tests {
    use super::*;

    fn wire() -> WireRequest {
        let mut wire = WireRequest::new("POST", "https://api.example.com/users?x=1");
        wire.headers
            .push(("Content-Type".into(), "application/json".into()));
        wire.headers.push(("X-Quote".into(), "it's".into()));
        wire.body = b"{\"name\": \"Ana\"}".to_vec();
        wire
    }

    #[test]
    fn fetch_and_python_requests() {
        let js = to_fetch(&wire(), None);
        assert_eq!(
            js,
            "const response = await fetch(\"https://api.example.com/users?x=1\", {\n  method: \"POST\",\n  headers: {\n    \"Content-Type\": \"application/json\",\n    \"X-Quote\": \"it's\",\n  },\n  body: \"{\\\"name\\\": \\\"Ana\\\"}\",\n});\n\nconsole.log(response.status);\nconsole.log(await response.text());\n"
        );
        let py = to_python(&wire(), None);
        assert!(py.starts_with("import requests\n\nheaders = {\n    'Content-Type': 'application/json',\n    'X-Quote': 'it\\'s',\n}\n"), "{py}");
        assert!(py.contains("data = '{\"name\": \"Ana\"}'\n"), "{py}");
        assert!(py.contains("response = requests.request('POST', 'https://api.example.com/users?x=1', headers=headers, data=data.encode('utf-8'))"), "{py}");
        let parts = [
            FormPart {
                name: "avatar".into(),
                value: "/tmp/a.png".into(),
                is_file: true,
            },
            FormPart {
                name: "note".into(),
                value: "hi".into(),
                is_file: false,
            },
        ];
        let py = to_python(&wire(), Some(&parts));
        assert!(
            py.contains("files = {\n    'avatar': open('/tmp/a.png', 'rb'),\n}"),
            "{py}"
        );
        assert!(!py.contains("Content-Type"), "multipart sets its own: {py}");
        let js = to_fetch(&wire(), Some(&parts));
        assert!(js.contains("form.append(\"note\", \"hi\");"), "{js}");
        assert!(js.contains("  body: form,"), "{js}");
    }
}
