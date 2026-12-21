use std::path::PathBuf;

use serde_json::json;

use super::*;

#[test]
fn lenses_and_their_actions() {
    let refs = json!([
        { "uri": "file:///p/a.php", "range": { "start": { "line": 3, "character": 1 }, "end": { "line": 3, "character": 4 } } },
        { "uri": "file:///p/b.php", "range": { "start": { "line": 8, "character": 0 }, "end": { "line": 8, "character": 3 } } }
    ]);
    let answer = json!([
        { "range": { "start": { "line": 5, "character": 4 }, "end": { "line": 5, "character": 9 } },
          "command": { "title": "2 references", "command": "editor.action.showReferences",
                       "arguments": ["file:///p/a.php", { "line": 5, "character": 4 }, refs] } },
        { "range": { "start": { "line": 1, "character": 0 }, "end": { "line": 1, "character": 5 } },
          "data": { "id": 7 } }
    ]);
    let lenses = parse_lenses(&answer);
    assert_eq!(lenses.len(), 2);
    assert_eq!((lenses[0].line0, lenses[0].title.as_str()), (1, ""));
    assert!(lenses[0].command.is_none());
    assert_eq!(lenses[1].title, "2 references");
    match lens_action(lenses[1].command.as_ref().unwrap()) {
        LensAction::List(title, locations) => {
            assert_eq!(title, "2 references");
            assert_eq!(locations.len(), 2);
        }
        other => panic!("{other:?}"),
    }
    let one = json!({ "title": "1 implementation", "command": "editor.action.showReferences",
                      "arguments": ["file:///p/a.php", { "line": 0, "character": 0 }, [refs[0]]] });
    assert!(matches!(lens_action(&one), LensAction::Open(l) if l.line0 == 3));
    let pending = json!({ "title": "- references", "command": "" });
    assert_eq!(lens_action(&pending), LensAction::None);
    let custom = json!({ "title": "Run", "command": "phpantom.run", "arguments": [1] });
    assert!(matches!(lens_action(&custom), LensAction::Execute(_)));
}

/// Lenses near the view are resolved once it stands still, and only those.
#[test]
fn lenses_wait_for_the_view_and_stay_near_it() {
    let file = PathBuf::from("/p/a.php");
    let lens = |line: u64| {
        json!({ "range": { "start": { "line": line, "character": 0 },
                                             "end": { "line": line, "character": 1 } } })
    };
    let mut state = CodeLensState {
        current: Some((file.clone(), 1, parse_lenses(&json!([lens(10), lens(500)])))),
        ..Default::default()
    };
    let asked = std::cell::RefCell::new(Vec::new());
    let resolve = |raw: &Value| {
        asked
            .borrow_mut()
            .push(raw["range"]["start"]["line"].as_u64());
        mpsc::channel().1
    };
    let view = || Some((file.clone(), 0));
    state.resolve(Some(&file), view(), Some(0..=60), Some(resolve));
    assert!(asked.borrow().is_empty(), "the view had just moved");
    std::thread::sleep(LENS_SETTLE);
    state.resolve(Some(&file), view(), Some(0..=60), Some(resolve));
    assert_eq!(*asked.borrow(), [Some(10)], "only the lens in view");
}

/// A resolved lens takes the answer's title and command.
#[test]
fn a_resolved_lens_takes_its_command() {
    let mut lenses = parse_lenses(&json!([{ "range": { "start": { "line": 2, "character": 0 },
                                                      "end": { "line": 2, "character": 1 } } }]));
    let answer = json!({ "range": { "start": { "line": 2, "character": 0 }, "end": { "line": 2, "character": 1 } },
                         "command": { "title": "3 references", "command": "editor.action.showReferences" } });
    resolve_into(&mut lenses[0], answer);
    assert_eq!(lenses[0].title, "3 references");
    assert!(lenses[0].command.is_some());
}
