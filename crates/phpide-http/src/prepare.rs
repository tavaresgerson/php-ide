//! From a request file to the bytes on the wire (19.3/19.5): what the
//! request inherits from its folders and the collection (headers, auth,
//! variables), the environment (with its secrets) and the collection's
//! `.env`; URL with path parameters; the body of each mode; and the auth.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use url::Url;

use crate::client::{Options, WireRequest};
use crate::collection::{Collection, File, Format};
use crate::model::*;
use crate::secrets::Secrets;
use crate::vars::{Scope, Vars};

/// What a request inherits.
#[derive(Debug, Clone, Default)]
pub struct Context {
    pub root: PathBuf,
    pub format: Option<Format>,
    pub collection: CollectionRoot,
    /// From the outermost folder to the request's own.
    pub folders: Vec<Folder>,
    /// With the secret values filled in.
    pub environment: Option<Environment>,
    pub process_env: HashMap<String, String>,
    /// Set by the IDE between requests (Phase 20's scripts write here).
    pub runtime: Vec<(String, String)>,
    /// The active global environment (L-29), below everything else.
    pub global: Option<Environment>,
}

/// The collection's own settings (`opencollection.yml` or `collection.bru`).
pub fn read_collection_root(root: &Path, format: Format) -> CollectionRoot {
    match format {
        Format::Yaml => std::fs::read_to_string(root.join("opencollection.yml"))
            .ok()
            .and_then(|t| crate::yaml::parse(&t).ok())
            .map(|n| crate::yaml_map::read_collection(&n))
            .unwrap_or_default(),
        Format::Bru => CollectionRoot {
            name: String::new(),
            defaults: std::fs::read_to_string(root.join("collection.bru"))
                .ok()
                .and_then(|t| crate::bru::BruDoc::parse(&t).ok())
                .map(|d| crate::bru_map::read_defaults(&d))
                .unwrap_or_default(),
        },
    }
}

impl Context {
    /// What the request at `path` inherits, with `environment` selected.
    pub fn load(
        collection: &Collection,
        path: &Path,
        environment: Option<&str>,
        secrets: &Secrets,
    ) -> Context {
        let format = collection.format;
        let mut folders = Vec::new();
        let mut dirs: Vec<&Path> = path
            .ancestors()
            .skip(1)
            .take_while(|d| d.starts_with(&collection.root) && *d != collection.root)
            .collect();
        dirs.reverse();
        for dir in dirs {
            let file = dir.join(format.folder_file());
            if let Ok(f) = File::<Folder>::open(format, &file) {
                folders.push(f.value);
            }
        }
        let environment = environment.and_then(|name| {
            let (_, file) = collection.environments.iter().find(|(n, _)| n == name)?;
            let mut env = File::<Environment>::open(format, file).ok()?.value;
            let values = secrets.environment(&collection.root, name);
            for var in env.vars.iter_mut().filter(|v| v.secret) {
                if let Some(value) = values.get(&var.name) {
                    var.value = value.clone();
                }
            }
            Some(env)
        });
        Context {
            root: collection.root.clone(),
            format: Some(format),
            collection: read_collection_root(&collection.root, format),
            folders,
            environment,
            process_env: crate::vars::collection_env(&collection.root),
            runtime: Vec::new(),
            global: None,
        }
    }

    /// The variables in force for `request`, by Bruno's precedence.
    pub fn vars(&self, request: &Request) -> Vars {
        let enabled = |vars: &[Variable]| {
            vars.iter()
                .filter(|v| v.enabled)
                .map(|v| (v.name.clone(), v.value.clone()))
                .collect::<Vec<_>>()
        };
        let mut vars = Vars::new();
        vars.push(Scope::Runtime, self.runtime.clone());
        vars.push(Scope::Request, enabled(&request.vars_req));
        for folder in self.folders.iter().rev() {
            vars.push(Scope::Folder, enabled(&folder.defaults.vars_req));
        }
        if let Some(env) = &self.environment {
            vars.push(
                Scope::Environment,
                env.vars
                    .iter()
                    .filter(|v| v.enabled)
                    .map(|v| (v.name.clone(), v.value.clone())),
            );
            vars.secrets = env
                .vars
                .iter()
                .filter(|v| v.secret)
                .map(|v| v.name.clone())
                .collect();
        }
        vars.push(
            Scope::Collection,
            enabled(&self.collection.defaults.vars_req),
        );
        if let Some(global) = &self.global {
            vars.push(
                Scope::Global,
                global
                    .vars
                    .iter()
                    .filter(|v| v.enabled)
                    .map(|v| (v.name.clone(), v.value.clone())),
            );
            vars.secrets.extend(
                global
                    .vars
                    .iter()
                    .filter(|v| v.secret)
                    .map(|v| v.name.clone()),
            );
        }
        vars.set_process_env(self.process_env.clone());
        vars
    }

    /// The auth `request` uses: its own, or the nearest folder's, or the
    /// collection's; and where it came from.
    pub fn effective_auth<'a>(&'a self, request: &'a Request) -> (&'a Auth, &'static str) {
        if request.auth.mode != AuthMode::Inherit {
            return (&request.auth, "request");
        }
        for folder in self.folders.iter().rev() {
            // A folder without its own auth passes the collection's on.
            if !matches!(
                folder.defaults.auth.mode,
                AuthMode::Inherit | AuthMode::None
            ) {
                return (&folder.defaults.auth, "folder");
            }
        }
        (&self.collection.defaults.auth, "collection")
    }
}

/// A request ready to send.
#[derive(Debug, Clone, Default)]
pub struct Prepared {
    pub wire: WireRequest,
    pub options: Options,
    /// OAuth 2 needs a token first (the configuration, interpolated).
    pub oauth2: Option<OAuth2>,
    /// Digest: user and password, for the server's challenge.
    pub digest: Option<(String, String)>,
    /// NTLM: the credentials for the handshake the transport does.
    pub ntlm: Option<crate::ntlm::Credentials>,
    /// AWS v4: the keys the request was signed with (Copy as cURL).
    pub aws: Option<crate::aws::Config>,
    /// What the IDE could not do (an auth or body it does not support).
    pub warnings: Vec<String>,
    /// The request's own HTTP version (its `httpVersion` setting).
    pub http_version: Option<crate::client::HttpVersion>,
}

/// Replaces the `:name` segments of the URL's path.
fn path_params(url: &str, params: &[KeyValue], vars: &Vars) -> String {
    if params.is_empty() {
        return url.to_string();
    }
    let split = url.find(['?', '#']).unwrap_or(url.len());
    let (path, rest) = url.split_at(split);
    let replaced: Vec<String> = path
        .split('/')
        .map(|segment| match segment.strip_prefix(':') {
            Some(name) => params
                .iter()
                .find(|p| p.name == name)
                .map(|p| {
                    percent_encoding::utf8_percent_encode(
                        &vars.interpolate(&p.value),
                        percent_encoding::NON_ALPHANUMERIC,
                    )
                    .to_string()
                })
                .unwrap_or_else(|| segment.to_string()),
            None => segment.to_string(),
        })
        .collect();
    format!("{}{rest}", replaced.join("/"))
}

/// The URL as it will be sent: variables, path parameters, a scheme when
/// it has none.
pub fn final_url(request: &Request, vars: &Vars) -> Result<Url, String> {
    let url = vars.interpolate(request.url.trim());
    let url = path_params(&url, &request.path, vars);
    if url.is_empty() {
        return Err("Enter a URL".into());
    }
    let url = if url.contains("://") {
        url
    } else {
        format!("http://{url}")
    };
    let unresolved = vars.unresolved(&url);
    if !unresolved.is_empty() {
        return Err(format!(
            "No value for {} in the URL",
            unresolved
                .iter()
                .map(|n| format!("{{{{{n}}}}}"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    Url::parse(&url).map_err(|e| format!("Invalid URL {url}: {e}"))
}

/// A content type for a file, from its extension.
pub fn guess_content_type(path: &str) -> &'static str {
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "json" => "application/json",
        "xml" => "application/xml",
        "txt" | "log" | "md" | "csv" => "text/plain",
        "html" | "htm" => "text/html",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
}

/// A file of a body: absolute, or relative to the collection.
pub fn resolve_file(root: &Path, path: &str) -> PathBuf {
    let p = Path::new(path);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        root.join(p)
    }
}

/// A multipart body with a random boundary.
pub fn multipart(
    fields: &[MultipartField],
    vars: &Vars,
    root: &Path,
) -> Result<(String, Vec<u8>), String> {
    let boundary = format!(
        "----PHPIDEFormBoundary{}",
        crate::vars::random_string(16, false)
    );
    let mut body = Vec::new();
    for field in fields.iter().filter(|f| f.enabled) {
        let name = vars.interpolate(&field.name).replace('"', "%22");
        if field.is_file {
            for file in &field.files {
                let path = resolve_file(root, &vars.interpolate(file));
                let data = std::fs::read(&path)
                    .map_err(|e| format!("Could not read {}: {e}", path.display()))?;
                let file_name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().replace('"', "%22"))
                    .unwrap_or_default();
                let content_type = if field.content_type.is_empty() {
                    guess_content_type(&file_name).to_string()
                } else {
                    field.content_type.clone()
                };
                body.extend_from_slice(
                    format!(
                        "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"{file_name}\"\r\nContent-Type: {content_type}\r\n\r\n"
                    )
                    .as_bytes(),
                );
                body.extend_from_slice(&data);
                body.extend_from_slice(b"\r\n");
            }
        } else {
            let mut part =
                format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n");
            if !field.content_type.is_empty() {
                part.push_str(&format!("Content-Type: {}\r\n", field.content_type));
            }
            part.push_str("\r\n");
            body.extend_from_slice(part.as_bytes());
            body.extend_from_slice(vars.interpolate(&field.value).as_bytes());
            body.extend_from_slice(b"\r\n");
        }
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    Ok((format!("multipart/form-data; boundary={boundary}"), body))
}

/// `application/x-www-form-urlencoded` of the enabled pairs.
pub fn form_urlencoded(pairs: &[KeyValue], vars: &Vars) -> String {
    let mut form = url::form_urlencoded::Serializer::new(String::new());
    for kv in pairs.iter().filter(|kv| kv.enabled) {
        form.append_pair(&vars.interpolate(&kv.name), &vars.interpolate(&kv.value));
    }
    form.finish()
}

/// The body to send and its default content type.
pub fn body(
    request: &Request,
    vars: &Vars,
    root: &Path,
) -> Result<(Option<String>, Vec<u8>), String> {
    let b = &request.body;
    let text = |t: &str, ct: &str| Ok((Some(ct.to_string()), vars.interpolate(t).into_bytes()));
    match &b.mode {
        BodyMode::None => Ok((None, Vec::new())),
        BodyMode::Json => text(&b.json, "application/json"),
        BodyMode::Text => text(&b.text, "text/plain"),
        BodyMode::Xml => text(&b.xml, "application/xml"),
        BodyMode::Sparql => text(&b.sparql, "application/sparql-query"),
        BodyMode::FormUrlEncoded => Ok((
            Some("application/x-www-form-urlencoded".into()),
            form_urlencoded(&b.form_urlencoded, vars).into_bytes(),
        )),
        BodyMode::MultipartForm => {
            let (ct, body) = multipart(&b.multipart, vars, root)?;
            Ok((Some(ct), body))
        }
        BodyMode::GraphQl => {
            let variables = vars.interpolate(&b.graphql_variables);
            let variables: serde_json::Value = if variables.trim().is_empty() {
                serde_json::json!({})
            } else {
                serde_json::from_str(&variables)
                    .map_err(|e| format!("The GraphQL variables are not valid JSON: {e}"))?
            };
            let payload = serde_json::json!({
                "query": vars.interpolate(&b.graphql_query),
                "variables": variables,
            });
            Ok((
                Some("application/json".into()),
                payload.to_string().into_bytes(),
            ))
        }
        BodyMode::File => {
            let Some(file) = b.files.iter().find(|f| f.selected).or(b.files.first()) else {
                return Ok((None, Vec::new()));
            };
            let path = resolve_file(root, &vars.interpolate(&file.path));
            let data = std::fs::read(&path)
                .map_err(|e| format!("Could not read {}: {e}", path.display()))?;
            let ct = if file.content_type.is_empty() {
                guess_content_type(&file.path).to_string()
            } else {
                file.content_type.clone()
            };
            Ok((Some(ct), data))
        }
        BodyMode::Other(mode) => Err(format!("The body mode \"{mode}\" is not supported")),
    }
}

/// `Basic …` for a user and password.
pub fn basic_auth(user: &str, password: &str) -> String {
    use base64::Engine;
    format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}"))
    )
}

/// The OAuth 2 configuration with its variables replaced.
pub fn interpolate_oauth2(o: &OAuth2, vars: &Vars) -> OAuth2 {
    let i = |s: &str| vars.interpolate(s);
    OAuth2 {
        grant_type: o.grant_type.clone(),
        callback_url: i(&o.callback_url),
        authorization_url: i(&o.authorization_url),
        access_token_url: i(&o.access_token_url),
        refresh_token_url: i(&o.refresh_token_url),
        username: i(&o.username),
        password: i(&o.password),
        client_id: i(&o.client_id),
        client_secret: i(&o.client_secret),
        scope: i(&o.scope),
        state: i(&o.state),
        token_header_prefix: i(&o.token_header_prefix),
        token_query_key: i(&o.token_query_key),
        ..o.clone()
    }
}

/// Everything but the OAuth 2 token: the caller fetches it (it may need
/// the network and the browser) and applies it with
/// [`crate::oauth2::apply`].
pub fn prepare(request: &Request, ctx: &Context, vars: &Vars) -> Result<Prepared, String> {
    let mut prepared = Prepared::default();
    let mut url = final_url(request, vars)?;

    // Headers: the collection's, the folders', the request's (each one
    // replacing the one before with the same name).
    let mut headers: Vec<(String, String)> = Vec::new();
    let layers = std::iter::once(&ctx.collection.defaults.headers)
        .chain(ctx.folders.iter().map(|f| &f.defaults.headers))
        .chain(std::iter::once(&request.headers));
    for layer in layers {
        for kv in layer
            .iter()
            .filter(|kv| kv.enabled && !kv.name.trim().is_empty())
        {
            let name = vars.interpolate(kv.name.trim());
            headers.retain(|(n, _)| !n.eq_ignore_ascii_case(&name));
            headers.push((name, vars.interpolate(&kv.value)));
        }
    }

    // Auth.
    let (auth, _) = ctx.effective_auth(request);
    let set = |headers: &mut Vec<(String, String)>, name: &str, value: String| {
        headers.retain(|(n, _)| !n.eq_ignore_ascii_case(name));
        headers.push((name.to_string(), value));
    };
    match &auth.mode {
        AuthMode::None | AuthMode::Inherit => {}
        AuthMode::Basic => {
            let c = auth.basic.clone().unwrap_or_default();
            set(
                &mut headers,
                "Authorization",
                basic_auth(
                    &vars.interpolate(&c.username),
                    &vars.interpolate(&c.password),
                ),
            );
        }
        AuthMode::Bearer => {
            let token = vars.interpolate(auth.bearer.as_deref().unwrap_or(""));
            set(&mut headers, "Authorization", format!("Bearer {token}"));
        }
        AuthMode::ApiKey => {
            let key = auth.apikey.clone().unwrap_or_default();
            let (name, value) = (vars.interpolate(&key.key), vars.interpolate(&key.value));
            if !name.is_empty() {
                if key.placement == "queryparams" {
                    url.query_pairs_mut().append_pair(&name, &value);
                } else {
                    set(&mut headers, &name, value);
                }
            }
        }
        AuthMode::OAuth2 => {
            prepared.oauth2 = Some(interpolate_oauth2(
                &auth.oauth2.clone().unwrap_or_default(),
                vars,
            ));
        }
        AuthMode::Digest => {
            let c = auth.digest.clone().unwrap_or_default();
            prepared.digest = Some((vars.interpolate(&c.username), vars.interpolate(&c.password)));
        }
        // They sign the request as it goes (below).
        AuthMode::Ntlm
        | AuthMode::AwsV4
        | AuthMode::OAuth1
        | AuthMode::Wsse
        | AuthMode::EdgeGrid => {}
        AuthMode::Other(mode) => prepared.warnings.push(format!(
            "The auth mode \"{mode}\" is not supported: the request goes without it"
        )),
    }

    // Body.
    let (content_type, data) = body(request, vars, &ctx.root)?;
    if let Some(ct) = content_type {
        if !headers
            .iter()
            .any(|(n, _)| n.eq_ignore_ascii_case("content-type"))
        {
            headers.push(("Content-Type".into(), ct));
        } else if ct.starts_with("multipart/form-data") {
            // The boundary must be the one in the body.
            set(&mut headers, "Content-Type", ct);
        }
    }

    // Settings.
    let s = &request.settings;
    prepared.http_version = s
        .http_version
        .as_deref()
        .and_then(crate::client::HttpVersion::parse);
    prepared.options = Options {
        timeout: s
            .timeout
            .filter(|ms| *ms > 0)
            .map(|ms| Duration::from_millis(ms as u64)),
        follow_redirects: s.follow_redirects.unwrap_or(true),
        max_redirects: s.max_redirects.map(|n| n.max(0) as u32).unwrap_or(5),
        ..Options::default()
    };
    prepared.wire = WireRequest {
        method: request.method.trim().to_uppercase(),
        url: url.to_string(),
        headers,
        body: data,
    };
    if prepared.wire.method.is_empty() {
        prepared.wire.method = "GET".into();
    }
    // WSSE, OAuth 1, AWS v4 and EdgeGrid sign the final request; NTLM
    // leaves its credentials to the transport (L-25).
    let signing = crate::sign::Signing {
        vars,
        root: &ctx.root,
    };
    let signed = crate::sign::apply(auth, &signing, &mut prepared.wire, &mut prepared.warnings)?;
    (prepared.ntlm, prepared.aws) = (signed.ntlm, signed.aws);
    Ok(prepared)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collection::create_collection;
    use crate::ops;

    fn kv(name: &str, value: &str) -> KeyValue {
        KeyValue::new(name, value)
    }

    #[test]
    fn inheritance_variables_and_auth() {
        let dir = std::env::temp_dir().join(format!("phpide-http-prepare-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        let root = dir.join("api");
        let c = create_collection(&root, "API", Format::Yaml).unwrap();
        // Collection: a header and bearer auth.
        let mut doc =
            crate::yaml::parse(&std::fs::read_to_string(root.join("opencollection.yml")).unwrap())
                .unwrap();
        let old = crate::yaml_map::read_collection(&doc);
        let mut new = old.clone();
        new.defaults.headers.push(kv("X-Client", "ide"));
        new.defaults.headers.push(kv("X-Trace", "collection"));
        new.defaults.auth.mode = AuthMode::Bearer;
        new.defaults.auth.bearer = Some("{{token}}".into());
        new.defaults.vars_req.push(Variable::new("version", "v1"));
        crate::yaml_map::write_collection(&mut doc, &old, &new);
        std::fs::write(root.join("opencollection.yml"), crate::yaml::emit(&doc)).unwrap();
        // A folder that overrides a header and a variable.
        let users = ops::create_folder(&c, &root, "Users").unwrap();
        let mut folder = File::<Folder>::open(Format::Yaml, &users.join("folder.yml")).unwrap();
        folder.value.defaults.headers.push(kv("X-Trace", "folder"));
        folder.value.defaults.auth.mode = AuthMode::Inherit;
        folder
            .value
            .defaults
            .vars_req
            .push(Variable::new("version", "v2"));
        folder.save(&users.join("folder.yml")).unwrap();
        // An environment with a secret, and the collection's .env.
        std::fs::create_dir_all(root.join("environments")).unwrap();
        let env = Environment {
            name: "Local".into(),
            color: String::new(),
            vars: vec![
                EnvVar::new("base", "{{process.env.HOST}}"),
                EnvVar {
                    secret: true,
                    ..EnvVar::new("token", "")
                },
            ],
        };
        File::new(Format::Yaml, env)
            .save(&root.join("environments/Local.yml"))
            .unwrap();
        std::fs::write(root.join(".env"), "HOST=http://127.0.0.1:9\n").unwrap();
        let mut secrets = Secrets::load(&dir);
        secrets.set(&root, "Local", "token", Some("t0k3n")).unwrap();
        // The request.
        let c = Collection::load(&root).unwrap();
        let mut request = Request::new("Get user", "get", "{{base}}/{{version}}/users/:id?full=1");
        request.path.push(kv("id", "a b"));
        request.headers.push(kv("Accept", "application/json"));
        request.auth.mode = AuthMode::Inherit;
        request.body.mode = BodyMode::Json;
        request.body.json = "{\"v\": \"{{version}}\"}".into();
        let file = ops::create_request(&c, &users, request.clone()).unwrap();
        let ctx = Context::load(&c, &file, Some("Local"), &Secrets::load(&dir));
        let vars = ctx.vars(&request);
        assert!(vars.is_secret("token"));
        let p = prepare(&request, &ctx, &vars).unwrap();
        assert_eq!(p.wire.url, "http://127.0.0.1:9/v2/users/a%20b?full=1");
        let h = |n: &str| crate::client::header(&p.wire.headers, n).map(str::to_string);
        assert_eq!(h("x-client").as_deref(), Some("ide"));
        assert_eq!(h("x-trace").as_deref(), Some("folder"));
        assert_eq!(h("authorization").as_deref(), Some("Bearer t0k3n"));
        assert_eq!(h("content-type").as_deref(), Some("application/json"));
        assert_eq!(p.wire.body, b"{\"v\": \"v2\"}");
        // Without the environment the URL cannot be built.
        let bare = Context::load(&c, &file, None, &Secrets::default());
        let err = prepare(&request, &bare, &bare.vars(&request)).unwrap_err();
        assert_eq!(err, "No value for {{base}} in the URL");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn bodies_and_auth_modes() {
        let ctx = Context::default();
        let mut vars = Vars::new();
        vars.push(
            Scope::Request,
            vec![("u".into(), "ana".into()), ("n".into(), "7".into())],
        );
        let mut r = Request::new("r", "post", "example.test/x");
        r.body.mode = BodyMode::FormUrlEncoded;
        r.body.form_urlencoded = vec![
            kv("user", "{{u}}"),
            kv("q", "a&b c"),
            KeyValue {
                enabled: false,
                ..kv("off", "1")
            },
        ];
        r.auth.mode = AuthMode::Basic;
        r.auth.basic = Some(Credentials {
            username: "{{u}}".into(),
            password: "p:w".into(),
        });
        let p = prepare(&r, &ctx, &vars).unwrap();
        assert_eq!(p.wire.url, "http://example.test/x");
        assert_eq!(p.wire.body, b"user=ana&q=a%26b+c");
        assert_eq!(
            crate::client::header(&p.wire.headers, "authorization"),
            Some("Basic YW5hOnA6dw==")
        );
        // GraphQL.
        r.body.mode = BodyMode::GraphQl;
        r.body.graphql_query = "query { user(id: {{n}}) { name } }".into();
        r.body.graphql_variables = "{\"n\": {{n}}}".into();
        let p = prepare(&r, &ctx, &vars).unwrap();
        let sent: serde_json::Value = serde_json::from_slice(&p.wire.body).unwrap();
        assert_eq!(sent["query"], "query { user(id: 7) { name } }");
        assert_eq!(sent["variables"]["n"], 7);
        r.body.graphql_variables = "{nope".into();
        assert!(prepare(&r, &ctx, &vars)
            .unwrap_err()
            .contains("not valid JSON"));
        // Multipart with a file.
        let dir =
            std::env::temp_dir().join(format!("phpide-http-multipart-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "file body").unwrap();
        let ctx = Context {
            root: dir.clone(),
            ..Context::default()
        };
        r.body.mode = BodyMode::MultipartForm;
        r.body.multipart = vec![
            MultipartField {
                name: "title".into(),
                value: "{{u}}".into(),
                enabled: true,
                ..MultipartField::default()
            },
            MultipartField {
                name: "doc".into(),
                files: vec!["a.txt".into()],
                is_file: true,
                enabled: true,
                ..MultipartField::default()
            },
        ];
        r.headers.push(kv("Content-Type", "multipart/form-data"));
        let p = prepare(&r, &ctx, &vars).unwrap();
        let ct = crate::client::header(&p.wire.headers, "content-type")
            .unwrap()
            .to_string();
        let boundary = ct.split("boundary=").nth(1).unwrap();
        let text = String::from_utf8(p.wire.body.clone()).unwrap();
        assert!(
            text.starts_with(&format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"title\"\r\n\r\nana\r\n"
            )),
            "{text}"
        );
        assert!(text.contains(
            "name=\"doc\"; filename=\"a.txt\"\r\nContent-Type: text/plain\r\n\r\nfile body\r\n"
        ));
        assert!(text.ends_with(&format!("--{boundary}--\r\n")));
        std::fs::remove_dir_all(&dir).unwrap();
        // API key in the query; OAuth 2 left to the caller.
        let mut r = Request::new("r", "get", "http://h/p?a=1");
        r.auth.mode = AuthMode::ApiKey;
        r.auth.apikey = Some(ApiKey {
            key: "key".into(),
            value: "{{n}}".into(),
            placement: "queryparams".into(),
        });
        assert_eq!(
            prepare(&r, &Context::default(), &vars).unwrap().wire.url,
            "http://h/p?a=1&key=7"
        );
        r.auth.mode = AuthMode::OAuth2;
        r.auth.oauth2 = Some(OAuth2 {
            client_id: "{{u}}".into(),
            ..OAuth2::default()
        });
        let p = prepare(&r, &Context::default(), &vars).unwrap();
        assert_eq!(p.oauth2.unwrap().client_id, "ana");
        r.auth.mode = AuthMode::Digest;
        r.auth.digest = Some(Credentials {
            username: "{{u}}".into(),
            password: "pw".into(),
        });
        let p = prepare(&r, &Context::default(), &vars).unwrap();
        assert!(p.warnings.is_empty());
        assert_eq!(p.digest, Some(("ana".into(), "pw".into())));
        r.auth.mode = AuthMode::Other("hawk".into());
        assert_eq!(
            prepare(&r, &Context::default(), &vars)
                .unwrap()
                .warnings
                .len(),
            1
        );
        // AWS without keys goes unsigned, with a warning, as in Bruno.
        r.auth.mode = AuthMode::AwsV4;
        let p = prepare(&r, &Context::default(), &vars).unwrap();
        assert_eq!(p.warnings.len(), 1, "{:?}", p.warnings);
        assert!(p.wire.header("authorization").is_none());
    }
}
