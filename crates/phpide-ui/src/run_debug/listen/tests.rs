use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};

use super::super::{DebugStatus, RunDebugState};

/// A port nobody listens on (the system picks it).
fn free_port() -> u16 {
    TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// What Xdebug does for a request without breakpoints: connects with its
/// IDE key, answers `run` with "stopped" and waits for the IDE to close.
fn request(port: u16, idekey: &str) {
    // The engine binds the port on its own thread: it may not be there yet.
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut stream = loop {
        match TcpStream::connect(("127.0.0.1", port)) {
            Ok(stream) => break stream,
            Err(error) if Instant::now() > deadline => panic!("connect: {error}"),
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    };
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let init = format!(
        r#"<init xmlns="urn:debugger_protocol_v1" fileuri="file:///proj/index.php" language="PHP" protocol_version="1.0" appid="1" idekey="{idekey}"></init>"#
    );
    stream.write_all(init.as_bytes()).unwrap();
    stream.write_all(&[0]).unwrap();
    let mut command = Vec::new();
    let mut byte = [0u8; 1];
    while stream.read(&mut byte).unwrap() == 1 && byte[0] != 0 {
        command.push(byte[0]);
    }
    let command = String::from_utf8_lossy(&command).into_owned();
    assert!(command.starts_with("run"), "expected run, got {command}");
    let id = command
        .split("-i ")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .unwrap_or("1");
    let stopped = format!(
        r#"<response command="run" transaction_id="{id}" status="stopped" reason="ok"></response>"#
    );
    stream.write_all(stopped.as_bytes()).unwrap();
    stream.write_all(&[0]).unwrap();
    let mut rest = Vec::new();
    let _ = stream.read_to_end(&mut rest);
}

#[test]
fn listening_takes_one_connection_after_another_until_stopped() {
    let mut state = RunDebugState {
        port: free_port(),
        ..Default::default()
    };
    state
        .start_listening(std::path::Path::new("/proj"))
        .unwrap();
    assert_eq!(state.status, DebugStatus::Listening);

    // Two requests in a row, with the keys browser extensions send.
    for key in ["PHPSTORM", "VSCODE"] {
        let port = state.port;
        // The engine talks to Xdebug on its own thread; the end of the
        // session is an event sent before the socket closes.
        std::thread::spawn(move || request(port, key))
            .join()
            .unwrap();
        state.poll();
        assert_eq!(state.status, DebugStatus::Listening, "after {key}");
        assert!(state.engine.is_some(), "still listening after {key}");
    }

    state.stop_listening();
    assert_eq!(state.status, DebugStatus::Idle);
    assert!(state.engine.is_none() && !state.listen_mode);
    // The port is free again.
    let deadline = Instant::now() + Duration::from_secs(5);
    while TcpListener::bind(("127.0.0.1", state.port)).is_err() {
        assert!(Instant::now() < deadline, "the port stays taken");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_taken_port_is_said_plainly() {
    let taken = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let mut state = RunDebugState {
        port: taken.local_addr().unwrap().port(),
        ..Default::default()
    };
    let error = state
        .start_listening(std::path::Path::new("/proj"))
        .unwrap_err();
    assert!(error.contains("is in use"), "{error}");
    assert_eq!(state.status, DebugStatus::Idle);
    assert!(!state.listen_mode);
}

#[test]
fn listening_does_not_start_twice_and_closing_the_project_ends_it() {
    let mut state = RunDebugState {
        port: free_port(),
        ..Default::default()
    };
    state
        .start_listening(std::path::Path::new("/proj"))
        .unwrap();
    let error = state
        .start_listening(std::path::Path::new("/proj"))
        .unwrap_err();
    assert!(error.contains("already active"), "{error}");
    state.shutdown();
    assert!(!state.listen_mode && state.engine.is_none());
}

#[test]
fn a_listener_that_cannot_bind_ends_the_session_and_says_why() {
    // The port is free when it is checked and taken when the engine binds
    // it (or a debug run's port is taken): the state does not stay
    // "Listening" for a connection that cannot come.
    let taken = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = taken.local_addr().unwrap().port();
    let mut state = RunDebugState {
        port,
        ..Default::default()
    };
    state.engine = Some(
        phpide_dbgp::engine::DebugEngine::start(
            phpide_dbgp::listener::ListenerConfig {
                port,
                ide_key: None,
                ..Default::default()
            },
            phpide_dbgp::mapping::PathMappings::new("/proj".into()),
            state.bp_store.clone(),
        )
        .unwrap(),
    );
    state.status = DebugStatus::Listening;
    state.listen_mode = true;
    let deadline = Instant::now() + Duration::from_secs(5);
    while state.status == DebugStatus::Listening {
        assert!(Instant::now() < deadline, "the state stays Listening");
        std::thread::sleep(Duration::from_millis(20));
        state.poll();
    }
    assert_eq!(state.status, DebugStatus::Idle);
    assert!(state.engine.is_none() && !state.listen_mode);
    let notice = state.notice.take().unwrap_or_default();
    assert!(notice.contains("could not listen"), "{notice}");
}
