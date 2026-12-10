//! Spawn com saída incremental — `T-RUN-001-02` (RUN-001).
//!
//! [`run`]/[`spawn_job`] agregam stdout/stderr ao final; painéis de execução
//! precisam de **linhas enquanto o processo roda** (Run tool window, PHPUnit
//! com árvore progressiva). [`spawn_stream`] spawna com o mesmo contrato de
//! [`CommandSpec`] (vetor de args, cwd, env, grupo de processos próprio) e
//! entrega eventos por canal: linha de stdout, linha de stderr e exit code.
//! Stop mata o grupo inteiro (NFR-003-03); variáveis de ambiente nunca vão
//! para a descrição pública (redaction, RUN-001/T-RUN-001-05).

use std::io::{BufRead, BufReader};
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use phpide_core::{Component, IdeError};

use crate::process::{build_command, kill_process_tree, CommandSpec};

/// Evento incremental de um processo em execução.
#[derive(Debug, Clone, PartialEq)]
pub enum StreamEvent {
    /// Linha de stdout (sem terminador).
    Line(String),
    /// Linha de stderr (sem terminador).
    ErrLine(String),
    /// Processo encerrado; `None` = morto por sinal/Stop (sem exit code).
    Exit(Option<i32>),
}

/// Handle de um processo com saída em streaming.
///
/// A UI faz poll por frame com [`StreamingChild::drain`]; o Stop é imediato
/// e alcança descendentes (grupo de processos, Unix).
pub struct StreamingChild {
    rx: Receiver<StreamEvent>,
    source: Source,
    /// Descrição segura para exibição: programa + args (nunca env).
    pub description: String,
}

/// What produces the events: a process, or a task in a thread of the IDE
/// (the HTTP Client's collection runs, Phase 20).
enum Source {
    Process(Arc<Mutex<Child>>),
    Task(Arc<TaskState>),
}

#[derive(Default)]
struct TaskState {
    cancelled: AtomicBool,
    done: AtomicBool,
    on_cancel: Mutex<Vec<Box<dyn Fn() + Send>>>,
}

/// Where a task writes its lines; it asks here whether it was stopped.
#[derive(Clone)]
pub struct TaskOutput {
    tx: Sender<StreamEvent>,
    state: Arc<TaskState>,
}

impl TaskOutput {
    /// A line of output (stdout).
    pub fn line(&self, line: impl Into<String>) {
        let _ = self.tx.send(StreamEvent::Line(line.into()));
    }

    /// A line of errors (stderr).
    pub fn err_line(&self, line: impl Into<String>) {
        let _ = self.tx.send(StreamEvent::ErrLine(line.into()));
    }

    /// Stop was asked for: the task should end soon.
    pub fn is_cancelled(&self) -> bool {
        self.state.cancelled.load(Ordering::SeqCst)
    }

    /// Runs `f` when the task is stopped (to interrupt what it waits on);
    /// at once if it already was.
    pub fn on_cancel(&self, f: impl Fn() + Send + 'static) {
        if self.is_cancelled() {
            f();
            return;
        }
        if let Ok(mut list) = self.state.on_cancel.lock() {
            list.push(Box::new(f));
        }
    }
}

/// Runs `task` in a thread as if it were a process: its lines are the
/// output, its return value the exit code (none when stopped).
pub fn spawn_task(
    description: impl Into<String>,
    task: impl FnOnce(&TaskOutput) -> i32 + Send + 'static,
) -> StreamingChild {
    let (tx, rx) = channel::<StreamEvent>();
    let state = Arc::new(TaskState::default());
    let output = TaskOutput {
        tx: tx.clone(),
        state: state.clone(),
    };
    let done = state.clone();
    let failed = tx.clone();
    let spawned = std::thread::Builder::new()
        .name("ide-task".into())
        .spawn(move || {
            // A task that panics ends like a process that failed, with its
            // message as the last line: the run does not stay "running"
            // (32.2).
            let code = phpide_core::diag::recover(|| task(&output)).unwrap_or_else(|message| {
                let _ = tx.send(StreamEvent::ErrLine(format!("The task failed: {message}")));
                1
            });
            done.done.store(true, Ordering::SeqCst);
            let code = (!done.cancelled.load(Ordering::SeqCst)).then_some(code);
            let _ = tx.send(StreamEvent::Exit(code));
        });
    if let Err(e) = spawned {
        state.done.store(true, Ordering::SeqCst);
        let _ = failed.send(StreamEvent::ErrLine(format!("Could not start: {e}")));
        let _ = failed.send(StreamEvent::Exit(Some(1)));
    }
    StreamingChild {
        rx,
        source: Source::Task(state),
        description: description.into(),
    }
}

impl StreamingChild {
    /// Drena todos os eventos disponíveis agora (não bloqueia).
    pub fn drain(&self) -> Vec<StreamEvent> {
        let mut out = Vec::new();
        while let Ok(ev) = self.rx.try_recv() {
            out.push(ev);
        }
        out
    }

    /// `true` enquanto o processo não foi reaped.
    pub fn is_running(&self) -> bool {
        match &self.source {
            Source::Process(child) => child
                .lock()
                .map(|mut c| c.try_wait().ok().flatten().is_none())
                .unwrap_or(false),
            Source::Task(state) => !state.done.load(Ordering::SeqCst),
        }
    }

    /// Encerra o grupo de processos (Stop — Ctrl+F2 no painel Run).
    pub fn stop(&self) {
        match &self.source {
            Source::Process(child) => {
                if let Ok(mut child) = child.lock() {
                    kill_process_tree(&mut child, true);
                }
            }
            Source::Task(state) => {
                state.cancelled.store(true, Ordering::SeqCst);
                if let Ok(list) = state.on_cancel.lock() {
                    for f in list.iter() {
                        f();
                    }
                }
            }
        }
    }
}

/// Spawna `spec` com stdout/stderr line-buffered chegando por eventos.
pub fn spawn_stream(spec: CommandSpec) -> Result<StreamingChild, IdeError> {
    let description = format!("{} {}", spec.program, spec.args.join(" "));
    let mut child = build_command(&spec)
        .spawn()
        .map_err(|e| IdeError::spawn(Component::Exec, std::path::Path::new(&spec.program), &e))?;
    let streams: [Option<Box<dyn std::io::Read + Send>>; 2] = [
        child
            .stdout
            .take()
            .map(|s| Box::new(s) as Box<dyn std::io::Read + Send>),
        child
            .stderr
            .take()
            .map(|s| Box::new(s) as Box<dyn std::io::Read + Send>),
    ];
    let child = Arc::new(Mutex::new(child));
    let (tx, rx) = channel::<StreamEvent>();

    let mut pump_handles = Vec::new();
    for (pipe, is_err) in streams.into_iter().zip([false, true]) {
        let Some(pipe) = pipe else { continue };
        let tx = tx.clone();
        pump_handles.push(std::thread::spawn(move || {
            let reader = BufReader::new(pipe);
            for line in reader.lines() {
                let Ok(line) = line else { break };
                let ev = if is_err {
                    StreamEvent::ErrLine(line)
                } else {
                    StreamEvent::Line(line)
                };
                if tx.send(ev).is_err() {
                    break;
                }
            }
        }));
    }

    // Worker de wait: reaped o filho, junta os pumps (o EOF do pipe vem com a
    // morte do processo) e SÓ ENTÃO publica Exit — toda linha chega ao
    // receptor antes do evento de saída, sem corrida no drain da UI.
    let waiter_child = child.clone();
    std::thread::spawn(move || loop {
        let status = waiter_child.lock().map(|mut c| c.try_wait().ok().flatten());
        match status {
            Ok(Some(status)) => {
                for handle in pump_handles {
                    let _ = handle.join();
                }
                let _ = tx.send(StreamEvent::Exit(status.code()));
                break;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            // Mutex envenenado: nada mais a fazer.
            Err(_) => break,
        }
    });

    Ok(StreamingChild {
        rx,
        source: Source::Process(child),
        description,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn streams_lines_incrementally_and_exits() {
        let spec = CommandSpec::new(
            "sh",
            vec![
                "-c".into(),
                "echo um; sleep 0.2; echo dois; echo err 1>&2".into(),
            ],
        );
        let child = spawn_stream(spec).unwrap();
        assert!(child.is_running());
        let mut lines = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut exit = None;
        while Instant::now() < deadline {
            for ev in child.drain() {
                match ev {
                    StreamEvent::Line(l) => lines.push(l),
                    StreamEvent::ErrLine(l) => lines.push(format!("err:{l}")),
                    StreamEvent::Exit(c) => exit = Some(c),
                }
            }
            if exit.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        // Ordem entre pumps (stdout/stderr) é concorrente por desenho — cada
        // pump tem sua thread. O que o contrato garante: todo o conteúdo das
        // duas linhas de ambos os streams chega, com Exit ao final (ordenado
        // pelo join das pumps no waiter). Compara por conjunto ordenado.
        let mut got = lines;
        got.sort();
        let mut want = vec!["dois".to_string(), "err:err".to_string(), "um".to_string()];
        want.sort();
        assert_eq!(got, want);
        assert_eq!(exit, Some(Some(0)));
        assert!(!child.is_running());
    }

    fn wait_exit(child: &StreamingChild) -> (Vec<String>, Option<Option<i32>>) {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut lines = Vec::new();
        while Instant::now() < deadline {
            for ev in child.drain() {
                match ev {
                    StreamEvent::Line(l) => lines.push(l),
                    StreamEvent::ErrLine(l) => lines.push(format!("err:{l}")),
                    StreamEvent::Exit(c) => return (lines, Some(c)),
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        (lines, None)
    }

    #[test]
    fn tasks_stream_lines_and_stop_like_processes() {
        let child = spawn_task("task", |out| {
            out.line("one");
            out.err_line("two");
            3
        });
        assert_eq!(
            wait_exit(&child),
            (
                vec!["one".to_string(), "err:two".to_string()],
                Some(Some(3))
            )
        );
        assert!(!child.is_running());

        let child = spawn_task("long", |out| {
            let woken = Arc::new(AtomicBool::new(false));
            let flag = woken.clone();
            out.on_cancel(move || flag.store(true, Ordering::SeqCst));
            while !out.is_cancelled() {
                std::thread::sleep(Duration::from_millis(5));
            }
            out.line(if woken.load(Ordering::SeqCst) {
                "woken"
            } else {
                "not woken"
            });
            0
        });
        std::thread::sleep(Duration::from_millis(30));
        assert!(child.is_running());
        child.stop();
        assert_eq!(wait_exit(&child), (vec!["woken".to_string()], Some(None)));
    }

    #[test]
    fn a_task_that_panics_ends_as_a_failure_with_its_message() {
        let child = spawn_task("broken", |out| {
            out.line("before");
            panic!("broken task")
        });
        assert_eq!(
            wait_exit(&child),
            (
                vec![
                    "before".to_string(),
                    "err:The task failed: broken task".to_string()
                ],
                Some(Some(1))
            )
        );
    }

    #[test]
    fn stop_kills_streaming_process() {
        let spec = CommandSpec::new("sh", vec!["-c".into(), "sleep 30".into()]);
        let child = spawn_stream(spec).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        child.stop();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut exit = None;
        while Instant::now() < deadline {
            for ev in child.drain() {
                if let StreamEvent::Exit(c) = ev {
                    exit = Some(c);
                }
            }
            if exit.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(exit, Some(None), "morto por Stop: sem exit code");
        assert!(!child.is_running());
    }

    #[test]
    fn description_never_contains_env() {
        // A descrição pública do processo leva programa + args, nunca env:
        // segredos de configuração não podem vazar para a tool window (RUN-001).
        let spec = CommandSpec::new("sh", vec!["-c".into(), "true".into()])
            .env("API_KEY", "super-secreta-123");
        let child = spawn_stream(spec).unwrap();
        assert!(
            !child.description.contains("super-secreta-123"),
            "{}",
            child.description
        );
        child.stop();
    }
}
