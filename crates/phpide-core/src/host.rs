//! Programs of the host system, also from inside a Flatpak sandbox.
//!
//! Outside a sandbox everything here is the identity: a command runs as it
//! was built and a program is looked up in `PATH`.
//!
//! Inside Flatpak the sandbox has neither PHP nor the user's Git, ssh,
//! Composer or database tools, so a command meant for the user's tools runs
//! on the host through `flatpak-spawn --host` (the manifest grants
//! `--talk-name=org.freedesktop.Flatpak`). The working folder and the
//! environment set on the command go along as `--directory` and `--env`; the
//! rest of the environment is the host session's, `PATH` included.
//! The host program is the leader of its own session, and a small `sh`
//! wrapper ([`TREE`]) runs it so that a signal ends the whole tree, the way
//! killing the process group does outside a sandbox: `flatpak-spawn`
//! forwards TERM, and `--watch-bus` sends INT when `flatpak-spawn` itself is
//! killed (Stop, a timeout, closing the IDE).
//!
//! A program the host does not have is left as it is, so spawning it fails
//! with "not found" as it would outside a sandbox (`flatpak-spawn` would
//! start and then exit with an error instead). Programs found on the host
//! are remembered for the rest of the session.
//!
//! Files under the home folder have the same path on both sides
//! (`--filesystem=home`); the sandbox's `/tmp` is its own. Programs of the
//! IDE itself (under `/app`) keep running in the sandbox.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};

const SPAWNER: &str = "flatpak-spawn";

/// Runs `"$@"` on the host and, on INT, TERM or HUP, ends its whole process
/// group (TERM, then KILL half a second later). The program runs in the
/// background so the trap fires at once; its standard input is passed on
/// through fd 3 (a background command would otherwise read `/dev/null`).
pub const TREE: &str = "exec 3<&0; \"$@\" <&3 3<&- & child=$!; exec 3<&-; \
trap 'trap \"\" INT TERM HUP; kill -TERM 0; sleep 0.5; kill -KILL 0' INT TERM HUP; \
wait \"$child\"";

/// The IDE runs inside a Flatpak sandbox.
pub fn sandboxed() -> bool {
    static SANDBOXED: OnceLock<bool> = OnceLock::new();
    *SANDBOXED.get_or_init(|| Path::new("/.flatpak-info").is_file())
}

/// `cmd` as it should be spawned: unchanged outside a sandbox or for the
/// IDE's own programs, through `flatpak-spawn --host` otherwise.
///
/// Set the program, arguments, working folder and environment before the
/// call, and the standard streams and `pre_exec` hooks after it: inside the
/// sandbox a new command is built from the first four only.
pub fn on_host(cmd: Command) -> Command {
    if !sandboxed() || stays_in_sandbox(cmd.get_program()) || !host_has(cmd.get_program()) {
        return cmd;
    }
    through(&cmd, OsStr::new(SPAWNER))
}

/// The host can run `program` (a name looked up in its `PATH`, or a path).
/// Only programs found are remembered: one installed later is found then.
fn host_has(program: &OsStr) -> bool {
    static FOUND: OnceLock<Mutex<HashSet<OsString>>> = OnceLock::new();
    let found = FOUND.get_or_init(|| Mutex::new(HashSet::new()));
    if found.lock().unwrap().contains(program) {
        return true;
    }
    let path = Path::new(program);
    let has = if path.is_absolute() {
        host_test("-x", path)
    } else if path.components().count() > 1 {
        // Relative to the command's folder: let the host find out.
        true
    } else {
        which(&program.to_string_lossy()).is_some()
    };
    if has {
        found.lock().unwrap().insert(program.to_os_string());
    }
    has
}

/// `test <flag> <path>` on the host.
fn host_test(flag: &str, path: &Path) -> bool {
    let mut cmd = Command::new("test");
    cmd.arg(flag).arg(path);
    through(&cmd, OsStr::new(SPAWNER))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// The IDE's own files: the Flatpak installs it under `/app`, which the
/// host does not have.
fn stays_in_sandbox(program: &OsStr) -> bool {
    Path::new(program).starts_with("/app")
}

/// `cmd` run through `spawner --host` (tests pass a stand-in spawner).
#[doc(hidden)]
pub fn through(cmd: &Command, spawner: &OsStr) -> Command {
    let mut out = Command::new(spawner);
    out.arg("--host").arg("--watch-bus");
    if let Some(dir) = cmd.get_current_dir() {
        out.arg(joined("--directory=", dir.as_os_str()));
    }
    for (key, value) in cmd.get_envs() {
        match value {
            Some(value) => {
                let mut pair = joined("--env=", key);
                pair.push("=");
                pair.push(value);
                out.arg(pair);
            }
            None => {
                out.arg(joined("--unset-env=", key));
            }
        }
    }
    out.args(["sh", "-c", TREE, "phpide-host"]);
    out.arg(cmd.get_program());
    out.args(cmd.get_args());
    out
}

fn joined(flag: &str, value: &OsStr) -> OsString {
    let mut out = OsString::from(flag);
    out.push(value);
    out
}

/// Where `name` is found on the host's `PATH`.
pub fn which(name: &str) -> Option<PathBuf> {
    if !sandboxed() {
        let path = std::env::var_os("PATH")?;
        return std::env::split_paths(&path)
            .map(|dir| dir.join(name))
            .find(|candidate| executable_here(candidate));
    }
    let mut cmd = Command::new("sh");
    cmd.args(["-c", "command -v -- \"$1\"", "sh", name]);
    let out = through(&cmd, OsStr::new(SPAWNER))
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let found = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && found.starts_with('/')).then(|| PathBuf::from(found))
}

/// `path` is a file the host can run.
pub fn is_executable(path: &Path) -> bool {
    if !sandboxed() || stays_in_sandbox(path.as_os_str()) {
        return executable_here(path);
    }
    host_test("-x", path)
}

/// `path` exists on the host (a file or folder outside the home folder is
/// not visible from the sandbox).
pub fn exists(path: &Path) -> bool {
    if !sandboxed() || path.exists() {
        return path.exists();
    }
    host_test("-e", path)
}

fn executable_here(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(cmd: &Command) -> Vec<String> {
        std::iter::once(cmd.get_program())
            .chain(cmd.get_args())
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn a_host_command_carries_its_folder_and_environment() {
        let mut cmd = Command::new("php");
        cmd.args(["-r", "echo getenv('A');"])
            .current_dir("/home/u/project")
            .env("A", "x=y")
            .env_remove("B");
        let wrapped = through(&cmd, OsStr::new("flatpak-spawn"));
        let mut got = args(&wrapped);
        // The environment comes in the order Command keeps it.
        let envs: Vec<_> = got.drain(4..6).collect();
        assert_eq!(
            got,
            [
                "flatpak-spawn",
                "--host",
                "--watch-bus",
                "--directory=/home/u/project",
                "sh",
                "-c",
                TREE,
                "phpide-host",
                "php",
                "-r",
                "echo getenv('A');",
            ]
        );
        assert!(envs.contains(&"--env=A=x=y".to_string()), "{envs:?}");
        assert!(envs.contains(&"--unset-env=B".to_string()), "{envs:?}");
        assert!(wrapped.get_current_dir().is_none());
    }

    #[test]
    fn the_ides_own_programs_stay_in_the_sandbox() {
        assert!(stays_in_sandbox(OsStr::new("/app/lib/phpide/phpantom_lsp")));
        assert!(!stays_in_sandbox(OsStr::new("/usr/bin/php")));
        assert!(!stays_in_sandbox(OsStr::new("git")));
        assert!(!stays_in_sandbox(OsStr::new("/application/x")));
    }

    /// A stand-in for flatpak-spawn that runs the command here, the way the
    /// real one runs it on the host: the translated command really works.
    #[cfg(unix)]
    #[test]
    fn the_translated_command_runs() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("phpide-host-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let spawner = dir.join("fake-spawn");
        std::fs::write(
            &spawner,
            r#"#!/bin/sh
# --host --watch-bus [--directory=D] [--env=K=V]... [--unset-env=K]... program args...
shift 2
while :; do
  case "$1" in
    --directory=*) cd "${1#--directory=}" || exit 90; shift ;;
    --env=*) export "${1#--env=}"; shift ;;
    --unset-env=*) unset "${1#--unset-env=}"; shift ;;
    *) break ;;
  esac
done
exec "$@"
"#,
        )
        .unwrap();
        std::fs::set_permissions(&spawner, std::fs::Permissions::from_mode(0o755)).unwrap();
        let work = dir.join("work dir");
        std::fs::create_dir_all(&work).unwrap();
        let mut cmd = Command::new("sh");
        cmd.args([
            "-c",
            "printf '%s|%s|%s' \"$(pwd)\" \"$GREETING\" \"${GONE-unset}\"",
        ])
        .current_dir(&work)
        .env("GREETING", "hello world")
        .env_remove("GONE");
        // Executing a file just written can fail with "text file busy" while
        // another test forks: try again then, as discover.rs does.
        let out = retry_busy(|| {
            through(&cmd, spawner.as_os_str())
                .env("GONE", "still here")
                .output()
        });
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        assert_eq!(text, format!("{}|hello world|unset", work.display()));

        // Standard input still reaches the program through the wrapper.
        let mut cat = Command::new("cat");
        cat.current_dir(&work);
        let mut child = retry_busy(|| {
            through(&cat, spawner.as_os_str())
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
        });
        {
            use std::io::Write;
            let mut stdin = child.stdin.take().unwrap();
            stdin.write_all(b"through fd 3").unwrap();
        }
        let out = child.wait_with_output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), "through fd 3");
        assert!(out.status.success());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// TERM to the wrapper (what flatpak-spawn forwards) ends grandchildren
    /// too, the way killing the process group does outside a sandbox.
    #[cfg(unix)]
    #[test]
    fn a_signal_ends_the_whole_tree() {
        use std::os::unix::process::CommandExt;
        let dir = std::env::temp_dir().join(format!("phpide-tree-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let marker = dir.join("grandchild.pid");
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(format!(
            "(sleep 30) & echo $! > '{}'; wait",
            marker.display()
        ));
        // The wrapper as flatpak-spawn starts it on the host: a session leader.
        let mut wrapper = Command::new("sh");
        wrapper.args(["-c", TREE, "phpide-host"]);
        wrapper.arg(cmd.get_program()).args(cmd.get_args());
        unsafe {
            wrapper.pre_exec(|| {
                libc_setsid();
                Ok(())
            });
        }
        let mut child = wrapper
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let grandchild = loop {
            if let Some(pid) = std::fs::read_to_string(&marker)
                .ok()
                .and_then(|s| s.trim().parse::<u32>().ok())
            {
                break pid;
            }
            assert!(std::time::Instant::now() < deadline, "no grandchild");
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        let started = std::time::Instant::now();
        Command::new("kill")
            .args(["-TERM", &child.id().to_string()])
            .status()
            .unwrap();
        let _ = child.wait();
        let gone = loop {
            let alive = Path::new(&format!("/proc/{grandchild}")).exists();
            if !alive || started.elapsed() > std::time::Duration::from_secs(5) {
                break !alive;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        assert!(gone, "the grandchild outlived the signal");
        assert!(started.elapsed() < std::time::Duration::from_secs(3));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn retry_busy<T>(mut run: impl FnMut() -> std::io::Result<T>) -> T {
        let mut attempt = 0;
        loop {
            match run() {
                Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && attempt < 20 => {
                    attempt += 1;
                    std::thread::sleep(std::time::Duration::from_millis(10 * attempt));
                }
                other => return other.unwrap(),
            }
        }
    }

    #[cfg(unix)]
    fn libc_setsid() {
        extern "C" {
            fn setsid() -> i32;
        }
        unsafe {
            setsid();
        }
    }
}
