//! A pseudo-terminal running a program (the user's shell).
//!
//! `openpty` gives a master/slave pair; the child gets the slave as its
//! controlling terminal and stdio, in a session of its own. A thread reads
//! the master into a channel so the UI never blocks; writes go straight to
//! the master. Resizing sets the window size, and the kernel tells the
//! foreground process with `SIGWINCH`.

use std::ffi::CString;
use std::io;
use std::path::Path;
use std::sync::mpsc;

/// What to start in the terminal.
#[derive(Debug, Clone)]
pub struct Command {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: std::path::PathBuf,
    /// Added to (or replacing in) the inherited environment.
    pub env: Vec<(String, String)>,
    /// Runs on the host through this `host-spawn`, from inside a Flatpak
    /// sandbox: the program gets a terminal of its own there (job control,
    /// window size), relayed to this one. An empty `program` is the user's
    /// shell on the host.
    pub host_spawn: Option<std::path::PathBuf>,
}

/// Starts the user's shell on the host (`sh -c SCRIPT sh DIR`): in DIR when
/// the host has it (a folder of the sandbox alone, such as its `/tmp`, is
/// not there), else in the home folder, saying so. The shell replaces the
/// `sh`, so it leads the session there: closing the terminal hangs it up and
/// it hangs up its jobs, as in any terminal (host-spawn's own default,
/// `sh -c "$SHELL"`, leaves them running).
const HOST_SHELL: &str = r#"cd -- "$1" 2>/dev/null || { printf 'phpide: %s is not on the host; starting in %s\n' "$1" "$HOME" >&2; cd; }; exec "${SHELL:-/bin/sh}""#;

/// Runs a program on the host (`sh -c SCRIPT sh DIR PROGRAM ARGS…`) in DIR.
const HOST_PROGRAM: &str = r#"cd -- "$1" || exit 126; shift; exec "$@""#;

/// Where the Flatpak build installs `host-spawn`.
const HOST_SPAWN: &str = "/app/bin/host-spawn";

/// The `host-spawn` to reach the host with, inside a Flatpak sandbox
/// (`/app/bin`, else the `PATH`); `None` outside one.
pub fn sandbox_host_spawn() -> Option<std::path::PathBuf> {
    if !Path::new("/.flatpak-info").exists() {
        return None;
    }
    let installed = Path::new(HOST_SPAWN);
    if is_executable(installed) {
        return Some(installed.to_path_buf());
    }
    std::env::var_os("PATH").and_then(|path| {
        std::env::split_paths(&path)
            .map(|dir| dir.join("host-spawn"))
            .find(|candidate| is_executable(candidate))
    })
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

impl Command {
    /// The user's shell in `cwd`: on the host when the IDE runs in a Flatpak
    /// sandbox with `host-spawn` (see [`Command::host_shell`]), else the
    /// local login shell.
    pub fn shell(cwd: &Path) -> Command {
        match sandbox_host_spawn() {
            Some(spawner) => Self::host_shell(&spawner, cwd),
            None => Self::local_shell(cwd),
        }
    }

    /// The user's shell on the host, through `spawner` (`host-spawn`).
    pub fn host_shell(spawner: &Path, cwd: &Path) -> Command {
        Command {
            program: String::new(),
            args: Vec::new(),
            cwd: cwd.to_path_buf(),
            env: Vec::new(),
            host_spawn: Some(spawner.to_path_buf()),
        }
    }

    /// The login shell here (`$SHELL`, else `/bin/bash`, else `/bin/sh`),
    /// interactive, in `cwd`.
    pub fn local_shell(cwd: &Path) -> Command {
        let program = std::env::var("SHELL")
            .ok()
            .filter(|s| Path::new(s).exists())
            .or_else(|| {
                Path::new("/bin/bash")
                    .exists()
                    .then(|| "/bin/bash".to_string())
            })
            .unwrap_or_else(|| "/bin/sh".to_string());
        Command {
            args: Vec::new(),
            program,
            cwd: cwd.to_path_buf(),
            env: Vec::new(),
            host_spawn: None,
        }
    }

    /// What is executed: the program and its arguments, or `host-spawn`
    /// with the variables of [`Command::env`] to pass on and a script that
    /// goes to the working directory on the host and starts the program
    /// (none: the user's shell).
    pub fn exec_line(&self) -> (String, Vec<String>) {
        let Some(spawner) = &self.host_spawn else {
            return (self.program.clone(), self.args.clone());
        };
        // The script changes the folder: with host-spawn's own `-cwd`,
        // nothing starts when the host lacks the folder.
        let mut args = vec!["-cwd".to_string(), "/".to_string()];
        if !self.env.is_empty() {
            let mut names: Vec<&str> = self.env.iter().map(|(key, _)| key.as_str()).collect();
            names.sort_unstable();
            names.dedup();
            args.push("-env".into());
            args.push(names.join(","));
        }
        let dir = self.cwd.to_string_lossy().into_owned();
        let script = if self.program.is_empty() {
            HOST_SHELL
        } else {
            HOST_PROGRAM
        };
        args.extend(["sh".into(), "-c".into(), script.into(), "sh".into(), dir]);
        if !self.program.is_empty() {
            args.push(self.program.clone());
            args.extend(self.args.iter().cloned());
        }
        (spawner.to_string_lossy().into_owned(), args)
    }

    /// What the user knows the program by (error messages).
    pub fn describe(&self) -> String {
        match (&self.host_spawn, self.program.is_empty()) {
            (Some(spawner), true) => format!("the host shell ({})", spawner.display()),
            (Some(spawner), false) => {
                format!("{} on the host ({})", self.program, spawner.display())
            }
            (None, _) => self.program.clone(),
        }
    }

    pub fn arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }

    pub fn env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }
}

/// Output from the terminal's reader thread.
#[derive(Debug)]
pub enum PtyEvent {
    Output(Vec<u8>),
    /// The program exited (the master hit end of file).
    Exited,
}

/// A running program on a pseudo-terminal.
pub struct Pty {
    master: i32,
    pid: i32,
    events: mpsc::Receiver<PtyEvent>,
    exited: bool,
    /// The program's exit status was collected (`waitpid`): its pid may
    /// belong to another process now.
    reaped: bool,
}

impl Pty {
    /// Starts `command` on a new pseudo-terminal of `cols`×`rows`.
    pub fn spawn(command: &Command, cols: u16, rows: u16) -> io::Result<Pty> {
        Self::spawn_with_waker(command, cols, rows, None)
    }

    /// Like [`Pty::spawn`]; `waker` runs on the reader thread after each
    /// chunk of output (the UI asks for a repaint there).
    pub fn spawn_with_waker(
        command: &Command,
        cols: u16,
        rows: u16,
        waker: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
    ) -> io::Result<Pty> {
        // Everything the child needs is prepared before `fork`: after it,
        // only async-signal-safe calls are allowed.
        let (exec, exec_args) = command.exec_line();
        let program = CString::new(exec.as_str())?;
        let mut argv: Vec<CString> = vec![CString::new(
            Path::new(&exec)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| exec.clone()),
        )?];
        for arg in &exec_args {
            argv.push(CString::new(arg.as_str())?);
        }
        let mut argv_ptrs: Vec<*const libc::c_char> = argv.iter().map(|a| a.as_ptr()).collect();
        argv_ptrs.push(std::ptr::null());

        let mut env: Vec<(String, String)> = std::env::vars()
            .filter(|(k, _)| !command.env.iter().any(|(ck, _)| ck == k))
            .collect();
        env.extend(command.env.iter().cloned());
        let envp: Vec<CString> = env
            .iter()
            .filter_map(|(k, v)| CString::new(format!("{k}={v}")).ok())
            .collect();
        let mut envp_ptrs: Vec<*const libc::c_char> = envp.iter().map(|e| e.as_ptr()).collect();
        envp_ptrs.push(std::ptr::null());
        let cwd = CString::new(command.cwd.to_string_lossy().as_bytes())?;

        let mut master: libc::c_int = -1;
        let mut slave: libc::c_int = -1;
        let size = libc::winsize {
            ws_row: rows.max(1),
            ws_col: cols.max(1),
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: plain FFI with valid out-pointers.
        let opened = unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &size,
            )
        };
        if opened != 0 {
            return Err(io::Error::last_os_error());
        }
        // The master must not leak into other children of the IDE.
        unsafe {
            libc::fcntl(master, libc::F_SETFD, libc::FD_CLOEXEC);
        }

        // SAFETY: the child only calls async-signal-safe functions before
        // `execve` (or `_exit`).
        let pid = unsafe { libc::fork() };
        if pid < 0 {
            let error = io::Error::last_os_error();
            unsafe {
                libc::close(master);
                libc::close(slave);
            }
            return Err(error);
        }
        if pid == 0 {
            unsafe {
                libc::setsid();
                libc::ioctl(slave, libc::TIOCSCTTY as _, 0);
                libc::dup2(slave, 0);
                libc::dup2(slave, 1);
                libc::dup2(slave, 2);
                if slave > 2 {
                    libc::close(slave);
                }
                libc::close(master);
                // Default signal dispositions for the shell.
                for signal in [
                    libc::SIGCHLD,
                    libc::SIGHUP,
                    libc::SIGINT,
                    libc::SIGQUIT,
                    libc::SIGTERM,
                    libc::SIGPIPE,
                ] {
                    libc::signal(signal, libc::SIG_DFL);
                }
                libc::chdir(cwd.as_ptr());
                libc::execve(program.as_ptr(), argv_ptrs.as_ptr(), envp_ptrs.as_ptr());
                // execve failed: try the PATH, then give up.
                libc::execvp(program.as_ptr(), argv_ptrs.as_ptr());
                libc::_exit(127);
            }
        }
        unsafe {
            libc::close(slave);
        }

        let (tx, events) = mpsc::channel();
        let reader = unsafe { libc::dup(master) };
        std::thread::Builder::new()
            .name("pty-reader".into())
            .spawn(move || {
                let mut buf = vec![0u8; 16 * 1024];
                loop {
                    // SAFETY: reading into our own buffer.
                    let n = unsafe { libc::read(reader, buf.as_mut_ptr().cast(), buf.len()) };
                    if n > 0 {
                        if tx
                            .send(PtyEvent::Output(buf[..n as usize].to_vec()))
                            .is_err()
                        {
                            break;
                        }
                        if let Some(waker) = &waker {
                            waker();
                        }
                    } else if n < 0
                        && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted
                    {
                        continue;
                    } else {
                        // EOF or EIO: the slave side is closed.
                        let _ = tx.send(PtyEvent::Exited);
                        if let Some(waker) = &waker {
                            waker();
                        }
                        break;
                    }
                }
                unsafe {
                    libc::close(reader);
                }
            })?;

        Ok(Pty {
            master,
            pid,
            events,
            exited: false,
            reaped: false,
        })
    }

    /// Output read since the last call, and whether the program exited.
    pub fn read(&mut self) -> (Vec<u8>, bool) {
        let mut out = Vec::new();
        while let Ok(event) = self.events.try_recv() {
            match event {
                PtyEvent::Output(bytes) => out.extend(bytes),
                PtyEvent::Exited => self.exited = true,
            }
        }
        if self.exited {
            self.reap();
        }
        (out, self.exited)
    }

    /// Waits up to `timeout` for output (tests and short commands).
    pub fn read_timeout(&mut self, timeout: std::time::Duration) -> (Vec<u8>, bool) {
        let mut out = Vec::new();
        if let Ok(event) = self.events.recv_timeout(timeout) {
            match event {
                PtyEvent::Output(bytes) => out.extend(bytes),
                PtyEvent::Exited => self.exited = true,
            }
        }
        let (more, exited) = self.read();
        out.extend(more);
        (out, exited)
    }

    pub fn exited(&self) -> bool {
        self.exited
    }

    pub fn pid(&self) -> i32 {
        self.pid
    }

    /// Sends input (keys, paste) to the program.
    pub fn write(&self, bytes: &[u8]) -> io::Result<()> {
        let mut rest = bytes;
        while !rest.is_empty() {
            // SAFETY: writing from a valid slice.
            let n = unsafe { libc::write(self.master, rest.as_ptr().cast(), rest.len()) };
            if n < 0 {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(error);
            }
            rest = &rest[n as usize..];
        }
        Ok(())
    }

    /// New window size; the foreground program gets `SIGWINCH`.
    pub fn resize(&self, cols: u16, rows: u16) {
        let size = libc::winsize {
            ws_row: rows.max(1),
            ws_col: cols.max(1),
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: valid fd and struct.
        unsafe {
            libc::ioctl(self.master, libc::TIOCSWINSZ, &size);
        }
    }

    /// The working directory of the foreground process (Linux `/proc`).
    pub fn cwd(&self) -> Option<std::path::PathBuf> {
        let group = unsafe { libc::tcgetpgrp(self.master) };
        let pid = if group > 0 { group } else { self.pid };
        std::fs::read_link(format!("/proc/{pid}/cwd")).ok()
    }

    /// Ends the session: `SIGHUP` to the process group, like closing a
    /// terminal window.
    pub fn kill(&mut self) {
        if !self.exited {
            unsafe {
                libc::kill(-self.pid, libc::SIGHUP);
                libc::kill(self.pid, libc::SIGHUP);
            }
        }
        self.reap();
        if !self.reaped {
            // The shell needs a moment to end: a thread waits for it, so it
            // does not stay a zombie for as long as the IDE runs (one per
            // tab closed; found by the long session, 32.5).
            let pid = self.pid;
            self.reaped = true;
            let spawned = std::thread::Builder::new()
                .name("pty-reaper".into())
                .spawn(move || reap_soon(pid));
            if spawned.is_err() {
                reap_soon(pid);
            }
        }
    }

    fn reap(&mut self) {
        if self.reaped {
            return;
        }
        let mut status = 0;
        // SAFETY: non-blocking wait on our own child.
        let done = unsafe { libc::waitpid(self.pid, &mut status, libc::WNOHANG) };
        if done == self.pid {
            self.reaped = true;
        }
    }
}

/// Collects the exit status of `pid`, which was sent `SIGHUP`: it gets
/// 2 s to end, then `SIGKILL` (a program that ignores the hangup).
fn reap_soon(pid: i32) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    let mut status = 0;
    while std::time::Instant::now() < deadline {
        // SAFETY: non-blocking wait on our own child.
        let done = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
        if done != 0 {
            // Collected, or not ours any more (-1).
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    // SAFETY: signals and a blocking wait on our own child.
    unsafe {
        libc::kill(-pid, libc::SIGKILL);
        libc::kill(pid, libc::SIGKILL);
        libc::waitpid(pid, &mut status, 0);
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        self.kill();
        unsafe {
            libc::close(self.master);
        }
    }
}
