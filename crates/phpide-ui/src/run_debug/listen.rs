//! Listening for Xdebug without a debug run (P-17), like PhpStorm's "Start
//! Listening for PHP Debug Connections": a page opened in the browser with
//! the Xdebug extension, or a `php` started in a terminal, connects to the
//! IDE and stops at the breakpoints.
//!
//! The listener accepts any IDE key (browser extensions send their own) and
//! stays up between connections until it is stopped. A debug run started
//! meanwhile uses it instead of opening another one.

use std::path::Path;

use phpide_dbgp::engine::DebugEngine;
use phpide_dbgp::listener::ListenerConfig;
use phpide_dbgp::mapping::PathMappings;

use super::{DebugStatus, RunDebugState};

impl RunDebugState {
    /// Starts listening on the debug port, for the project in `root`.
    pub fn start_listening(&mut self, root: &Path) -> Result<(), String> {
        if self.status.is_active() {
            return Err("a debug session is already active".to_string());
        }
        // The engine binds the port on its own thread and says so only a
        // frame later (`EngineEvent::Failed`): find a taken port here, so
        // the item never shows a listener that is not there.
        if std::net::TcpListener::bind(("127.0.0.1", self.port)).is_err() {
            return Err(format!(
                "port {} is in use (another IDE listening for Xdebug?)",
                self.port
            ));
        }
        let engine = DebugEngine::start(
            ListenerConfig {
                port: self.port,
                ide_key: None,
                ..Default::default()
            },
            PathMappings::new(root.to_path_buf()),
            self.bp_store.clone(),
        )
        .map_err(|e| format!("could not listen for Xdebug connections: {e}"))?;
        self.engine = Some(engine);
        self.status = DebugStatus::Listening;
        self.listen_mode = true;
        Ok(())
    }

    /// Stops listening. A session in progress goes on until it ends; the
    /// listener closes then.
    pub fn stop_listening(&mut self) {
        self.listen_mode = false;
        if self.status == DebugStatus::Listening && self.debug_session.is_none() {
            if let Some(mut engine) = self.engine.take() {
                engine.shutdown();
            }
            self.status = DebugStatus::Idle;
        }
    }
}

#[cfg(test)]
mod tests;
