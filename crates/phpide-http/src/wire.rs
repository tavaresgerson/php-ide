//! The bytes of a connection: what HTTP/1.1, HTTP/2 and the proxies read
//! and write (D9: blocking, one thread per request), with the deadline
//! and Cancel in force through the socket's timeouts.

use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::time::Instant;

use crate::body::Sink;
use crate::client::{CancelToken, Error};

/// A connection's stream: TCP, TLS on it, TLS in TLS (an HTTPS proxy)…
pub(crate) trait Io: Read + Write + Send {}

impl<T: Read + Write + Send> Io for T {}

/// A stream with bytes already read from it in front (what a proxy's
/// answer brought along with its head).
pub(crate) struct Prefixed<S> {
    pre: Vec<u8>,
    pos: usize,
    inner: S,
}

impl<S> Prefixed<S> {
    pub fn new(pre: Vec<u8>, inner: S) -> Prefixed<S> {
        Prefixed { pre, pos: 0, inner }
    }
}

impl<S: Read> Read for Prefixed<S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos < self.pre.len() {
            let n = buf.len().min(self.pre.len() - self.pos);
            buf[..n].copy_from_slice(&self.pre[self.pos..self.pos + n]);
            self.pos += n;
            return Ok(n);
        }
        self.inner.read(buf)
    }
}

impl<S: Write> Write for Prefixed<S> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.inner.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// TLS on a stream; a server that closes without `close_notify` (common)
/// ends the body instead of failing.
pub(crate) struct Tls<S: Read + Write>(pub rustls::StreamOwned<rustls::ClientConnection, S>);

impl<S: Read + Write> Read for Tls<S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.0.read(buf) {
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Ok(0),
            other => other,
        }
    }
}

impl<S: Read + Write> Write for Tls<S> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

/// Sets the socket's timeouts to what is left before `deadline`.
pub(crate) fn arm(
    tcp: &TcpStream,
    deadline: Option<Instant>,
    stage: &'static str,
) -> Result<(), Error> {
    let left = match deadline {
        Some(d) => {
            let left = d.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(Error::Timeout(stage));
            }
            Some(left)
        }
        None => None,
    };
    tcp.set_read_timeout(left)
        .map_err(|e| Error::Io(e.to_string()))?;
    tcp.set_write_timeout(left)
        .map_err(|e| Error::Io(e.to_string()))
}

pub(crate) fn io_error(e: io::Error, cancel: &CancelToken, stage: &'static str) -> Error {
    if cancel.is_cancelled() {
        Error::Cancelled
    } else if e.kind() == io::ErrorKind::InvalidData {
        // Only TLS says the data is invalid: an alert after the handshake
        // (a client certificate refused in TLS 1.3).
        Error::Tls(crate::tls::explain(&e.to_string(), true))
    } else if matches!(
        e.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    ) {
        Error::Timeout(stage)
    } else {
        Error::Io(e.to_string())
    }
}

/// A reader with a buffer for heads, frames, chunks and the rest.
pub(crate) struct Input<R: Read> {
    pub inner: R,
    buf: Vec<u8>,
    pos: usize,
    pub first_byte: Option<Instant>,
}

/// Status, reason, version, headers and the head's size.
pub(crate) type Head = (u16, String, String, Vec<(String, String)>, usize);

impl<R: Read> Input<R> {
    pub fn new(inner: R) -> Input<R> {
        Input {
            inner,
            buf: Vec::new(),
            pos: 0,
            first_byte: None,
        }
    }

    /// The stream and what was read from it but not used.
    pub fn into_parts(self) -> (R, Vec<u8>) {
        (self.inner, self.buf[self.pos..].to_vec())
    }

    pub fn fill(&mut self, cancel: &CancelToken, stage: &'static str) -> Result<usize, Error> {
        if self.pos > 0 && self.pos == self.buf.len() {
            self.buf.clear();
            self.pos = 0;
        }
        let mut chunk = [0u8; 16 * 1024];
        let n = self
            .inner
            .read(&mut chunk)
            .map_err(|e| io_error(e, cancel, stage))?;
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        if n > 0 && self.first_byte.is_none() {
            self.first_byte = Some(Instant::now());
        }
        self.buf.extend_from_slice(&chunk[..n]);
        Ok(n)
    }

    pub fn line(&mut self, cancel: &CancelToken) -> Result<String, Error> {
        loop {
            if let Some(i) = self.buf[self.pos..].iter().position(|&b| b == b'\n') {
                let line = &self.buf[self.pos..self.pos + i];
                let line = String::from_utf8_lossy(line)
                    .trim_end_matches('\r')
                    .to_string();
                self.pos += i + 1;
                return Ok(line);
            }
            if self.buf.len() - self.pos > 256 * 1024 {
                return Err(Error::Protocol("header line too long".into()));
            }
            if self.fill(cancel, "waiting")? == 0 {
                return Err(Error::Protocol(
                    "the connection closed before the response".into(),
                ));
            }
        }
    }

    /// Status line and headers.
    pub fn head(&mut self, cancel: &CancelToken) -> Result<Head, Error> {
        let status_line = self.line(cancel)?;
        let mut parts = status_line.splitn(3, ' ');
        let version = parts.next().unwrap_or_default().to_string();
        if !version.starts_with("HTTP/") {
            return Err(Error::Protocol(format!("not HTTP: {status_line:.80}")));
        }
        let status: u16 = parts
            .next()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| Error::Protocol(format!("bad status line: {status_line:.80}")))?;
        let reason = parts.next().unwrap_or_default().to_string();
        let mut headers = Vec::new();
        let mut size = status_line.len() + 2;
        loop {
            let line = self.line(cancel)?;
            size += line.len() + 2;
            if line.is_empty() {
                break;
            }
            if size > 256 * 1024 {
                return Err(Error::Protocol("headers too large".into()));
            }
            if let Some((name, value)) = line.split_once(':') {
                headers.push((name.trim().to_string(), value.trim().to_string()));
            }
        }
        Ok((status, reason, version, headers, size))
    }

    /// Up to `n` buffered bytes.
    fn take(&mut self, n: usize) -> &[u8] {
        let start = self.pos;
        let end = self.pos.saturating_add(n).min(self.buf.len());
        self.pos = end;
        &self.buf[start..end]
    }

    /// Exactly `n` bytes, into a vector (frames, small parts).
    pub fn bytes(&mut self, n: usize, cancel: &CancelToken) -> Result<Vec<u8>, Error> {
        let mut out = Vec::with_capacity(n);
        while out.len() < n {
            if self.pos == self.buf.len() && self.fill(cancel, "download")? == 0 {
                return Err(Error::Protocol(format!(
                    "the connection closed after {} of {n} bytes",
                    out.len()
                )));
            }
            let want = n - out.len();
            out.extend_from_slice(self.take(want));
        }
        Ok(out)
    }

    /// Exactly `n` bytes of the body, into `sink`.
    pub fn exact(&mut self, n: u64, sink: &mut Sink, cancel: &CancelToken) -> Result<(), Error> {
        let mut left = n;
        while left > 0 {
            if self.pos == self.buf.len() && self.fill(cancel, "download")? == 0 {
                return Err(Error::Protocol(format!(
                    "the body ended after {} of {n} bytes",
                    n - left
                )));
            }
            let want = usize::try_from(left).unwrap_or(usize::MAX);
            let chunk = self.take(want);
            left -= chunk.len() as u64;
            sink.write(chunk)?;
        }
        Ok(())
    }

    /// Everything until the connection closes, into `sink`.
    pub fn read_all(&mut self, sink: &mut Sink, cancel: &CancelToken) -> Result<(), Error> {
        sink.write(self.take(usize::MAX))?;
        while self.fill(cancel, "download")? > 0 {
            sink.write(self.take(usize::MAX))?;
        }
        Ok(())
    }

    /// A chunked body, into `sink`.
    pub fn chunked(&mut self, sink: &mut Sink, cancel: &CancelToken) -> Result<(), Error> {
        loop {
            let line = self.line(cancel)?;
            let size = line.split(';').next().unwrap_or("").trim();
            let size = u64::from_str_radix(size, 16)
                .map_err(|_| Error::Protocol(format!("bad chunk size {size:?}")))?;
            if size == 0 {
                // Trailers, until the empty line.
                while !self.line(cancel)?.is_empty() {}
                return Ok(());
            }
            self.exact(size, sink, cancel)?;
            self.line(cancel)?;
        }
    }
}

/// Writes all of `data`, the deadline and Cancel in force.
pub(crate) fn send_all(
    io: &mut dyn Io,
    data: &[u8],
    cancel: &CancelToken,
    stage: &'static str,
) -> Result<(), Error> {
    io.write_all(data)
        .and_then(|_| io.flush())
        .map_err(|e| io_error(e, cancel, stage))
}
