//! Gate of step 31.4: the IDE killed (`kill -9`) at a random moment while
//! the user types and saves loses nothing older than the last autosave.
//! No file on disk is cut short, the recovery folder pairs every file with
//! its own text, and between them they hold everything typed until the
//! autosave before the kill (every 2 s).
//!
//! The parent test runs this test binary again as a child (`kill_child`,
//! which only works under `PHPIDE_KILL_DIR`), kills it with SIGKILL after a
//! random time and reads what is left on disk.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Rounds of the parent test, each with a child killed at another moment.
const ROUNDS: u64 = 6;
/// What the child keeps typing at the end of each file.
const TRAILER: &str = "// end\n";
/// The autosave runs every 2 s, on a frame; its write comes a moment
/// later. On a loaded machine frames come further apart: the check allows
/// for the slowest frames of the child's last seconds (see `cutoff`).
const AUTOSAVE: Duration = Duration::from_millis(2000 + 500);

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis()
}

/// What the child wrote down while it worked.
#[derive(Default)]
struct Progress {
    state: Option<PathBuf>,
    started: bool,
    /// (file name, counter, time typed in ms)
    typed: Vec<(String, u64, u128)>,
}

fn read_progress(dir: &Path) -> Progress {
    let text = std::fs::read_to_string(dir.join("progress.log")).unwrap_or_default();
    let mut progress = Progress::default();
    // The last line may be cut short by the kill: only whole lines count.
    let whole = text.rfind('\n').map_or("", |end| &text[..end]);
    for line in whole.lines() {
        let words: Vec<&str> = line.split(' ').collect();
        match words.as_slice() {
            ["state", path] => progress.state = Some(PathBuf::from(path)),
            ["start"] => progress.started = true,
            ["typed", name, n, ms] => {
                if let (Ok(n), Ok(ms)) = (n.parse(), ms.parse()) {
                    progress.typed.push((name.to_string(), n, ms));
                }
            }
            _ => {}
        }
    }
    progress
}

/// The counters of a file's text, checking that it is whole: `<?php`, the
/// lines typed into this file only, and the trailer.
fn counters(text: &str, name: &str, what: &str) -> Vec<u64> {
    assert!(
        text.starts_with("<?php\n") && text.ends_with(TRAILER),
        "{what} of {name} is not whole: {text:?}"
    );
    let body = &text["<?php\n".len()..text.len() - TRAILER.len()];
    body.lines()
        .map(|line| {
            let n = line
                .strip_prefix(&format!("// {name} "))
                .unwrap_or_else(|| panic!("{what} of {name} has a line of another file: {line}"));
            n.parse().unwrap()
        })
        .collect()
}

/// Lines typed before this moment must have reached the disk: the autosave
/// period plus twice the longest pause between the child's frames in its
/// last seconds (the autosave only runs on a frame).
fn cutoff(typed: &[(String, u64, u128)], killed_at: u128) -> u128 {
    let recent: Vec<u128> = typed
        .iter()
        .map(|(_, _, ms)| *ms)
        .filter(|ms| killed_at.saturating_sub(*ms) < 6000)
        .collect();
    let slowest = recent
        .windows(2)
        .map(|pair| pair[1].saturating_sub(pair[0]))
        .max()
        .unwrap_or(0)
        .max(killed_at.saturating_sub(recent.last().copied().unwrap_or(killed_at)));
    killed_at.saturating_sub(AUTOSAVE.as_millis() + 2 * slowest)
}

#[cfg(unix)]
#[test]
fn gate_killing_the_ide_while_typing_and_saving_loses_nothing_older_than_the_autosave() {
    use phpide_core::recovery::RecoveryStore;
    let exe = std::env::current_exe().unwrap();
    let seed = now_ms() as u64;
    for round in 0..ROUNDS {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        for name in ["a", "b"] {
            std::fs::write(
                root.join(format!("{name}.php")),
                format!("<?php\n{TRAILER}"),
            )
            .unwrap();
        }
        let mut child = std::process::Command::new(&exe)
            .args([
                "--exact",
                "gate_kill::kill_child",
                "--ignored",
                "--nocapture",
            ])
            .env("PHPIDE_KILL_DIR", dir.path())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        while !read_progress(dir.path()).started {
            assert!(
                std::time::Instant::now() < deadline,
                "the child never started"
            );
            assert!(child.try_wait().unwrap().is_none(), "the child ended");
            std::thread::sleep(Duration::from_millis(20));
        }
        // 2 to 7 s of typing and saving: before, at and long after the
        // first autosave.
        let wait = 2000 + (seed.wrapping_mul(round + 1).wrapping_mul(2654435761) % 5000);
        std::thread::sleep(Duration::from_millis(wait));
        child.kill().unwrap();
        let killed_at = now_ms();
        child.wait().unwrap();

        let progress = read_progress(dir.path());
        let state = progress.state.clone().expect("the child's state folder");
        let recovered = RecoveryStore::new(&state, &root).load();
        let what = format!("round {round}, killed after {wait} ms");
        for name in ["a", "b"] {
            let path = root.join(format!("{name}.php"));
            let disk = counters(
                &std::fs::read_to_string(&path).unwrap(),
                name,
                &format!("the file ({what})"),
            );
            let mut known: std::collections::BTreeSet<u64> = disk.into_iter().collect();
            for entry in recovered
                .iter()
                .filter(|e| e.path.as_deref() == Some(path.as_path()))
            {
                known.extend(counters(
                    &entry.text,
                    name,
                    &format!("the recovered text ({what})"),
                ));
            }
            let cutoff = cutoff(&progress.typed, killed_at);
            for (typed, n, ms) in &progress.typed {
                if typed == name && *ms <= cutoff {
                    assert!(
                        known.contains(n),
                        "{what}: \"// {name} {n}\", typed {} ms before the kill, is lost \
                         (allowed: {} ms)",
                        killed_at - ms,
                        killed_at - cutoff
                    );
                }
            }
        }
        let _ = std::fs::remove_dir_all(&state);
    }
}

/// The child of the gate above: types into two files and saves one or the
/// other now and then, until it is killed.
#[test]
#[ignore = "run by gate_killing_the_ide_… as a child process"]
fn kill_child() {
    use std::io::Write;
    let Some(dir) = std::env::var_os("PHPIDE_KILL_DIR").map(PathBuf::from) else {
        return;
    };
    let root = dir.join("project");
    let mut log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("progress.log"))
        .unwrap();
    writeln!(log, "state {}", crate::app_recovery::state_dir().display()).unwrap();
    let names = ["a", "b"];
    let files: Vec<PathBuf> = names
        .iter()
        .map(|name| root.join(format!("{name}.php")))
        .collect();
    let mut h = crate::ui_tests::harness(&root, files.clone());
    h.run_steps(3);
    writeln!(log, "start").unwrap();
    // Until killed (the parent kills it within seconds).
    for n in 0..u64::MAX {
        let which = (n % 2) as usize;
        let name = names[which];
        let buffer = h
            .state_mut()
            .ws
            .buffers
            .iter_mut()
            .find(|b| b.path.as_deref() == Some(files[which].as_path()))
            .unwrap();
        let at = buffer.document.len_chars() - TRAILER.len();
        buffer.insert(at, &format!("// {name} {n}\n"));
        // Saved now and then: the recovery folder then holds one file,
        // the other or both.
        if n % 7 == 3 {
            buffer.save().unwrap();
        }
        writeln!(log, "typed {name} {n} {}", now_ms()).unwrap();
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
}
