//! `.bru` files from Bruno's own test collection (`data/bruno/bru`).

use std::path::{Path, PathBuf};

use phpide_http::bru::BruDoc;
use phpide_http::bru_map;
use phpide_http::model::*;

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files(&path, out);
        } else if path.extension().is_some_and(|e| e == "bru") {
            out.push(path);
        }
    }
}

fn collection() -> Vec<(PathBuf, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/bruno/bru");
    let mut paths = Vec::new();
    files(&root, &mut paths);
    paths.sort();
    paths
        .into_iter()
        .map(|p| (p.clone(), std::fs::read_to_string(&p).unwrap()))
        .collect()
}

fn kind(path: &Path) -> &'static str {
    let name = path.file_name().unwrap().to_str().unwrap();
    if name == "collection.bru" || name == "folder.bru" {
        "folder"
    } else if path.parent().is_some_and(|p| p.ends_with("environments")) {
        "environment"
    } else {
        "request"
    }
}

#[test]
fn every_file_reads_and_writes_back_unchanged() {
    let files = collection();
    assert!(files.len() > 200, "{} files", files.len());
    for (path, text) in &files {
        let doc = BruDoc::parse(text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        assert_eq!(&doc.render(), text, "{}", path.display());
        // Writing what was read changes nothing.
        let mut written = doc.clone();
        match kind(path) {
            "request" => {
                let r = bru_map::read_request(&doc);
                bru_map::write_request(&mut written, &r, &r.clone());
            }
            "folder" => {
                let f = bru_map::read_folder(&doc);
                bru_map::write_folder(&mut written, &f, &f.clone());
            }
            _ => {
                let e = bru_map::read_environment(&doc, "x");
                bru_map::write_environment(&mut written, &e, &e.clone());
            }
        }
        assert_eq!(&written.render(), text, "{}", path.display());
    }
}

/// Whitespace that editors change and Bruno does not care about: spaces at
/// the end of lines, runs of blank lines, the final newline.
fn normalized(text: &str) -> String {
    let mut out = Vec::new();
    for line in text.lines().map(str::trim_end) {
        if line.is_empty() && out.last().is_some_and(|l: &&str| l.is_empty()) {
            continue;
        }
        out.push(line);
    }
    while out.last().is_some_and(|l| l.is_empty()) {
        out.pop();
    }
    out.join("\n")
}

/// A request written from scratch is the file Bruno wrote, for the requests
/// whose blocks the IDE knows (apart from whitespace edited by hand).
#[test]
fn requests_written_from_scratch_match_bruno() {
    let (mut exact, mut whitespace) = (0, 0);
    let mut differ = Vec::new();
    for (path, text) in collection().iter().filter(|(p, _)| kind(p) == "request") {
        let doc = BruDoc::parse(text).unwrap();
        let known = doc.blocks.iter().all(|b| {
            bru_map::REQUEST_ORDER.contains(&b.name.as_str())
                && !matches!(
                    b.name.as_str(),
                    "auth:awsv4"
                        | "auth:wsse"
                        | "auth:ntlm"
                        | "auth:oauth1"
                        | "auth:akamai-edgegrid"
                        | "grpc"
                        | "ws"
                        | "app"
                        | "metadata"
                        | "example"
                )
                && !b.name.starts_with("auth:oauth2:additional")
        });
        if !known {
            continue;
        }
        let r = bru_map::read_request(&doc);
        let mut fresh = BruDoc::default();
        bru_map::write_request(&mut fresh, &Request::default(), &r);
        let ide = fresh.render();
        if ide == *text {
            exact += 1;
        } else if normalized(&ide) == normalized(text) {
            whitespace += 1;
        } else {
            let (a, b) = (normalized(text), normalized(&ide));
            // A one-line value written by hand in a \'\'\' block: Bruno
            // itself writes it on one line when it saves the request.
            let line = a.split('\n').zip(b.split('\n')).find(|(x, y)| x != y);
            if line.is_some_and(|(x, y)| x.ends_with(": \'\'\'") && !y.contains("\'\'\'")) {
                whitespace += 1;
                continue;
            }
            let line = a
                .split('\n')
                .zip(b.split('\n'))
                .position(|(x, y)| x != y)
                .unwrap_or(0);
            differ.push(format!(
                "{} (line {}):\n  bruno {:?}\n  ide   {:?}",
                path.strip_prefix(env!("CARGO_MANIFEST_DIR"))
                    .unwrap()
                    .display(),
                line + 1,
                a.split('\n').nth(line),
                b.split('\n').nth(line)
            ));
        }
    }
    eprintln!(
        "from scratch: {exact} exact, {whitespace} apart from hand edits, {} different",
        differ.len()
    );
    assert!(differ.is_empty(), "{}", differ.join("\n"));
    assert!(exact > 130, "{exact}");
}

#[test]
fn an_edit_changes_only_its_block() {
    let text = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/bruno/bru/ping.bru"),
    )
    .unwrap();
    let mut doc = BruDoc::parse(&text).unwrap();
    let old = bru_map::read_request(&doc);
    let mut new = old.clone();
    new.headers.push(KeyValue::new("X-Trace", "on"));
    new.docs = "Checks the server.".into();
    bru_map::write_request(&mut doc, &old, &new);
    let written = doc.render();
    let again = bru_map::read_request(&BruDoc::parse(&written).unwrap());
    assert_eq!(again, new);
    // Every block of the original is still there, unchanged.
    for block in BruDoc::parse(&text).unwrap().blocks {
        assert!(
            written.contains(&block.source),
            "{} changed:\n{written}",
            block.name
        );
    }
    assert!(written.contains("headers {\n  X-Trace: on\n}"), "{written}");
    assert!(
        written.ends_with("docs {\n  Checks the server.\n}\n"),
        "{written}"
    );
}
