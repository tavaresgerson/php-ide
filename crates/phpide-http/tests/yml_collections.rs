//! OpenCollection YAML from Bruno's fixtures (`data/bruno/yml`), and the
//! same model through both formats.

use std::path::{Path, PathBuf};

use phpide_http::bru::BruDoc;
use phpide_http::model::*;
use phpide_http::{bru_map, yaml, yaml_map};

fn files(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files(&path, ext, out);
        } else if path.extension().is_some_and(|e| e == ext) {
            out.push(path);
        }
    }
}

fn data(sub: &str, ext: &str) -> Vec<(PathBuf, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data/bruno")
        .join(sub);
    let mut paths = Vec::new();
    files(&root, ext, &mut paths);
    paths.sort();
    paths
        .into_iter()
        .map(|p| (p.clone(), std::fs::read_to_string(&p).unwrap()))
        .collect()
}

fn kind(path: &Path) -> &'static str {
    match path.file_name().unwrap().to_str().unwrap() {
        "opencollection.yml" => "collection",
        "folder.yml" => "folder",
        _ if path.parent().is_some_and(|p| p.ends_with("environments")) => "environment",
        _ => "request",
    }
}

/// Every fixture reads; reading and writing what was read changes nothing;
/// the ones Bruno wrote (blank lines between the blocks) come back byte for
/// byte from the tree.
#[test]
fn fixtures_read_and_write_back() {
    let files = data("yml", "yml");
    assert!(files.len() > 30, "{}", files.len());
    let mut bruno_written = 0;
    for (path, text) in &files {
        let doc = yaml::parse(text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let mut written = doc.clone();
        match kind(path) {
            "request" => {
                let r = yaml_map::read_request(&doc);
                yaml_map::write_request(&mut written, &r, &r.clone());
            }
            "folder" => {
                let f = yaml_map::read_folder(&doc);
                yaml_map::write_folder(&mut written, &f, &f.clone());
            }
            "collection" => {
                let c = yaml_map::read_collection(&doc);
                yaml_map::write_collection(&mut written, &c, &c.clone());
            }
            _ => {
                let e = yaml_map::read_environment(&doc, "x");
                yaml_map::write_environment(&mut written, &e, &e.clone());
            }
        }
        assert_eq!(written, doc, "{}", path.display());
        if yaml::emit(&doc) == *text {
            bruno_written += 1;
        }
    }
    eprintln!(
        "{bruno_written} of {} written back byte for byte",
        files.len()
    );
    assert!(bruno_written * 2 > files.len(), "{bruno_written}");
}

/// A request written from scratch is the tree Bruno wrote.
#[test]
fn requests_written_from_scratch_match_bruno() {
    let mut same = 0;
    let mut differ = Vec::new();
    for (path, text) in data("yml", "yml")
        .iter()
        .filter(|(p, _)| kind(p) == "request")
    {
        let doc = yaml::parse(text).unwrap();
        let r = yaml_map::read_request(&doc);
        if matches!(r.auth.mode, AuthMode::Other(_)) {
            continue; // Modes the IDE does not know are kept, not written.
        }
        let mut fresh = yaml::Node::map();
        yaml_map::write_request(&mut fresh, &Request::default(), &r);
        // Bruno writes every setting since 3.x (`forwardAuthorizationHeader`
        // too); some fixtures come from before that.
        let mut doc = doc;
        doc.remove("settings");
        fresh.remove("settings");
        if yaml::emit(&fresh) == yaml::emit(&doc) {
            same += 1;
        } else {
            differ.push(format!(
                "{}\n--- bruno\n{}\n--- ide\n{}",
                path.display(),
                yaml::emit(&doc),
                yaml::emit(&fresh)
            ));
        }
    }
    assert!(
        differ.is_empty(),
        "{same} same, {} differ:\n{}",
        differ.len(),
        differ.join("\n\n")
    );
    assert!(same >= 6, "{same}");
}

#[test]
fn an_edit_changes_only_its_part() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data/bruno/yml/auth-oauth2/AuthorizationCode.yml");
    let text = std::fs::read_to_string(path).unwrap();
    let mut doc = yaml::parse(&text).unwrap();
    let old = yaml_map::read_request(&doc);
    let mut new = old.clone();
    new.headers.push(KeyValue::new("X-Trace", "on"));
    new.tests = "test(\"ok\", () => {\n  expect(res.status).to.equal(200);\n});".into();
    yaml_map::write_request(&mut doc, &old, &new);
    let written = yaml::emit(&doc);
    assert_eq!(yaml_map::read_request(&yaml::parse(&written).unwrap()), new);
    // The original lines are all there, in order, with the new ones between.
    let mut lines = written.lines();
    for line in text.lines() {
        assert!(
            lines.any(|l| l == line),
            "{line:?} missing or out of order in:\n{written}"
        );
    }
    assert!(
        written.contains("  headers:\n    - name: X-Trace\n      value: on\n"),
        "{written}"
    );
}

/// What `.bru` and YAML both hold, so a request converted between them can be
/// compared: the body and credentials that are used, without `.bru`-only
/// annotations.
fn portable(r: &Request) -> Request {
    let mut r = r.clone();
    let body = std::mem::take(&mut r.body);
    r.body.mode = body.mode.clone();
    match body.mode {
        BodyMode::Json => r.body.json = body.json,
        BodyMode::Text => r.body.text = body.text,
        BodyMode::Xml => r.body.xml = body.xml,
        BodyMode::Sparql => r.body.sparql = body.sparql,
        BodyMode::FormUrlEncoded => r.body.form_urlencoded = body.form_urlencoded,
        BodyMode::MultipartForm => r.body.multipart = body.multipart,
        BodyMode::File => r.body.files = body.files,
        BodyMode::GraphQl => {
            (r.body.graphql_query, r.body.graphql_variables) =
                (body.graphql_query, body.graphql_variables)
        }
        _ => {}
    }
    let auth = std::mem::take(&mut r.auth);
    r.auth.mode = auth.mode.clone();
    match auth.mode {
        // A mode without its block in .bru has empty credentials.
        AuthMode::Basic => r.auth.basic = Some(auth.basic.unwrap_or_default()),
        AuthMode::Bearer => r.auth.bearer = Some(auth.bearer.unwrap_or_default()),
        AuthMode::ApiKey => r.auth.apikey = Some(auth.apikey.unwrap_or_default()),
        AuthMode::Digest => r.auth.digest = Some(auth.digest.unwrap_or_default()),
        AuthMode::OAuth2 => r.auth.oauth2 = Some(auth.oauth2.unwrap_or_default()),
        _ => {}
    }
    let typed = |a: &mut Vec<String>| {
        a.retain(|x| matches!(x.as_str(), "@number" | "@boolean" | "@object"))
    };
    for kv in r
        .query
        .iter_mut()
        .chain(r.path.iter_mut())
        .chain(r.headers.iter_mut())
        .chain(r.body.form_urlencoded.iter_mut())
    {
        kv.annotations.clear();
    }
    for f in &mut r.body.multipart {
        f.annotations.clear();
    }
    for f in &mut r.body.files {
        f.annotations.clear();
    }
    for v in r.vars_req.iter_mut() {
        typed(&mut v.annotations);
    }
    for v in r.vars_res.iter_mut() {
        v.annotations.clear();
    }
    for a in &mut r.assertions {
        a.annotations.clear();
        // A bare value means `eq`; YAML always names the operator.
        let (op, value) = a.operator();
        a.value = Assertion::compose(op, value);
    }
    // YAML always has settings; .bru leaves the defaults out.
    r.settings = Settings::default();
    r.seq = r.seq.filter(|s| *s != 0);
    r
}

/// Bruno's `.bru` test collection converted to YAML and read back gives the
/// same requests (what Bruno's own migration to YAML does).
#[test]
fn bru_requests_through_yaml() {
    let mut count = 0;
    for (path, text) in data("bru", "bru") {
        let name = path.file_name().unwrap().to_str().unwrap();
        if name == "collection.bru"
            || name == "folder.bru"
            || path.parent().is_some_and(|p| p.ends_with("environments"))
        {
            continue;
        }
        let r = bru_map::read_request(&BruDoc::parse(&text).unwrap());
        if matches!(r.auth.mode, AuthMode::Other(_))
            || matches!(r.body.mode, BodyMode::Other(_))
            || r.kind != "http" && r.kind != "graphql"
        {
            continue;
        }
        let mut doc = yaml::Node::map();
        yaml_map::write_request(&mut doc, &Request::default(), &r);
        let back = yaml_map::read_request(&yaml::parse(&yaml::emit(&doc)).unwrap());
        let (a, b) = (
            format!("{:#?}", portable(&r)),
            format!("{:#?}", portable(&back)),
        );
        if a != b {
            let line = a
                .lines()
                .zip(b.lines())
                .position(|(x, y)| x != y)
                .unwrap_or(0);
            panic!(
                "{}: .bru {:?} / YAML {:?}\n{}",
                path.display(),
                a.lines().nth(line),
                b.lines().nth(line),
                yaml::emit(&doc)
            );
        }
        count += 1;
    }
    assert!(count > 150, "{count}");
}

#[test]
fn environments_in_both_formats() {
    let env = Environment {
        name: "Local".into(),
        color: "#22aa44".into(),
        vars: vec![
            EnvVar::new("host", "http://localhost:8080"),
            EnvVar {
                enabled: false,
                ..EnvVar::new("old", "x")
            },
            EnvVar {
                secret: true,
                ..EnvVar::new("token", "")
            },
        ],
    };
    let mut bru = BruDoc::default();
    bru_map::write_environment(&mut bru, &Environment::default(), &env);
    let text = bru.render();
    assert_eq!(text, "vars {\n  host: http://localhost:8080\n  ~old: x\n}\nvars:secret [\n  token\n]\ncolor: #22aa44\n");
    assert_eq!(
        bru_map::read_environment(&BruDoc::parse(&text).unwrap(), "Local"),
        env
    );

    let mut doc = yaml::Node::map();
    yaml_map::write_environment(&mut doc, &Environment::default(), &env);
    let text = yaml::emit(&doc);
    assert_eq!(
        text,
        "name: Local\ncolor: \"#22aa44\"\nvariables:\n  - name: host\n    value: http://localhost:8080\n  - name: old\n    value: x\n    disabled: true\n  - secret: true\n    name: token\n"
    );
    assert_eq!(
        yaml_map::read_environment(&yaml::parse(&text).unwrap(), "x"),
        env
    );
}
