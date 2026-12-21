//! Language servers run below the window: a server busy in every core —
//! PHPantom counting the references of code lenses — no longer takes the
//! time of the window's frames.

use std::process::Command;

/// The nice value language servers run at (their threads inherit it).
pub(crate) const SERVER_NICE: i32 = 10;

/// `cmd`, started at [`SERVER_NICE`] or below (never above: an IDE already
/// below keeps its servers there). A server the Flatpak runs on the host
/// keeps the host's priority: only `flatpak-spawn` is lowered.
pub(crate) fn below_the_window(mut cmd: Command) -> Command {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: getpriority and setpriority are async-signal-safe and act
        // on the child alone, between fork and exec.
        unsafe {
            cmd.pre_exec(|| {
                if libc::getpriority(libc::PRIO_PROCESS, 0) < SERVER_NICE {
                    libc::setpriority(libc::PRIO_PROCESS, 0, SERVER_NICE);
                }
                Ok(())
            });
        }
    }
    cmd
}

#[cfg(test)]
mod tests;
