use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::test_dir::TestDir;

fn temp() -> (TestDir, PathBuf) {
    let dir = TestDir::new("file-io");
    let file = dir.file("a.php", "<?php\n");
    (dir, file)
}

#[test]
fn operations_reach_the_disk_in_the_order_they_were_asked() {
    let (_dir, file) = temp();
    let mut io = FileIo::new();
    io.set_file_system(Arc::new(SlowFs {
        delay: Duration::from_millis(20),
    }));
    io.set_patience(Some(Duration::ZERO));
    for (state, text) in [(1, "<?php // 1\n"), (2, "<?php // 2\n")] {
        io.submit(Op::Save {
            buffer: 7,
            path: file.clone(),
            state,
            bytes: text.as_bytes().to_vec(),
        });
    }
    io.submit(Op::Open { path: file.clone() });
    assert!(io.busy());
    let done = io.wait_idle(Duration::from_secs(10));
    assert!(!io.busy());
    let order: Vec<String> = done
        .iter()
        .map(|d| match d {
            Done::Saved { state, result, .. } => {
                assert!(result.is_ok());
                format!("saved {state}")
            }
            Done::Opened { result, .. } => match result {
                Ok((text, _)) => format!("opened {}", text.trim()),
                Err(e) => format!("open failed: {e}"),
            },
            Done::Reloaded { .. } => "reloaded".to_string(),
        })
        .collect();
    assert_eq!(order, ["saved 1", "saved 2", "opened <?php // 2"]);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "<?php // 2\n");
}

#[test]
fn a_slow_disk_leaves_the_operation_in_the_background() {
    let (_dir, file) = temp();
    let mut io = FileIo::new();
    io.set_file_system(Arc::new(SlowFs {
        delay: Duration::from_secs(2),
    }));
    io.set_patience(Some(Duration::from_millis(10)));
    let started = Instant::now();
    let ticket = io.submit(Op::Open { path: file });
    assert!(io.wait(&[ticket]).is_empty());
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "waited {:?}",
        started.elapsed()
    );
    assert!(io.poll().is_empty() && io.busy());
    let deadline = Instant::now() + Duration::from_secs(10);
    let done = loop {
        let done = io.poll();
        if !done.is_empty() || Instant::now() > deadline {
            break done;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(matches!(&done[..], [Done::Opened { result: Ok(_), .. }]));
    assert!(!io.busy());
}

#[test]
fn without_patience_the_caller_waits_for_the_result() {
    let (_dir, file) = temp();
    let mut io = FileIo::new();
    io.set_file_system(Arc::new(SlowFs {
        delay: Duration::from_millis(50),
    }));
    let ticket = io.submit(Op::Open { path: file });
    let done = io.wait(&[ticket]);
    assert!(matches!(&done[..], [Done::Opened { result: Ok(_), .. }]));
}

/// A file system that panics, as a bug in one would.
struct Broken;

impl FileSystem for Broken {
    fn read(&self, _: &Path) -> io::Result<Vec<u8>> {
        panic!("broken disk")
    }

    fn write(&self, _: &Path, _: &[u8]) -> io::Result<()> {
        panic!("broken disk")
    }
}

#[test]
fn a_panic_in_the_file_system_is_an_error_and_the_worker_goes_on() {
    let (_dir, file) = temp();
    let mut io = FileIo::new();
    io.set_file_system(Arc::new(Broken));
    let ticket = io.submit(Op::Save {
        buffer: 1,
        path: file.clone(),
        state: 3,
        bytes: Vec::new(),
    });
    match &io.wait(&[ticket])[..] {
        [Done::Saved {
            state: 3,
            result: Err(e),
            ..
        }] => assert!(e.to_string().contains("broken disk"), "{e}"),
        other => panic!("{other:?}"),
    }
    io.set_file_system(Arc::new(RealFs));
    let ticket = io.submit(Op::Open { path: file });
    assert!(matches!(
        &io.wait(&[ticket])[..],
        [Done::Opened { result: Ok(_), .. }]
    ));
}

#[test]
fn the_waker_is_called_for_each_result() {
    let (_dir, file) = temp();
    let calls = Arc::new(AtomicUsize::new(0));
    let mut io = FileIo::new();
    let counter = calls.clone();
    io.set_waker(Arc::new(move || {
        counter.fetch_add(1, Ordering::SeqCst);
    }));
    for _ in 0..3 {
        io.submit(Op::Open { path: file.clone() });
    }
    assert_eq!(io.wait_idle(Duration::from_secs(10)).len(), 3);
    // The worker wakes the UI once the result is handed over, so the last
    // call may come just after the last result (it did on the CI).
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while calls.load(Ordering::SeqCst) < 3 && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

#[test]
fn a_reload_keeps_a_legacy_encoding_the_bytes_allow() {
    let (_dir, file) = temp();
    std::fs::write(&file, b"<?php // caf\xe9\n").unwrap();
    let mut io = FileIo::new();
    let ticket = io.submit(Op::Reload {
        buffer: 1,
        path: file,
        previous: Encoding::fallback(),
    });
    match &io.wait(&[ticket])[..] {
        [Done::Reloaded {
            result: Ok((text, encoding)),
            ..
        }] => {
            assert!(text.contains("café"));
            assert_eq!(*encoding, Encoding::fallback());
        }
        other => panic!("{other:?}"),
    }
}
