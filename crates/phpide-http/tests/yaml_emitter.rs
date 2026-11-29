//! The YAML emitter against Bruno's own output: every document in
//! `data/yaml-emitter.txt` was written by the `yaml` npm library 2.9 with
//! Bruno's options (`data/yaml-emitter.mjs` regenerates it), and must come
//! back byte for byte after being read.

use phpide_http::yaml;

fn cases() -> Vec<(String, String)> {
    let data = include_str!("data/yaml-emitter.txt");
    data.split("\u{1e}\n")
        .filter(|chunk| !chunk.is_empty())
        .map(|chunk| {
            let (head, body) = chunk.split_once('\n').expect("a case header");
            let name = head.strip_prefix("=== ").expect("=== name").to_string();
            (name, body.to_string())
        })
        .collect()
}

#[test]
fn bruno_documents_read_and_write_back_unchanged() {
    let cases = cases();
    assert!(cases.len() > 150, "{} cases", cases.len());
    let mut failures = Vec::new();
    for (name, text) in &cases {
        match yaml::parse(text) {
            Ok(node) => {
                let written = yaml::emit(&node);
                if &written != text {
                    failures.push(format!(
                        "{name}:\n--- expected\n{text:?}\n--- written\n{written:?}"
                    ));
                }
            }
            Err(e) => failures.push(format!("{name}: {e}")),
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} differ:\n{}",
        failures.len(),
        cases.len(),
        failures.join("\n\n")
    );
}
