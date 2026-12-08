//! GraphQL validation against graphql-js 16.15 itself: every case in
//! `data/graphql-js.json` was answered by graphql-js (`data/graphql-js.mjs`
//! regenerates it). A query must get the same errors in the same order
//! (`validate` with its `specifiedRules`), each at the same line and
//! column; variables, the same `coerceVariableValues` messages.

use phpide_http::graphql::Schema;
use serde_json::Value;

fn line_column(text: &str, at: usize) -> (u64, u64) {
    let before = &text[..at];
    let line = before.matches('\n').count() + 1;
    let column = before.rsplit('\n').next().unwrap_or("").chars().count() + 1;
    (line as u64, column as u64)
}

#[test]
fn validation_and_variables_say_what_graphql_js_says() {
    let data: Value = serde_json::from_str(include_str!("data/graphql-js.json")).unwrap();
    assert_eq!(data["version"], "16.15.0");
    let schemas: Vec<(String, Schema)> = data["schemas"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, sdl)| (k.clone(), Schema::from_sdl(sdl.as_str().unwrap()).unwrap()))
        .collect();
    let cases = data["cases"].as_array().unwrap();
    assert!(cases.len() > 100, "{} cases", cases.len());
    let mut failures = Vec::new();
    for case in cases {
        let schema = &schemas
            .iter()
            .find(|(k, _)| case["schema"] == k.as_str())
            .unwrap()
            .1;
        let query = case["query"].as_str().unwrap();
        let (ours, theirs) = match case["variables"].as_str() {
            Some(json) => (
                schema
                    .validate_variables(query, json)
                    .into_iter()
                    .map(|d| Value::from(d.message))
                    .collect::<Vec<_>>(),
                case["errors"].as_array().unwrap().clone(),
            ),
            None => (
                schema
                    .validate(query)
                    .into_iter()
                    .map(|d| {
                        let (line, column) = line_column(query, d.start);
                        serde_json::json!([d.message, line, column])
                    })
                    .collect(),
                case["errors"].as_array().unwrap().clone(),
            ),
        };
        if ours != theirs {
            failures.push(format!(
                "{query} {}\n  graphql-js: {theirs:?}\n  IDE:        {ours:?}",
                case["variables"].as_str().unwrap_or("")
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} differ:\n{}",
        failures.len(),
        cases.len(),
        failures.join("\n")
    );
}
