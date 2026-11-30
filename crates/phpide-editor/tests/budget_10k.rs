//! Gate UI-ED-GATE-01: the editor pipeline (structure, folds, display map,
//! highlight) on a 10k-line file within its time budget.
//!
//! The only test of this binary: cargo runs test binaries one after
//! another, so nothing else in the suite runs while it measures. Inside the
//! big `phpide-ui` binary it shared the machine with dozens of UI tests and
//! missed the budget now and then (P-05).

use phpide_core::Document;
use phpide_editor::view::folds::{DisplayMap, Folds};
use phpide_editor::Syntax;
use std::path::Path;
use std::time::{Duration, Instant};

fn big_php() -> String {
    let mut s = String::from("<?php\n");
    for i in 0..2000 {
        s.push_str(&format!(
            "function f{i}(): void {{\n    if (true) {{\n        echo {i};\n    }}\n}}\n"
        ));
    }
    s
}

/// One run of the 10k pipeline: (total, structure, display map) times.
fn pipeline_10k(code: &str) -> (Duration, Duration, Duration) {
    let total = code.lines().count();
    assert!(total >= 10_000, "fixture has {total} lines");
    let doc = Document::new(code);

    let t0 = Instant::now();
    // 1) Structure (folds + blocks) from the background parse.
    let mut syntax = Syntax::for_path(Some(Path::new("big.php")));
    syntax.wait_idle(&doc);
    let structure = syntax.structure(&doc).expect("structure");
    assert!(!structure.folds.is_empty());
    assert!(!structure.report.blocks.is_empty());
    let t_structure = t0.elapsed();

    // 2) 200 folds and the display map built from them.
    let mut folds = Folds::default();
    for range in structure.folds.iter().take(200) {
        folds.fold(doc.rope(), range.start_line0, range.end_line0);
    }
    let map = DisplayMap::new(doc.rope(), &folds);
    assert!(map.rows() < total);
    let t_map = t0.elapsed() - t_structure;

    // 3) Highlight of one screen in the middle of the file.
    let first = total / 2;
    let spans = syntax.line_spans(&doc, first, first + 60);
    assert_eq!(spans.len(), 61);
    let total_t = t0.elapsed();

    eprintln!(
        "GATE 10k: {total} lines, {} folds, {} visible rows, {total_t:?}",
        structure.folds.len(),
        map.rows()
    );
    (total_t, t_structure, t_map)
}

/// The budget is wall-clock time in a debug build: the best of three runs
/// is the pipeline's own cost (another program can still slow one run), and
/// a real regression misses the budget in all three.
#[test]
fn gate_folding_highlight_10k_within_budget() {
    let code = big_php();
    let budget = Duration::from_secs(2);
    let mut runs = Vec::new();
    for _ in 0..3 {
        let run = pipeline_10k(&code);
        if run.0 < budget {
            return;
        }
        runs.push(run);
    }
    panic!("10k pipeline too slow in three runs (total, structure, map): {runs:?}");
}
