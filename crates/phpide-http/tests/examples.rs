//! Response examples ("Save as Example") in both formats: read as Bruno
//! writes them, written back untouched while they do not change, and a new
//! one added after the others.

use phpide_http::bru::BruDoc;
use phpide_http::model::*;
use phpide_http::{bru_map, yaml, yaml_map};

/// Two examples as Bruno writes them (`bruno-lang` 0.42 fixtures).
const BRU: &str = "meta {\n  name: Users\n  type: http\n  seq: 1\n}\n\nget {\n  url: https://api.example.com/users\n  body: none\n  auth: none\n}\n\nexample {\n  name: Found\n  description: One user\n  \n  request: {\n    url: https://api.example.com/users/123\n    method: get\n    mode: none\n    headers: {\n      accept: application/json\n    }\n  }\n  \n  response: {\n    headers: {\n      content-type: application/json\n    }\n  \n    status: {\n      code: 200\n      text: OK\n    }\n  \n    body: {\n      type: json\n      content: '''\n        {\n          \"id\": 123\n        }\n      '''\n    }\n  }\n}\n\nexample {\n  name: Missing\n  \n  request: {\n    url: https://api.example.com/users/999\n    method: get\n    mode: none\n  }\n  \n  response: {\n    status: {\n      code: 404\n      text: Not Found\n    }\n  \n    body: {\n      type: text\n      content: '''\n        no such user\n      '''\n    }\n  }\n}\n";

fn created() -> Example {
    Example {
        name: "Created".into(),
        description: String::new(),
        request: ExampleRequest {
            url: "https://api.example.com/users".into(),
            method: "POST".into(),
            headers: vec![KeyValue::new("Content-Type", "application/json")],
            body: Body {
                mode: BodyMode::Json,
                json: "{\"name\": \"Ana\"}".into(),
                ..Body::default()
            },
            ..ExampleRequest::default()
        },
        response: ExampleResponse {
            status: Some(201),
            status_text: "Created".into(),
            headers: vec![("location".into(), "/users/7".into())],
            body_type: "json".into(),
            body: "{\n  \"id\": 7\n}".into(),
        },
        source: None,
    }
}

#[test]
fn bru_examples_read_kept_and_added() {
    let doc = BruDoc::parse(BRU).unwrap();
    let request = bru_map::read_request(&doc);
    assert_eq!(request.examples.len(), 2);
    let (found, missing) = (&request.examples[0], &request.examples[1]);
    assert_eq!(
        (
            found.name.as_str(),
            found.response.status,
            found.response.body.as_str()
        ),
        ("Found", Some(200), "{\n  \"id\": 123\n}")
    );
    assert_eq!(
        found.request.headers,
        vec![KeyValue::new("accept", "application/json")]
    );
    assert_eq!(
        (
            missing.name.as_str(),
            missing.response.status,
            missing.response.status_text.as_str()
        ),
        ("Missing", Some(404), "Not Found")
    );
    assert_eq!(missing.response.body, "no such user");

    // Written as read: nothing changes.
    let mut same = doc.clone();
    bru_map::write_request(&mut same, &request, &request.clone());
    assert_eq!(same.render(), BRU);

    // A new example goes after the others, which stay as they were.
    let mut more = request.clone();
    more.examples.push(created());
    let mut written = doc.clone();
    bru_map::write_request(&mut written, &request, &more);
    let text = written.render();
    assert!(text.starts_with(BRU.trim_end()), "{text}");
    assert!(text.contains("example {\n  name: Created\n"), "{text}");
    let back = bru_map::read_request(&BruDoc::parse(&text).unwrap());
    assert_eq!(back.examples.len(), 3);
    assert_eq!(back.examples[2].content(), created());

    // Removing one keeps the other byte for byte.
    let mut fewer = request.clone();
    fewer.examples.remove(0);
    let mut written = doc.clone();
    bru_map::write_request(&mut written, &request, &fewer);
    let text = written.render();
    assert!(!text.contains("name: Found"));
    assert!(
        text.contains("example {\n  name: Missing\n  \n  request: {"),
        "{text}"
    );
}

#[test]
fn yaml_examples_written_as_bruno_filestore_and_read_back() {
    let mut request = Request::new("Users", "post", "https://api.example.com/users");
    request.examples.push(created());
    let mut doc = yaml::Node::map();
    yaml_map::write_request(&mut doc, &Request::default(), &request);
    let text = yaml::emit(&doc);
    assert!(
        text.contains(
            "examples:\n  - name: Created\n    request:\n      url: https://api.example.com/users\n      method: POST\n      headers:\n        - name: Content-Type\n          value: application/json\n      body:\n        type: json\n        data: '{\"name\": \"Ana\"}'\n    response:\n      status: 201\n      statusText: Created\n      headers:\n        - name: location\n          value: /users/7\n      body:\n        type: json\n        data: |-\n"
        ),
        "{text}"
    );
    let back = yaml_map::read_request(&yaml::parse(&text).unwrap());
    assert_eq!(back.examples.len(), 1);
    assert_eq!(back.examples[0].content(), created());

    // Unchanged examples keep their nodes (keys the IDE does not know too).
    let with_extra = text.replace("    response:\n", "    x-note: kept\n    response:\n");
    let doc = yaml::parse(&with_extra).unwrap();
    let read = yaml_map::read_request(&doc);
    let mut renamed = read.clone();
    renamed.name = "All users".into();
    let mut written = doc.clone();
    yaml_map::write_request(&mut written, &read, &renamed);
    assert!(yaml::emit(&written).contains("x-note: kept"));
}
