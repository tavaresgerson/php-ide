//! Redis commands that turn a connection into a stream (L-13): `SUBSCRIBE`,
//! `PSUBSCRIBE`, `SSUBSCRIBE` and `MONITOR` run on a connection of their
//! own, which reads what the server sends until the console stops it. The
//! console's connection stays as it was.
//!
//! The connection speaks RESP2 itself (the client library reads one reply
//! per command, and loses one after a read that timed out), to the same
//! place the session goes: the server, the SSH tunnel's end or the TLS
//! bridge's.

use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
#[cfg(unix)]
use std::path::PathBuf;
use std::time::Duration;

use phpide_core::{ErrorKind, IdeError};
use redis::Value as Reply;

use super::nosql_error;

/// Commands that stream.
pub const STREAMING: &[&str] = &["SUBSCRIBE", "PSUBSCRIBE", "SSUBSCRIBE", "MONITOR"];

/// How long `next` waits for the server before it says nothing came.
const WAIT: Duration = Duration::from_millis(200);
const CONNECT: Duration = Duration::from_secs(10);
/// A reply bigger than this ends the stream (a broken or hostile server).
const MOST: usize = 512 * 1024 * 1024 + 1024;

/// Whether a console line streams.
pub fn streams(line: &str) -> bool {
    line.split_whitespace()
        .next()
        .is_some_and(|word| STREAMING.contains(&word.to_ascii_uppercase().as_str()))
}

/// Where a new connection goes, and how it logs in.
#[derive(Clone)]
pub(crate) struct Address {
    pub place: Place,
    pub user: String,
    pub password: Option<String>,
}

#[derive(Clone)]
pub(crate) enum Place {
    Tcp(String, u16),
    #[cfg(unix)]
    Unix(PathBuf),
}

trait Stream: Read + Write + Send {}
impl<T: Read + Write + Send> Stream for T {}

/// A connection that streams what the server sends.
pub struct Listener {
    stream: Box<dyn Stream>,
    buffer: Vec<u8>,
    /// Set the read timeout on the socket.
    wait: Box<dyn Fn(Option<Duration>) -> io::Result<()> + Send>,
}

impl std::fmt::Debug for Listener {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Listener")
    }
}

fn listen_error(message: impl Into<String>, detail: impl ToString) -> IdeError {
    let mut error = nosql_error(
        "redis.listen",
        message,
        "check the connection and run it again",
    )
    .with_detail(detail.to_string());
    error.kind = ErrorKind::Io;
    error
}

impl Listener {
    /// Connects, logs in and sends the command (its words, the first one a
    /// streaming command).
    pub(crate) fn open(address: &Address, words: &[String]) -> Result<Listener, IdeError> {
        let unreachable =
            |error: io::Error| listen_error("cannot open a connection to Redis", error);
        let mut listener = match &address.place {
            Place::Tcp(host, port) => {
                let mut last = io::Error::new(io::ErrorKind::NotFound, "no address for the host");
                let mut found = None;
                for socket in (host.as_str(), *port)
                    .to_socket_addrs()
                    .map_err(unreachable)?
                {
                    match TcpStream::connect_timeout(&socket, CONNECT) {
                        Ok(stream) => {
                            found = Some(stream);
                            break;
                        }
                        Err(error) => last = error,
                    }
                }
                let stream = found.ok_or_else(|| unreachable(last))?;
                let _ = stream.set_nodelay(true);
                let control = stream.try_clone().map_err(unreachable)?;
                Listener {
                    stream: Box::new(stream),
                    buffer: Vec::new(),
                    wait: Box::new(move |wait| control.set_read_timeout(wait)),
                }
            }
            #[cfg(unix)]
            Place::Unix(path) => {
                let stream = std::os::unix::net::UnixStream::connect(path).map_err(unreachable)?;
                let control = stream.try_clone().map_err(unreachable)?;
                Listener {
                    stream: Box::new(stream),
                    buffer: Vec::new(),
                    wait: Box::new(move |wait| control.set_read_timeout(wait)),
                }
            }
        };
        (listener.wait)(Some(CONNECT)).map_err(unreachable)?;
        if let Some(password) = &address.password {
            let mut auth = vec!["AUTH".to_string()];
            if !address.user.is_empty() {
                auth.push(address.user.clone());
            }
            auth.push(password.clone());
            listener.send(&auth)?;
            if let Frame::Error(error) = listener.frame()? {
                let mut refused = nosql_error(
                    "redis.listen",
                    format!("Redis refused the login: {error}"),
                    "check the data source user and password",
                );
                refused.kind = ErrorKind::PermissionDenied;
                return Err(refused);
            }
        }
        listener.send(words)?;
        (listener.wait)(Some(WAIT)).map_err(unreachable)?;
        Ok(listener)
    }

    /// Runs a command that would change the console's connection (`HELLO`)
    /// on a connection of its own, and says what the server answered.
    pub(crate) fn once(address: &Address, words: &[String]) -> Result<String, IdeError> {
        let mut listener = Listener::open(address, words)?;
        (listener.wait)(Some(CONNECT))
            .map_err(|error| listen_error("the connection to Redis failed", error))?;
        Ok(match listener.frame()? {
            Frame::Value(reply) => super::redis::format_reply(&reply, 0),
            Frame::Error(error) => format!("(error) {error}"),
        })
    }

    fn send(&mut self, words: &[String]) -> Result<(), IdeError> {
        let mut out = format!("*{}\r\n", words.len()).into_bytes();
        for word in words {
            out.extend_from_slice(format!("${}\r\n", word.len()).as_bytes());
            out.extend_from_slice(word.as_bytes());
            out.extend_from_slice(b"\r\n");
        }
        self.stream
            .write_all(&out)
            .and_then(|()| self.stream.flush())
            .map_err(|error| listen_error("the connection to Redis failed", error))
    }

    /// The next frame, waiting as long as the socket's timeout says.
    fn frame(&mut self) -> Result<Frame, IdeError> {
        loop {
            if let Some(frame) = self.take()? {
                return Ok(frame);
            }
            self.fill()?;
        }
    }

    fn take(&mut self) -> Result<Option<Frame>, IdeError> {
        match parse(&self.buffer, 0) {
            Ok(Some((frame, used))) => {
                self.buffer.drain(..used);
                Ok(Some(frame))
            }
            Ok(None) if self.buffer.len() > MOST => Err(listen_error(
                "Redis sent a reply too big to show",
                format!("{} bytes", self.buffer.len()),
            )),
            Ok(None) => Ok(None),
            Err(error) => Err(listen_error("Redis sent something that is not RESP", error)),
        }
    }

    fn fill(&mut self) -> Result<(), IdeError> {
        let mut chunk = [0u8; 16 * 1024];
        match self.stream.read(&mut chunk) {
            Ok(0) => Err(listen_error("Redis closed the connection", "end of stream")),
            Ok(read) => {
                self.buffer.extend_from_slice(&chunk[..read]);
                Ok(())
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                let mut silent = listen_error("Redis did not answer", error);
                silent.kind = ErrorKind::Timeout;
                Err(silent)
            }
            Err(error) => Err(listen_error("the connection to Redis failed", error)),
        }
    }

    /// What the server sent next, as redis-cli shows it; `None` when
    /// nothing came for a moment (check whether to stop, then ask again).
    pub fn receive(&mut self) -> Result<Option<String>, IdeError> {
        loop {
            if let Some(frame) = self.take()? {
                return Ok(Some(match frame {
                    Frame::Value(reply) => super::redis::format_reply(&reply, 0),
                    Frame::Error(error) => format!("(error) {error}"),
                }));
            }
            match self.fill() {
                Ok(()) => {}
                Err(error) if error.kind == ErrorKind::Timeout => return Ok(None),
                Err(error) => return Err(error),
            }
        }
    }
}

/// A RESP2 frame: a value, or an error reply.
#[derive(Debug, PartialEq)]
enum Frame {
    Value(Reply),
    Error(String),
}

/// The line at `at` (without its `\r\n`) and where the next one starts.
fn line(buffer: &[u8], at: usize) -> Option<(&[u8], usize)> {
    let rest = buffer.get(at..)?;
    let end = rest.windows(2).position(|pair| pair == b"\r\n")?;
    Some((&rest[..end], at + end + 2))
}

fn number(bytes: &[u8]) -> Result<i64, String> {
    std::str::from_utf8(bytes)
        .ok()
        .and_then(|text| text.parse().ok())
        .ok_or_else(|| format!("not a number: {}", String::from_utf8_lossy(bytes)))
}

/// A blob's bytes (`None`: a null) and where it ends; `None`: not all of
/// it is here yet.
type Blob<'a> = Option<(Option<&'a [u8]>, usize)>;

/// The frame at `at`, and where it ends; `None`: not all of it is here yet.
/// RESP2, and RESP3 for what `HELLO 3` answers.
fn parse(buffer: &[u8], at: usize) -> Result<Option<(Frame, usize)>, String> {
    let Some(&kind) = buffer.get(at) else {
        return Ok(None);
    };
    let Some((head, next)) = line(buffer, at + 1) else {
        return Ok(None);
    };
    let text = || String::from_utf8_lossy(head).into_owned();
    // `$`, `!` and `=`: a length, then that many bytes.
    let blob = || -> Result<Blob<'_>, String> {
        let length = number(head)?;
        if length < 0 {
            return Ok(Some((None, next)));
        }
        let end = next + length as usize;
        if buffer.len() < end + 2 {
            return Ok(None);
        }
        Ok(Some((Some(&buffer[next..end]), end + 2)))
    };
    // `count` values from `next`.
    let values = |count: i64| -> Result<Option<(Vec<Reply>, usize)>, String> {
        let mut items = Vec::with_capacity(count.clamp(0, 1024) as usize);
        let mut at = next;
        for _ in 0..count {
            let Some((item, after)) = parse(buffer, at)? else {
                return Ok(None);
            };
            items.push(match item {
                Frame::Value(value) => value,
                Frame::Error(error) => Reply::SimpleString(format!("(error) {error}")),
            });
            at = after;
        }
        Ok(Some((items, at)))
    };
    let value = |reply: Reply, end: usize| Ok(Some((Frame::Value(reply), end)));
    match kind {
        b'+' => value(
            if head == b"OK" {
                Reply::Okay
            } else {
                Reply::SimpleString(text())
            },
            next,
        ),
        b'-' => Ok(Some((Frame::Error(text()), next))),
        b':' => value(Reply::Int(number(head)?), next),
        b'_' => value(Reply::Nil, next),
        b'#' => value(Reply::Boolean(head == b"t"), next),
        b',' => value(
            Reply::Double(
                std::str::from_utf8(head)
                    .ok()
                    .and_then(|text| text.parse().ok())
                    .ok_or_else(|| format!("not a number: {}", text()))?,
            ),
            next,
        ),
        b'(' => value(Reply::SimpleString(text()), next),
        b'$' | b'=' | b'!' => match blob()? {
            None => Ok(None),
            Some((None, end)) => value(Reply::Nil, end),
            // A verbatim string starts with its format (`txt:`).
            Some((Some(bytes), end)) if kind == b'=' => value(
                Reply::BulkString(bytes.get(4..).unwrap_or_default().to_vec()),
                end,
            ),
            Some((Some(bytes), end)) if kind == b'!' => Ok(Some((
                Frame::Error(String::from_utf8_lossy(bytes).into_owned()),
                end,
            ))),
            Some((Some(bytes), end)) => value(Reply::BulkString(bytes.to_vec()), end),
        },
        b'*' | b'~' | b'>' => {
            let count = number(head)?;
            if count < 0 {
                return value(Reply::Nil, next);
            }
            match values(count)? {
                None => Ok(None),
                Some((items, end)) if kind == b'~' => value(Reply::Set(items), end),
                Some((items, end)) => value(Reply::Array(items), end),
            }
        }
        b'%' | b'|' => {
            let count = number(head)?.max(0);
            let Some((items, end)) = values(count * 2)? else {
                return Ok(None);
            };
            if kind == b'|' {
                // Attributes go before the value they describe.
                return parse(buffer, end);
            }
            let mut items = items.into_iter();
            let mut pairs = Vec::new();
            while let (Some(key), Some(item)) = (items.next(), items.next()) {
                pairs.push((key, item));
            }
            value(Reply::Map(pairs), end)
        }
        other => Err(format!("unknown reply type {:?}", other as char)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_come_whole_or_not_at_all() {
        let message = b"*3\r\n$7\r\nmessage\r\n$4\r\nnews\r\n$5\r\nhello\r\n";
        for cut in 0..message.len() {
            assert_eq!(parse(&message[..cut], 0).unwrap(), None, "{cut}");
        }
        let (frame, used) = parse(message, 0).unwrap().unwrap();
        assert_eq!(used, message.len());
        let Frame::Value(reply) = frame else {
            panic!("a value")
        };
        assert_eq!(
            super::super::redis::format_reply(&reply, 0),
            "1) \"message\"\n2) \"news\"\n3) \"hello\""
        );
        assert_eq!(
            parse(b"+1700000000.1 [0 127.0.0.1:1] \"GET\" \"a\"\r\n", 0).unwrap(),
            Some((
                Frame::Value(Reply::SimpleString(
                    "1700000000.1 [0 127.0.0.1:1] \"GET\" \"a\"".into()
                )),
                41
            ))
        );
        assert_eq!(
            parse(b"-NOAUTH Authentication required.\r\n", 0).unwrap(),
            Some((Frame::Error("NOAUTH Authentication required.".into()), 34))
        );
        assert_eq!(
            parse(b":-3\r\n$-1\r\n", 0).unwrap(),
            Some((Frame::Value(Reply::Int(-3)), 5))
        );
        assert!(parse(b"?x\r\n", 0).is_err());
        // RESP3, as HELLO 3 answers.
        let hello = b"%2\r\n$6\r\nserver\r\n$5\r\nredis\r\n$5\r\nproto\r\n:3\r\n";
        for cut in 0..hello.len() {
            assert_eq!(parse(&hello[..cut], 0).unwrap(), None, "{cut}");
        }
        let Some((Frame::Value(map), used)) = parse(hello, 0).unwrap() else {
            panic!("a map")
        };
        assert_eq!(used, hello.len());
        assert_eq!(
            super::super::redis::format_reply(&map, 0),
            "1) \"server\"\n2) \"redis\"\n3) \"proto\"\n4) (integer) 3"
        );
        assert_eq!(
            parse(b"|1\r\n+a\r\n+b\r\n#t\r\n", 0).unwrap(),
            Some((Frame::Value(Reply::Boolean(true)), 16))
        );
    }

    #[test]
    fn what_streams() {
        assert!(streams("subscribe news"));
        assert!(streams("  MONITOR"));
        assert!(streams("SSubscribe shard"));
        assert!(!streams("PUBLISH news hi"));
        assert!(!streams(""));
    }
}
