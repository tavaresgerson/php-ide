//! The MFA code an AWS role with `mfa_serial` asks for: the request's
//! thread waits for the dialog's answer (or for the request to be
//! cancelled), the UI goes on drawing.

use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use eframe::egui;
use phpide_http::aws::MfaPrompt;
use phpide_http::client::CancelToken;

use super::request_view::{field, note};
use crate::design::components::{Button, Dialog, TextInput};
use crate::PhpIdeApp;

/// A question waiting for the dialog.
struct Ask {
    id: u64,
    text: String,
    reply: mpsc::Sender<Option<String>>,
}

#[derive(Default)]
struct Queue {
    asks: VecDeque<Ask>,
    /// The UI, woken when a question arrives.
    ctx: Option<egui::Context>,
}

/// The questions of the HTTP Client's requests (shared with their
/// threads).
#[derive(Clone, Default)]
pub(crate) struct Asks(Arc<Mutex<Queue>>);

/// The dialog's state.
#[derive(Default)]
pub(crate) struct Mfa {
    pub asks: Asks,
    code: String,
}

static NEXT: AtomicU64 = AtomicU64::new(1);

impl Asks {
    /// What a request's thread asks with: the question goes to the
    /// dialog, the thread waits for the answer; `None` when the dialog is
    /// cancelled or the request is.
    pub(crate) fn prompt(&self, cancel: CancelToken) -> Rc<MfaPrompt> {
        let queue = self.0.clone();
        Rc::new(move |text: &str| {
            let (tx, rx) = mpsc::channel();
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            {
                let mut q = queue.lock().ok()?;
                q.asks.push_back(Ask {
                    id,
                    text: text.to_string(),
                    reply: tx,
                });
                if let Some(ctx) = &q.ctx {
                    ctx.request_repaint();
                }
            }
            loop {
                match rx.recv_timeout(Duration::from_millis(100)) {
                    Ok(answer) => return answer,
                    Err(mpsc::RecvTimeoutError::Timeout) if !cancel.is_cancelled() => {}
                    Err(_) => {
                        if let Ok(mut q) = queue.lock() {
                            q.asks.retain(|a| a.id != id);
                        }
                        return None;
                    }
                }
            }
        })
    }

    /// Whether a request waits for an MFA code.
    #[cfg(test)]
    pub(crate) fn waiting(&self) -> bool {
        self.0.lock().is_ok_and(|q| !q.asks.is_empty())
    }

    fn first(&self, ctx: &egui::Context) -> Option<(u64, String)> {
        let mut q = self.0.lock().ok()?;
        if q.ctx.is_none() {
            q.ctx = Some(ctx.clone());
        }
        q.asks.front().map(|a| (a.id, a.text.clone()))
    }

    fn answer(&self, id: u64, answer: Option<String>) {
        if let Ok(mut q) = self.0.lock() {
            if let Some(ask) = q
                .asks
                .iter()
                .position(|a| a.id == id)
                .and_then(|i| q.asks.remove(i))
            {
                let _ = ask.reply.send(answer);
            }
        }
    }
}

/// Draws the dialog of the first question waiting.
pub(crate) fn show(app: &mut PhpIdeApp, ctx: &egui::Context) {
    let mfa = &mut app.http.mfa;
    let Some((id, text)) = mfa.asks.first(ctx) else {
        mfa.code.clear();
        return;
    };
    let code = &mut mfa.code;
    let mut cancel = false;
    let mut clicked = false;
    let response = Dialog::new(("http-mfa", id), "Multi-factor authentication").show(
        ctx,
        |ui| {
            let mut entered = false;
            note(ui, &text);
            field(ui, "MFA Code", |ui| {
                let input = TextInput::new(code)
                    .label("MFA Code")
                    .hint("123456")
                    .id_salt(("http-mfa-code", id))
                    .show(ui);
                if ui.memory(|m| m.focused().is_none()) {
                    input.request_focus();
                }
                entered = input.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            });
            note(
                ui,
                "The request waits for the code; Cancel sends nothing. The role's keys are \
                 kept until they expire.",
            );
            entered
        },
        |ui| {
            if Button::primary("OK").show(ui).clicked() {
                clicked = true;
            }
            if Button::new("Cancel").show(ui).clicked() {
                cancel = true;
            }
        },
    );
    let ok = clicked || response.inner;
    if ok || cancel || response.dismissed {
        let answer = std::mem::take(code);
        let answer = (ok && !answer.trim().is_empty()).then_some(answer);
        mfa.asks.answer(id, answer);
    }
    ctx.request_repaint_after(Duration::from_millis(100));
}
