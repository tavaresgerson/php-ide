//! Tests of the file writes: atomicity, and what a saved file keeps (P-19).

use super::*;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("phpide-fsutil-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

#[cfg(unix)]
#[test]
fn private_write_is_owner_only_from_the_start() {
    let dir = scratch("private");
    let file = dir.join("secrets.json");
    // A temporary left by a crash, readable by others: not reused.
    fs::write(dir.join(".secrets.json.phpide-tmp"), b"old").unwrap();
    set_mode(&dir.join(".secrets.json.phpide-tmp"), 0o644);
    write_atomic_private(&file, b"{\"token\":\"x\"}").unwrap();
    assert_eq!(mode(&file), 0o600);
    assert_eq!(fs::read_to_string(&file).unwrap(), "{\"token\":\"x\"}");
    // Overwriting a 0644 file leaves it 0600 too (the rename replaces it).
    set_mode(&file, 0o644);
    write_atomic_private(&file, b"{}").unwrap();
    assert_eq!(mode(&file), 0o600);
    assert!(!dir.join(".secrets.json.phpide-tmp").exists());
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn atomic_write_roundtrip() {
    let dir = scratch("roundtrip");
    let file = dir.join("a.php");
    write_atomic(&file, b"<?php // v1").unwrap();
    write_atomic(&file, b"<?php // v2").unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), "<?php // v2");
    assert!(!file.with_file_name(".a.php.phpide-tmp").exists());
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn failed_write_preserves_original_and_cleans_tmp() {
    let dir = scratch("preserve");
    let file = dir.join("b.php");
    write_atomic(&file, b"original").unwrap();
    // The target becomes a folder: the rename (and so the save) fails.
    fs::remove_file(&file).unwrap();
    fs::create_dir(&file).unwrap();
    let tmp = dir.join(".b.php.phpide-tmp");
    fs::write(&tmp, b"partial content of a crash").unwrap();
    let result = write_atomic(&file, b"new full content");
    assert!(result.is_err(), "saving over a folder fails");
    assert!(!tmp.exists(), "no temporary left behind");
    assert!(file.is_dir(), "the target is untouched");
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn missing_parent_fails_without_creating_anything() {
    let dir = scratch("missing");
    let file = dir.join("no/parent/c.php");
    assert!(write_atomic(&file, b"x").is_err());
    assert!(
        !dir.join("no").exists(),
        "nothing created on a missing tree"
    );
    fs::remove_dir_all(&dir).ok();
}

#[cfg(unix)]
#[test]
fn a_saved_file_keeps_its_mode() {
    let dir = scratch("mode");
    for (name, wanted) in [
        ("artisan", 0o755),
        ("app.php", 0o644),
        ("secret.env", 0o600),
    ] {
        let file = dir.join(name);
        fs::write(&file, b"old").unwrap();
        set_mode(&file, wanted);
        write_atomic(&file, b"new").unwrap();
        assert_eq!(mode(&file), wanted, "{name}");
        assert_eq!(fs::read_to_string(&file).unwrap(), "new");
    }
    fs::remove_dir_all(&dir).ok();
}

#[cfg(unix)]
#[test]
fn a_symlink_stays_a_link_and_its_target_gets_the_text() {
    let dir = scratch("symlink");
    fs::create_dir(dir.join("src")).unwrap();
    let real = dir.join("src/real.php");
    fs::write(&real, b"old").unwrap();
    let link = dir.join("link.php");
    std::os::unix::fs::symlink("src/real.php", &link).unwrap();
    // A link to the link: followed to the end.
    let outer = dir.join("outer.php");
    std::os::unix::fs::symlink(&link, &outer).unwrap();

    write_atomic(&link, b"through the link").unwrap();
    assert!(fs::symlink_metadata(&link)
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(fs::read_to_string(&real).unwrap(), "through the link");

    write_atomic(&outer, b"through two links").unwrap();
    assert!(fs::symlink_metadata(&outer)
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(fs::read_to_string(&real).unwrap(), "through two links");
    assert!(!dir.join("src/.real.php.phpide-tmp").exists());
    fs::remove_dir_all(&dir).ok();
}

#[cfg(unix)]
#[test]
fn a_dangling_symlink_creates_its_target() {
    let dir = scratch("dangling");
    let link = dir.join("config.php");
    std::os::unix::fs::symlink("shared/config.php", &link).unwrap();
    fs::create_dir(dir.join("shared")).unwrap();
    write_atomic(&link, b"<?php return [];").unwrap();
    assert!(fs::symlink_metadata(&link)
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(
        fs::read_to_string(dir.join("shared/config.php")).unwrap(),
        "<?php return [];"
    );
    fs::remove_dir_all(&dir).ok();
}

#[cfg(unix)]
#[test]
fn a_hard_link_keeps_both_names_in_step() {
    let dir = scratch("hardlink");
    let first = dir.join("a.php");
    let second = dir.join("b.php");
    fs::write(&first, b"old").unwrap();
    set_mode(&first, 0o640);
    fs::hard_link(&first, &second).unwrap();
    write_atomic(&first, b"new text").unwrap();
    assert_eq!(fs::read_to_string(&second).unwrap(), "new text");
    assert_eq!(mode(&second), 0o640);
    assert!(!dir.join(".a.php.phpide-tmp").exists());
    fs::remove_dir_all(&dir).ok();
}

#[cfg(unix)]
#[test]
fn a_planted_temporary_link_is_not_followed() {
    let dir = scratch("planted");
    let other = dir.join("other.txt");
    fs::write(&other, b"untouched").unwrap();
    std::os::unix::fs::symlink(&other, dir.join(".a.php.phpide-tmp")).unwrap();
    write_atomic(&dir.join("a.php"), b"saved").unwrap();
    assert_eq!(fs::read_to_string(&other).unwrap(), "untouched");
    assert_eq!(fs::read_to_string(dir.join("a.php")).unwrap(), "saved");
    fs::remove_dir_all(&dir).ok();
}

#[cfg(unix)]
#[test]
fn a_folder_without_write_permission_fails_and_keeps_the_file() {
    use std::os::unix::fs::MetadataExt;
    let dir = scratch("readonly");
    let file = dir.join("a.php");
    fs::write(&file, b"original").unwrap();
    if fs::metadata(&file).unwrap().uid() == 0 {
        // root writes anywhere: nothing to check.
        fs::remove_dir_all(&dir).ok();
        return;
    }
    set_mode(&dir, 0o555);
    let result = write_atomic(&file, b"new");
    set_mode(&dir, 0o755);
    assert!(result.is_err(), "no temporary can be created");
    assert_eq!(fs::read_to_string(&file).unwrap(), "original");
    assert!(!dir.join(".a.php.phpide-tmp").exists());
    fs::remove_dir_all(&dir).ok();
}
