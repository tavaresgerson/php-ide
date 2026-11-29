//! The Terminal's shell from inside a Flatpak sandbox: on the host, through
//! `host-spawn`, with a terminal of its own there. Runs only in a sandbox:
//! `scripts/flatpak-term-check.sh`.

use std::path::Path;
use std::process::Command as Process;
use std::time::{Duration, Instant};

use phpide_term::pty::sandbox_host_spawn;
use phpide_term::{Command, Pty};

struct Session {
    pty: Option<Pty>,
    out: String,
}

impl Session {
    fn start(cwd: &Path) -> Session {
        let command = Command::shell(cwd)
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .env("TERM_PROGRAM", "phpide");
        assert!(command.host_spawn.is_some(), "{command:?}");
        let pty = Pty::spawn(&command, 100, 24).expect("host-spawn starts");
        Session {
            pty: Some(pty),
            out: String::new(),
        }
    }

    fn pty(&self) -> &Pty {
        self.pty.as_ref().unwrap()
    }

    /// Reads for up to `wait`; true once the program exited.
    fn read(&mut self, wait: Duration) -> bool {
        let (bytes, exited) = self.pty.as_mut().unwrap().read_timeout(wait);
        self.out.push_str(&String::from_utf8_lossy(&bytes));
        exited
    }

    fn write(&self, text: &str) {
        self.pty().write(text.as_bytes()).unwrap();
    }

    fn run(&self, line: &str) {
        self.write(&format!("{line}\n"));
    }

    /// Waits for `needle` in the output after byte `from`; the output from
    /// the match on.
    fn expect_from(&mut self, from: usize, needle: &str) -> String {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let from = from.min(self.out.len());
            if let Some(at) = self.out[from..].find(needle) {
                return self.out[from + at..].to_string();
            }
            assert!(
                Instant::now() < deadline,
                "no {needle:?} in {:?}",
                &self.out[from..]
            );
            self.read(Duration::from_millis(50));
        }
    }

    fn expect(&mut self, needle: &str) -> String {
        self.expect_from(0, needle)
    }

    /// Runs `printf 'MARK%s\n' VALUE` and reads the number printed (the
    /// mark followed by a digit: the echoed command has `MARK%s`).
    fn print_number(&mut self, mark: &str, value: &str) -> u32 {
        let from = self.out.len();
        self.run(&format!("printf '{mark}%s\\n' {value}"));
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let found = self.out[from..].match_indices(mark).find_map(|(at, _)| {
                let digits: String = self.out[from + at + mark.len()..]
                    .chars()
                    .take_while(char::is_ascii_digit)
                    .collect();
                digits.parse().ok()
            });
            if let Some(number) = found {
                return number;
            }
            assert!(
                Instant::now() < deadline,
                "no number after {mark} in {:?}",
                &self.out[from..]
            );
            self.read(Duration::from_millis(50));
        }
    }

    fn wait_end(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !self.read(Duration::from_millis(100)) {
            assert!(Instant::now() < deadline, "the session did not end");
        }
    }
}

fn on_host(args: &[&str]) -> std::process::Output {
    Process::new("flatpak-spawn")
        .arg("--host")
        .args(args)
        .output()
        .expect("flatpak-spawn")
}

fn host_alive(pid: u32) -> bool {
    on_host(&["kill", "-0", &pid.to_string()]).status.success()
}

/// Host processes whose command line matches `pattern`.
fn on_host_matching(pattern: &str) -> String {
    let out = on_host(&["pgrep", "-af", pattern]);
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|line| !line.contains("pgrep"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn wait_gone_host(pid: u32) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while host_alive(pid) {
        assert!(Instant::now() < deadline, "host process {pid} still alive");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn wait_none_matching(pattern: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let left = on_host_matching(pattern);
        if left.is_empty() {
            return;
        }
        assert!(Instant::now() < deadline, "left on the host: {left}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
#[ignore = "needs a Flatpak sandbox: scripts/flatpak-term-check.sh"]
fn the_terminal_shell_runs_on_the_host() {
    assert!(
        sandbox_host_spawn().is_some(),
        "run inside a Flatpak sandbox with host-spawn (scripts/flatpak-term-check.sh)"
    );
    let cwd = std::env::current_dir().unwrap();
    // Leftovers of an earlier, failed run would look like orphans.
    on_host(&["pkill", "-f", "sleep 424[1-4]"]);
    wait_none_matching("sleep 424[1-4]");

    // On the host, in the project folder, with the IDE's variables.
    let mut s = Session::start(&cwd);
    s.run(
        r#"printf 'W%s:%s:%s:%s\n' "$(test -e /.flatpak-info && echo sandbox || echo host)" "$PWD" "$TERM_PROGRAM" "$TERM""#,
    );
    s.expect(&format!("Whost:{}:phpide:xterm-256color", cwd.display()));
    let shell = s.print_number("P", "$$");
    eprintln!("host shell pid {shell}");

    // A terminal of its own on the host: a tty (`isatty`; `tty` cannot name
    // it, the pty lives in the sandbox's devpts), job control on, the size
    // and resizes.
    assert_eq!(
        s.print_number("Y", "\"$([ -t 0 ] && [ -t 2 ] && echo 1 || echo 0)\""),
        1
    );
    assert_eq!(
        s.print_number("M", "\"$(case $- in *m*) echo 1;; *) echo 0;; esac)\""),
        1,
        "job control: {}",
        &s.out[..s.out.len().min(600)]
    );
    assert_eq!(s.print_number("R", "\"$(stty size | cut -d' ' -f1)\""), 24);
    s.pty().resize(120, 40);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(s.print_number("R", "\"$(stty size | cut -d' ' -f1)\""), 40);
    assert_eq!(s.print_number("K", "\"$(stty size | cut -d' ' -f2)\""), 120);

    // Job control: a background job, Ctrl+Z and fg, then Ctrl+C.
    s.run("sleep 4241 &");
    let mark = s.out.len();
    s.run("jobs");
    // "[1]+  Running …" in the host's language.
    s.expect_from(mark, "[1]+");
    s.run("kill %1");
    let mark = s.out.len();
    s.run("sleep 4242");
    std::thread::sleep(Duration::from_millis(500));
    s.write("\x1a");
    // "[N]+  Stopped …" (the number depends on the job above being
    // reported yet).
    s.expect_from(mark, "]+ ");
    s.run("fg");
    std::thread::sleep(Duration::from_millis(500));
    let interrupted = Instant::now();
    s.write("\x03");
    assert_eq!(s.print_number("C", "$?"), 130, "the job got SIGINT");
    assert!(
        interrupted.elapsed() < Duration::from_secs(3),
        "Ctrl+C took {:?}",
        interrupted.elapsed()
    );
    wait_none_matching("sleep 424[12]");

    // `exit` ends the session; nothing is left on the host.
    s.run("exit");
    s.wait_end();
    wait_gone_host(shell);

    // Closing the tab (SIGHUP to the session, as the Terminal does) ends the
    // host shell, its background job and the program in the foreground.
    let mut s = Session::start(&cwd);
    let shell = s.print_number("P", "$$");
    s.run("sleep 4243 &");
    s.run("sleep 4244");
    std::thread::sleep(Duration::from_millis(500));
    assert!(on_host_matching("sleep 4244").contains("4244"), "running");
    drop(s.pty.take());
    wait_gone_host(shell);
    wait_none_matching("sleep 424[34]");

    // A folder of the sandbox alone (its /tmp): the shell still starts, in
    // the home folder, and says why.
    let only_here = std::env::temp_dir().join("phpide-term-sandbox-only");
    std::fs::create_dir_all(&only_here).unwrap();
    let mut s = Session::start(&only_here);
    s.expect("is not on the host; starting in");
    let home = std::env::var("HOME").unwrap();
    s.run(r#"printf 'H%s\n' "$PWD""#);
    s.expect(&format!("H{home}"));
    s.run("exit");
    s.wait_end();

    // A shell that ends by itself (no orphan either).
    let mut s = Session::start(&cwd);
    let shell = s.print_number("P", "$$");
    s.run("exec true");
    s.wait_end();
    wait_gone_host(shell);
}
