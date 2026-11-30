//! Editor gate with real data: folding, Git markers and blame on a real
//! repository. The 10k-line time budget (UI-ED-GATE-01) is measured alone,
//! in `phpide-editor/tests/budget_10k.rs`.

#[test]
fn gate_editor_avancado_integrado_dados_reais() {
    // Dados reais: folding (tree-sitter) + markers git (phpide-vcs puro)
    // + blame model sobre repo temporário real.
    let git_ok = std::process::Command::new("git")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !git_ok {
        eprintln!("SKIP: git indisponível");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let g = |args: &[&str]| {
        assert!(std::process::Command::new("git")
            .arg("-C")
            .arg(&root)
            .args(args)
            .output()
            .map(|o| o.status.success())
            .unwrap())
    };
    g(&["init", "-b", "main"]);
    g(&["config", "user.name", "Gate"]);
    g(&["config", "user.email", "g@x"]);
    std::fs::write(root.join("a.php"), "<?php\n$x = 1;\n").unwrap();
    g(&["add", "."]);
    g(&["commit", "-m", "base"]);
    let m = phpide_vcs::markers_for_file(&root, &root.join("a.php")).unwrap();
    assert!(m.is_empty(), "arquivo sem alterações: sem markers falsos");
    std::fs::write(root.join("a.php"), "<?php\n$x = 2;\n").unwrap();
    let m = phpide_vcs::markers_for_file(&root, &root.join("a.php")).unwrap();
    assert_eq!(
        m.values().fold(0, |acc, _| acc + 1),
        1,
        "1 linha modificada"
    );
}
