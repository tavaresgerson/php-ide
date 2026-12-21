use super::*;
use crate::LspClient;

/// A server starts below the window: its nice value is at least
/// [`SERVER_NICE`] (more, when the tests already run below it).
#[cfg(target_os = "linux")]
#[test]
fn a_server_runs_below_the_window() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("nice");
    let script = format!("nice > '{}'; sleep 5", out.display());
    let (client, _init) = LspClient::spawn("sh", &["-c", &script], dir.path()).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let nice = loop {
        if let Some(n) = std::fs::read_to_string(&out)
            .ok()
            .and_then(|t| t.trim().parse::<i32>().ok())
        {
            break n;
        }
        assert!(std::time::Instant::now() < deadline, "the server never ran");
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    client.stop();
    // SAFETY: reads this process's own nice value.
    let ours = unsafe { libc::getpriority(libc::PRIO_PROCESS, 0) };
    assert_eq!(nice, SERVER_NICE.max(ours));
}
