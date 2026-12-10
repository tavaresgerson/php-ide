//! Gate of step 31.3 (P-19): saving from the editor keeps what the file
//! was — an executable stays executable, a symbolic link stays a link and
//! its target gets the text, and a file with two names (a hard link) shows
//! the new text under both.

#[cfg(unix)]
#[test]
fn gate_saving_keeps_the_mode_and_the_links_of_a_file() {
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    use crate::ui_tests::{harness, project, step_until};

    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    let (_dir, root) = project();
    let artisan = root.join("artisan");
    std::fs::write(&artisan, "#!/usr/bin/env php\n<?php\n").unwrap();
    std::fs::set_permissions(&artisan, std::fs::Permissions::from_mode(0o755)).unwrap();
    let real = root.join("src/Real.php");
    std::fs::write(&real, "<?php\n").unwrap();
    let link = root.join("Link.php");
    std::os::unix::fs::symlink("src/Real.php", &link).unwrap();
    let first = root.join("src/First.php");
    std::fs::write(&first, "<?php\n").unwrap();
    let second = root.join("Second.php");
    std::fs::hard_link(&first, &second).unwrap();

    let files = vec![artisan.clone(), link.clone(), first.clone()];
    let mut h = harness(&root, files.clone());
    h.run_steps(3);
    for buffer in h.state_mut().ws.buffers.iter_mut() {
        buffer.insert(0, "// edited\n");
    }
    let ctx = h.ctx.clone();
    h.state_mut()
        .dispatch_command(crate::commands::Command::SaveAll, &ctx);
    step_until(&mut h, "every buffer saved", |h| {
        h.state().ws.buffers.iter().all(|buffer| !buffer.dirty)
    });

    assert!(std::fs::read_to_string(&artisan)
        .unwrap()
        .starts_with("// edited\n"));
    assert_eq!(mode(&artisan), 0o755, "artisan is still executable");

    let link_kind = std::fs::symlink_metadata(&link).unwrap().file_type();
    assert!(link_kind.is_symlink(), "Link.php is still a link");
    assert!(std::fs::read_to_string(&real)
        .unwrap()
        .starts_with("// edited\n"));

    assert!(std::fs::read_to_string(&second)
        .unwrap()
        .starts_with("// edited\n"));
    for path in &files {
        let name = path.file_name().unwrap().to_string_lossy();
        let tmp = path.with_file_name(format!(".{name}.phpide-tmp"));
        assert!(!tmp.exists(), "no temporary left: {}", tmp.display());
    }
}
