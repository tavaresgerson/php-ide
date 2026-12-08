//! Gate of L-28 and L-30 — where collections come from, and collection
//! runs with data and reports — against a local API
//! (`phpide_http::testing::TestServer::api`): collections at any depth and
//! inside another collection's folder, the folders skipped set in the
//! preferences, a collection opened from outside the project (and
//! remembered for it), a request dragged to a collection of the other
//! format (asked, then converted); the Runner with a CSV data file and a
//! JUnit report, the iterations in parallel, requests by tags and reports
//! without what Bruno leaves out (`bru run`'s options), the iterations in
//! the test tree, each check's duration, and the reports exported from
//! the Run tool window.

use std::path::{Path, PathBuf};

use eframe::egui;
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::Harness;
use phpide_http::collection::{create_collection, Collection, File, Format};
use phpide_http::model::*;
use phpide_http::ops;
use phpide_http::testing::TestServer;
use phpide_run::config::RunKind;
use phpide_run::session::SessionState;

use crate::toolwindows::ToolWindow;
use crate::ui_tests::{harness, step_until};
use crate::PhpIdeApp;

type H = Harness<'static, PhpIdeApp>;

fn click(h: &mut H, label: &str) {
    h.get_all_by_label(label)
        .last()
        .unwrap_or_else(|| panic!("nothing named {label}"))
        .click();
    h.run_steps(3);
}

fn button(h: &mut H, label: &str) {
    let node = h
        .get_all_by_label(label)
        .rfind(|node| node.accesskit_node().role() == egui::accesskit::Role::Button)
        .unwrap_or_else(|| panic!("no button {label}"));
    node.click();
    h.run_steps(3);
}

/// Replaces the text of the field named `label` drawn last.
fn fill(h: &mut H, label: &str, text: &str) {
    h.get_all_by_label(label)
        .last()
        .unwrap_or_else(|| panic!("no field {label}"))
        .click();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    for c in text.chars() {
        h.event(egui::Event::Text(c.to_string()));
    }
    h.run_steps(2);
}

fn no_unnamed_controls(h: &H, place: &str) {
    let unnamed = crate::gate_a11y::unnamed(h);
    assert!(
        unnamed.is_empty(),
        "controls without a name in {place}: {unnamed:#?}"
    );
}

fn bounds(h: &H, label: &str) -> egui::Rect {
    let b = h
        .get_all_by_label(label)
        .last()
        .unwrap_or_else(|| panic!("nothing named {label}"))
        .accesskit_node()
        .bounding_box()
        .unwrap_or_else(|| panic!("{label} has no bounds"));
    egui::Rect::from_min_max(
        egui::pos2(b.x0 as f32, b.y0 as f32),
        egui::pos2(b.x1 as f32, b.y1 as f32),
    )
}

/// Drags with the mouse from `from` to `to`, in small steps.
fn drag(h: &mut H, from: egui::Pos2, to: egui::Pos2) {
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    h.event(egui::Event::PointerMoved(from));
    h.run_steps(1);
    h.event(button(from, true));
    h.run_steps(1);
    for i in 1..=6 {
        h.event(egui::Event::PointerMoved(
            from + (to - from) * (i as f32 / 6.0),
        ));
        h.run_steps(1);
    }
    h.event(button(to, false));
    h.run_steps(3);
}

fn collection_row(h: &mut H, name: &str) {
    h.get_all_by_label(name)
        .find(|node| node.accesskit_node().toggled().is_some())
        .unwrap_or_else(|| panic!("no collection row {name}"))
        .click_secondary();
    h.run_steps(2);
}

fn names(h: &H) -> Vec<String> {
    h.state()
        .http
        .collections
        .iter()
        .map(|c| c.name.clone())
        .collect()
}

#[test]
fn gate_http_collections_anywhere_opened_and_moved() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("index.php"), "<?php\n").unwrap();
    // Deeper than the 6 levels there were; one inside another's folder.
    let deep = project.join("a/b/c/d/e/f/g/api");
    let shop = create_collection(&deep, "Deep Shop", Format::Yaml).unwrap();
    let mut defaults = Defaults::default();
    defaults.vars_req.push(Variable::new("base", "http://shop"));
    ops::set_collection_defaults(&shop, &defaults).unwrap();
    let shop = Collection::load(&deep).unwrap();
    let list =
        ops::create_request(&shop, &deep, Request::new("List", "get", "{{base}}/items")).unwrap();
    let inner = deep.join("inner");
    create_collection(&inner, "Inner", Format::Yaml).unwrap();
    create_collection(&project.join("tools/api"), "Tools", Format::Yaml).unwrap();
    // Outside the project.
    let outside = dir.path().join("elsewhere/legacy");
    let legacy = create_collection(&outside, "Legacy", Format::Bru).unwrap();
    ops::create_request(&legacy, &outside, Request::new("Ping", "get", "/ping")).unwrap();

    let mut h = harness(&project, Vec::new());
    h.state_mut().tw.set_visible(ToolWindow::Project, false);
    h.state_mut().tw.set_visible(ToolWindow::HttpClient, true);
    step_until(&mut h, "the scan", |h| {
        h.state().http.scanned && h.state().http.collections.len() == 3
    });
    assert_eq!(names(&h), ["Deep Shop", "Inner", "Tools"]);
    // The inner collection is not a folder of the outer one.
    assert!(h.state().http.collections[0]
        .entries
        .iter()
        .all(|e| !e.is_folder()));

    // The folders skipped are a preference: skipping "tools" rescans.
    crate::http_client::transport::open(h.state_mut());
    h.run_steps(3);
    click(&mut h, "Collections");
    no_unnamed_controls(&h, "the Collections preferences");
    fill(
        &mut h,
        "Folders not searched for collections",
        "vendor, node_modules, tools",
    );
    button(&mut h, "Save");
    assert!(h.state().http.prefs_dialog.is_none());
    assert_eq!(
        h.state().http.prefs.collections.excluded,
        ["vendor", "node_modules", "tools"]
    );
    step_until(&mut h, "the rescan", |h| {
        !h.state().http.scanning() && h.state().http.collections.len() == 2
    });
    assert_eq!(names(&h), ["Deep Shop", "Inner"]);

    // Open Collection…: a folder outside the project, kept for it.
    crate::http_client::open_collection(h.state_mut(), &outside);
    step_until(&mut h, "the opened collection", |h| {
        !h.state().http.scanning() && h.state().http.collections.len() == 3
    });
    assert_eq!(names(&h), ["Deep Shop", "Inner", "Legacy"]);
    assert_eq!(
        h.state().settings.http_collections_of(&project),
        std::slice::from_ref(&outside)
    );
    let detail = h
        .state()
        .http
        .rows()
        .into_iter()
        .find(|r| r.label == "Legacy")
        .unwrap()
        .detail;
    assert!(detail.ends_with("opened · Bru"), "{detail}");
    // Not a collection: refused.
    crate::http_client::open_collection(h.state_mut(), dir.path());
    assert!(h.state().http.status.contains("is not a collection"));

    // Drag a YAML request into the .bru collection: asked, then converted.
    h.state_mut().http.tree.expanded.insert(deep.clone());
    h.state_mut().http.tree.expanded.insert(outside.clone());
    h.run_steps(3);
    let from = bounds(&h, "List").center();
    let target = bounds(&h, "Ping");
    drag(
        &mut h,
        from,
        egui::pos2(target.center().x, target.top() + 3.0),
    );
    assert!(
        h.state().http.confirm_move.is_some(),
        "{}",
        h.state().http.status
    );
    assert!(h
        .query_all_by_label_contains("convert it to .bru")
        .next()
        .is_some());
    no_unnamed_controls(&h, "the convert confirmation");
    button(&mut h, "Move and Convert");
    assert!(!list.exists());
    let moved = outside.join("List.bru");
    let request = File::<Request>::open(Format::Bru, &moved).unwrap().value;
    assert_eq!(request.url, "{{base}}/items");
    let order: Vec<String> = Collection::load(&outside)
        .unwrap()
        .entries
        .iter()
        .map(|e| e.name())
        .collect();
    assert_eq!(order, ["List", "Ping"]);
    let status = h.state().http.status.clone();
    assert!(
        status.contains("1 file converted to .bru") && status.contains("{{base}}"),
        "{status}"
    );

    // Close Collection takes it out of the tree; its files stay.
    collection_row(&mut h, "Legacy");
    click(&mut h, "Close Collection");
    step_until(&mut h, "the closed collection", |h| {
        !h.state().http.scanning() && h.state().http.collections.len() == 2
    });
    assert!(outside.join("bruno.json").is_file());
    assert!(h.state().settings.http_collections_of(&project).is_empty());
}

/// A collection whose two requests use the data file's `{{user}}`.
fn data_collection(project: &Path, base: &str) -> PathBuf {
    let root = project.join("http/Users API");
    let c = create_collection(&root, "Users API", Format::Yaml).unwrap();
    let mut defaults = Defaults::default();
    defaults.vars_req.push(Variable::new("base", base));
    ops::set_collection_defaults(&c, &defaults).unwrap();
    let c = Collection::load(&root).unwrap();
    let folder = ops::create_folder(&c, &root, "Users").unwrap();
    let c = Collection::load(&root).unwrap();
    let mut find = Request::new("Find", "get", "{{base}}/echo?user={{user}}");
    find.query = vec![KeyValue::new("user", "{{user}}")];
    find.assertions.push(Assertion {
        expression: "res.body.query.user".into(),
        value: "eq {{user}}".into(),
        enabled: true,
        ..Assertion::default()
    });
    find.tests =
        "test('row', () => expect(bru.runner.iterationData.get('user')).to.be.a('string'));".into();
    ops::create_request(&c, &folder, find).unwrap();
    std::fs::write(project.join("users.csv"), "user\nana\nbob\n").unwrap();
    root
}

fn wait_run(h: &mut H) -> (usize, usize) {
    step_until(h, "the run", |h| {
        let rd = &h.state().rd;
        rd.selected.is_some_and(|id| {
            rd.manager.session(id).is_some_and(|s| !s.state.is_live())
                && rd.test_trees.contains_key(&id)
        })
    });
    h.run_steps(3);
    let rd = &h.state().rd;
    let id = rd.selected.unwrap();
    assert_eq!(
        rd.manager.session(id).unwrap().state,
        SessionState::Finished
    );
    let stats = rd.test_trees[&id].stats();
    (stats.total, stats.failed)
}

#[test]
fn gate_http_runner_data_files_and_reports() {
    let server = TestServer::api();
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("index.php"), "<?php\n").unwrap();
    let root = data_collection(&project, &server.url(""));
    let mut h = harness(&project, Vec::new());
    h.state_mut().tw.set_visible(ToolWindow::Project, false);
    h.state_mut().tw.set_visible(ToolWindow::HttpClient, true);
    step_until(&mut h, "the scan", |h| {
        h.state().http.scanned && !h.state().http.collections.is_empty()
    });
    h.run_steps(3);

    // The Runner: a CSV data file and a JUnit report.
    collection_row(&mut h, "Users API");
    click(&mut h, "Run Collection…");
    assert!(h.state().http.runner_dialog.is_some());
    no_unnamed_controls(&h, "the Runner");
    fill(&mut h, "Data file", "users.csv");
    fill(&mut h, "JUnit XML report", "reports/junit.xml");
    // `bru run`'s options: --parallel, --exclude-tags, and what the
    // reports leave out.
    click(&mut h, "Run the iterations in parallel");
    fill(&mut h, "Exclude tags", "slow");
    fill(&mut h, "Headers left out", "Content-Type");
    click(&mut h, "Reports without response bodies");
    no_unnamed_controls(&h, "the Runner's options");
    // The report's folder must exist, as in Bruno.
    std::fs::create_dir_all(project.join("reports")).unwrap();
    button(&mut h, "Run");
    assert!(h.state().http.runner_dialog.is_none());
    // Two iterations of an assertion and a test.
    assert_eq!(wait_run(&mut h), (4, 0));
    let session = {
        let rd = &h.state().rd;
        rd.manager.session(rd.selected.unwrap()).unwrap()
    };
    let output = session.output().to_string();
    let config = session.config.clone();
    match &config.kind {
        RunKind::HttpCollection {
            data_file,
            reports,
            parallel,
            exclude_tags,
            report_options,
            ..
        } => {
            assert!(parallel);
            assert_eq!(exclude_tags, &["slow"]);
            assert_eq!(report_options.skip_headers, ["Content-Type"]);
            assert!(report_options.skip_response_body);
            assert_eq!(data_file.as_deref(), Some(Path::new("users.csv")));
            assert_eq!(
                reports.junit.as_deref(),
                Some(Path::new("reports/junit.xml"))
            );
        }
        other => panic!("{other:?}"),
    }
    assert!(output.contains("Iteration 2 — user=bob"), "{output}");
    assert!(
        output.contains("Executing 2 iterations in parallel"),
        "{output}"
    );
    assert!(output.contains("Wrote the JUnit XML report"), "{output}");
    let junit = std::fs::read_to_string(project.join("reports/junit.xml")).unwrap();
    assert_eq!(junit.matches("<testsuite ").count(), 2, "{junit}");
    assert!(
        junit.contains("name=\"res.body.query.user eq {{user}}\""),
        "{junit}"
    );
    // The test tree: a suite per iteration, each check with its duration.
    h.run_steps(3);
    assert!(h
        .query_all_by_label_contains("Iteration 1")
        .next()
        .is_some());
    assert!(h
        .query_all_by_label_contains("Iteration 2")
        .next()
        .is_some());
    {
        let rd = &h.state().rd;
        let tree = &rd.test_trees[&rd.selected.unwrap()];
        fn durations(nodes: &[phpide_run::TestNode], out: &mut Vec<Option<std::time::Duration>>) {
            for n in nodes {
                if n.is_suite {
                    durations(&n.children, out);
                } else {
                    out.push(n.duration);
                }
            }
        }
        let mut all = Vec::new();
        durations(&tree.roots, &mut all);
        assert_eq!(all.len(), 4);
        assert!(all.iter().all(Option::is_some), "{all:?}");
    }
    no_unnamed_controls(&h, "the Run tool window");

    // Export Report: HTML and JSON from the last run.
    assert!(h.query_by_label("Export Report").is_some());
    for (kind, file) in [
        (phpide_http::report::Kind::Html, "run.html"),
        (phpide_http::report::Kind::Json, "run.json"),
    ] {
        let message = crate::http_client::runner_dialog::write_report(
            h.state(),
            &config.id,
            kind,
            &project.join(file),
        );
        assert!(message.starts_with("Wrote the"), "{message}");
    }
    let html = std::fs::read_to_string(project.join("run.html")).unwrap();
    assert!(html.contains("Bruno run dashboard"));
    let json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(project.join("run.json")).unwrap()).unwrap();
    assert_eq!(json.as_array().unwrap().len(), 2);
    assert_eq!(json[1]["summary"]["passedAssertions"], 1);
    // Without the response's body nor its Content-Type, as asked.
    let response = &json[1]["results"][0]["response"];
    assert!(response.get("data").is_none(), "{response}");
    assert!(
        response["headers"].get("content-type").is_none(),
        "{response}"
    );
    assert_eq!(
        json[1]["results"][0]["path"], "Users/Find.yml",
        "{}",
        json[1]["results"][0]
    );

    // The run configuration shows the data file and the reports.
    h.state_mut().save_temporary(&config.id);
    h.state_mut().open_edit_configurations();
    h.run_steps(3);
    assert!(h.query_by_label("Data file").is_some());
    assert!(h.query_by_label("JUnit XML report").is_some());
    let _ = root;
}
