//! HTTP/2 (L-22): one request on its own connection, as the IDE sends
//! HTTP/1.1 (D9: blocking, one thread per request) — so the stream is
//! always 1 and the whole of RFC 9113 a client needs is small: the
//! preface and SETTINGS, the request's HEADERS (and CONTINUATION) and
//! DATA within the server's flow-control windows, and the response's
//! frames (PING answered, WINDOW_UPDATE sent as the body is read, push
//! refused). HPACK decoding comes from `loona-hpack`; the request's
//! headers go out as literals without indexing (no dynamic table to keep).
//!
//! Over TLS it is chosen by ALPN (`h2`); in clear text, by prior
//! knowledge (the preface right away) or by the HTTP/1.1 `Upgrade: h2c`
//! the request itself carries (the response then comes on stream 1).

use std::time::Instant;

use crate::body::Sink;
use crate::client::{CancelToken, Error};
use crate::wire::{send_all, Input, Io};

pub(crate) const PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";

const DATA: u8 = 0x0;
const HEADERS: u8 = 0x1;
const RST_STREAM: u8 = 0x3;
const SETTINGS: u8 = 0x4;
const PUSH_PROMISE: u8 = 0x5;
const PING: u8 = 0x6;
const GOAWAY: u8 = 0x7;
const WINDOW_UPDATE: u8 = 0x8;
const CONTINUATION: u8 = 0x9;

const END_STREAM: u8 = 0x1;
const ACK: u8 = 0x1;
const END_HEADERS: u8 = 0x4;
const PADDED: u8 = 0x8;
const PRIORITY: u8 = 0x20;

/// The receive window the IDE gives the stream and the connection.
const WINDOW: u32 = 16 << 20;
/// The frames the IDE accepts (the protocol's default).
const MAX_FRAME: usize = 16_384;
/// Headers larger than this fail, as in HTTP/1.1.
const MAX_HEADERS: usize = 256 * 1024;

/// A request in HTTP/2's terms.
pub(crate) struct Request<'a> {
    pub method: &'a str,
    pub scheme: &'a str,
    pub authority: &'a str,
    pub path: &'a str,
    /// Lower-case names, without the connection's own headers.
    pub headers: &'a [(String, String)],
    pub body: &'a [u8],
}

impl Request<'_> {
    /// What goes in the HEADERS frame: the pseudo-headers, then the rest.
    pub fn fields(&self) -> Vec<(String, String)> {
        let mut fields = vec![
            (":method".to_string(), self.method.to_string()),
            (":scheme".to_string(), self.scheme.to_string()),
            (":authority".to_string(), self.authority.to_string()),
            (":path".to_string(), self.path.to_string()),
        ];
        fields.extend(self.headers.iter().cloned());
        fields
    }
}

/// The response's head; its body went to the sink.
#[derive(Debug, Default)]
pub(crate) struct Answer {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub head_size: usize,
    /// Bytes of DATA (the body as it came, padding aside).
    pub wire_size: u64,
    /// When the response's first frame came.
    pub first_byte: Option<Instant>,
}

/// Headers an HTTP/2 request must not carry (RFC 9113 §8.2.2), and
/// `Host` (it is `:authority`).
pub(crate) fn allowed(name: &str, value: &str) -> bool {
    match name {
        "connection" | "keep-alive" | "proxy-connection" | "transfer-encoding" | "upgrade"
        | "host" | "http2-settings" => false,
        "te" => value.eq_ignore_ascii_case("trailers"),
        _ => true,
    }
}

/// The client's SETTINGS: no push, a large window. Also the
/// `HTTP2-Settings` of an upgrade.
pub(crate) fn settings_payload() -> Vec<u8> {
    let mut out = Vec::new();
    for (id, value) in [(0x2u16, 0u32), (0x4, WINDOW), (0x6, MAX_HEADERS as u32)] {
        out.extend_from_slice(&id.to_be_bytes());
        out.extend_from_slice(&value.to_be_bytes());
    }
    out
}

fn frame(kind: u8, flags: u8, stream: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(9 + payload.len());
    let len = payload.len() as u32;
    out.extend_from_slice(&len.to_be_bytes()[1..]);
    out.push(kind);
    out.push(flags);
    out.extend_from_slice(&(stream & 0x7fff_ffff).to_be_bytes());
    out.extend_from_slice(payload);
    out
}

/// An HPACK integer with an `prefix`-bit prefix, after `first`'s bits.
fn hpack_int(out: &mut Vec<u8>, first: u8, prefix: u8, mut value: usize) {
    let max = (1usize << prefix) - 1;
    if value < max {
        out.push(first | value as u8);
        return;
    }
    out.push(first | max as u8);
    value -= max;
    while value >= 128 {
        out.push((value % 128 + 128) as u8);
        value /= 128;
    }
    out.push(value as u8);
}

/// Header fields as HPACK literals without indexing, new names, no
/// Huffman coding (RFC 7541 §6.2.2).
pub(crate) fn encode_fields(fields: &[(String, String)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (name, value) in fields {
        out.push(0);
        hpack_int(&mut out, 0, 7, name.len());
        out.extend_from_slice(name.as_bytes());
        hpack_int(&mut out, 0, 7, value.len());
        out.extend_from_slice(value.as_bytes());
    }
    out
}

/// A header block cut into HEADERS and CONTINUATION frames.
pub(crate) fn header_frames(stream: u32, block: &[u8], end_stream: bool, max: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let chunks: Vec<&[u8]> = if block.is_empty() {
        vec![&[][..]]
    } else {
        block.chunks(max).collect()
    };
    for (i, chunk) in chunks.iter().enumerate() {
        let last = i + 1 == chunks.len();
        let mut flags = if last { END_HEADERS } else { 0 };
        let kind = if i == 0 {
            if end_stream {
                flags |= END_STREAM;
            }
            HEADERS
        } else {
            CONTINUATION
        };
        out.extend_from_slice(&frame(kind, flags, stream, chunk));
    }
    out
}

fn error_name(code: u32) -> String {
    let name = match code {
        0x0 => "NO_ERROR",
        0x1 => "PROTOCOL_ERROR",
        0x2 => "INTERNAL_ERROR",
        0x3 => "FLOW_CONTROL_ERROR",
        0x4 => "SETTINGS_TIMEOUT",
        0x5 => "STREAM_CLOSED",
        0x6 => "FRAME_SIZE_ERROR",
        0x7 => "REFUSED_STREAM",
        0x8 => "CANCEL",
        0x9 => "COMPRESSION_ERROR",
        0xa => "CONNECT_ERROR",
        0xb => "ENHANCE_YOUR_CALM",
        0xc => "INADEQUATE_SECURITY",
        0xd => "HTTP_1_1_REQUIRED",
        _ => return format!("error {code:#x}"),
    };
    name.to_string()
}

fn protocol(message: impl Into<String>) -> Error {
    Error::Protocol(format!("HTTP/2: {}", message.into()))
}

/// The connection's state for the one stream.
struct Conn<'a, 'b> {
    input: Input<&'a mut dyn Io>,
    decoder: loona_hpack::Decoder<'static>,
    cancel: &'b CancelToken,
    rearm: &'b dyn Fn(&'static str) -> Result<(), Error>,
    /// What the server lets the IDE send.
    conn_window: i64,
    stream_window: i64,
    peer_initial: i64,
    peer_max_frame: usize,
    /// DATA read and not yet given back by WINDOW_UPDATE.
    unacked_conn: u32,
    unacked_stream: u32,
    /// A header block waiting for its CONTINUATION frames.
    pending: Option<(Vec<u8>, bool, u32)>,
    answer: Answer,
    head: bool,
    done: bool,
    goaway: Option<u32>,
    head_only: bool,
}

impl Conn<'_, '_> {
    fn send(&mut self, bytes: &[u8]) -> Result<(), Error> {
        (self.rearm)("sending")?;
        send_all(self.input.inner, bytes, self.cancel, "sending")
    }

    fn read_frame(&mut self) -> Result<(u8, u8, u32, Vec<u8>), Error> {
        (self.rearm)(if self.head { "download" } else { "waiting" })?;
        let closed = |e: Error| match e {
            Error::Protocol(_) => protocol(if self.goaway.is_some() {
                "the server closed the connection (GOAWAY) before the response ended"
            } else {
                "the connection closed before the response ended"
            }),
            other => other,
        };
        let head = self.input.bytes(9, self.cancel).map_err(closed)?;
        let len = u32::from_be_bytes([0, head[0], head[1], head[2]]) as usize;
        if len > MAX_FRAME {
            return Err(protocol(format!(
                "a frame of {len} bytes (FRAME_SIZE_ERROR)"
            )));
        }
        let stream = u32::from_be_bytes([head[5], head[6], head[7], head[8]]) & 0x7fff_ffff;
        let payload = self.input.bytes(len, self.cancel).map_err(closed)?;
        Ok((head[3], head[4], stream, payload))
    }

    /// Strips the padding (and the priority) of DATA or HEADERS.
    fn unpad(flags: u8, payload: &[u8], priority: bool) -> Result<&[u8], Error> {
        let mut body = payload;
        let mut pad = 0usize;
        if flags & PADDED != 0 {
            let (&n, rest) = body
                .split_first()
                .ok_or_else(|| protocol("a padded frame without its length"))?;
            pad = n as usize;
            body = rest;
        }
        if priority && flags & PRIORITY != 0 {
            body = body
                .get(5..)
                .ok_or_else(|| protocol("a HEADERS frame too short for its priority"))?;
        }
        if pad > body.len() {
            return Err(protocol("more padding than frame (PROTOCOL_ERROR)"));
        }
        Ok(&body[..body.len() - pad])
    }

    fn header_block(&mut self, block: Vec<u8>, end_stream: bool, stream: u32) -> Result<(), Error> {
        if block.len() > MAX_HEADERS {
            return Err(Error::Protocol("headers too large".into()));
        }
        let fields = self
            .decoder
            .decode(&block)
            .map_err(|e| protocol(format!("bad header block (COMPRESSION_ERROR): {e}")))?;
        if stream != 1 {
            return Ok(());
        }
        let mut size = 0;
        let mut status = None;
        let mut headers = Vec::new();
        for (name, value) in fields {
            let name = String::from_utf8_lossy(&name).into_owned();
            let value = String::from_utf8_lossy(&value).into_owned();
            size += name.len() + value.len() + 4;
            if name == ":status" {
                status = value.parse::<u16>().ok();
            } else if !name.starts_with(':') {
                headers.push((name, value));
            }
        }
        if size > MAX_HEADERS {
            return Err(Error::Protocol("headers too large".into()));
        }
        if self.answer.first_byte.is_none() {
            self.answer.first_byte = Some(Instant::now());
        }
        if self.head {
            // Trailers.
            self.answer.headers.extend(headers);
        } else {
            let status = status.ok_or_else(|| protocol("a response without :status"))?;
            if (100..200).contains(&status) {
                // 100 Continue and other informational answers.
                return Ok(());
            }
            self.answer.status = status;
            self.answer.headers = headers;
            self.answer.head_size = size;
            self.head = true;
        }
        if end_stream {
            self.done = true;
        }
        Ok(())
    }

    /// Gives back what DATA took of the windows, half a window at a time.
    fn ack_data(&mut self, len: u32, stream: u32) -> Result<(), Error> {
        self.unacked_conn += len;
        if stream == 1 {
            self.unacked_stream += len;
        }
        let mut out = Vec::new();
        if self.unacked_conn >= WINDOW / 2 {
            out.extend_from_slice(&frame(
                WINDOW_UPDATE,
                0,
                0,
                &self.unacked_conn.to_be_bytes(),
            ));
            self.unacked_conn = 0;
        }
        if self.unacked_stream >= WINDOW / 2 && !self.done {
            out.extend_from_slice(&frame(
                WINDOW_UPDATE,
                0,
                1,
                &self.unacked_stream.to_be_bytes(),
            ));
            self.unacked_stream = 0;
        }
        if !out.is_empty() {
            self.send(&out)?;
        }
        Ok(())
    }

    /// Reads and handles one frame.
    fn step(&mut self, sink: &mut Sink) -> Result<(), Error> {
        let (kind, flags, stream, payload) = self.read_frame()?;
        if let Some((block, end, on)) = self.pending.take() {
            if kind != CONTINUATION || stream != on {
                return Err(protocol("a header block interrupted (PROTOCOL_ERROR)"));
            }
            let mut block = block;
            block.extend_from_slice(&payload);
            if flags & END_HEADERS != 0 {
                return self.header_block(block, end, stream);
            }
            if block.len() > MAX_HEADERS {
                return Err(Error::Protocol("headers too large".into()));
            }
            self.pending = Some((block, end, on));
            return Ok(());
        }
        match kind {
            DATA => {
                let data = Self::unpad(flags, &payload, false)?;
                if stream == 1 {
                    if !self.head {
                        return Err(protocol("DATA before the response's HEADERS"));
                    }
                    self.answer.wire_size += data.len() as u64;
                    if !self.head_only {
                        sink.write(data)?;
                    }
                    if flags & END_STREAM != 0 {
                        self.done = true;
                    }
                }
                self.ack_data(payload.len() as u32, stream)?;
            }
            HEADERS => {
                let block = Self::unpad(flags, &payload, true)?.to_vec();
                let end = flags & END_STREAM != 0;
                if flags & END_HEADERS != 0 {
                    self.header_block(block, end, stream)?;
                } else {
                    self.pending = Some((block, end, stream));
                }
            }
            CONTINUATION => return Err(protocol("CONTINUATION without HEADERS")),
            RST_STREAM if stream == 1 => {
                let code = payload
                    .get(..4)
                    .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
                    .unwrap_or(0);
                if code == 0 && self.head {
                    // The response is all there; the server stops the
                    // request's body.
                    self.done = true;
                } else {
                    return Err(protocol(format!(
                        "the server reset the request ({})",
                        error_name(code)
                    )));
                }
            }
            SETTINGS if stream == 0 && flags & ACK == 0 => {
                for entry in payload.as_chunks::<6>().0 {
                    let id = u16::from_be_bytes([entry[0], entry[1]]);
                    let value = u32::from_be_bytes([entry[2], entry[3], entry[4], entry[5]]);
                    match id {
                        0x4 => {
                            if value > 0x7fff_ffff {
                                return Err(protocol("a window over 2^31-1 (FLOW_CONTROL_ERROR)"));
                            }
                            self.stream_window += i64::from(value) - self.peer_initial;
                            self.peer_initial = i64::from(value);
                        }
                        0x5 => {
                            self.peer_max_frame = (value as usize).clamp(MAX_FRAME, 16_777_215);
                        }
                        _ => {}
                    }
                }
                self.send(&frame(SETTINGS, ACK, 0, &[]))?;
            }
            PING if stream == 0 && flags & ACK == 0 => {
                self.send(&frame(PING, ACK, 0, &payload))?;
            }
            WINDOW_UPDATE => {
                let inc = payload
                    .get(..4)
                    .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) & 0x7fff_ffff)
                    .unwrap_or(0);
                match stream {
                    0 => self.conn_window += i64::from(inc),
                    1 => self.stream_window += i64::from(inc),
                    _ => {}
                }
            }
            GOAWAY => {
                let last = payload
                    .get(..4)
                    .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) & 0x7fff_ffff)
                    .unwrap_or(0);
                let code = payload
                    .get(4..8)
                    .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
                    .unwrap_or(0);
                if last < 1 {
                    return Err(protocol(format!(
                        "the server refused the request (GOAWAY, {})",
                        error_name(code)
                    )));
                }
                if code != 0 && !self.done {
                    return Err(protocol(format!(
                        "the server closed the connection ({})",
                        error_name(code)
                    )));
                }
                self.goaway = Some(code);
            }
            PUSH_PROMISE => return Err(protocol("the server pushed a stream though push is off")),
            // PRIORITY, unknown frames, and the rest for other streams.
            _ => {}
        }
        Ok(())
    }
}

/// Sends `request` on a new HTTP/2 connection (or, `upgraded`, on one
/// whose stream 1 is the HTTP/1.1 request that asked for `h2c`) and reads
/// the response, its body into `sink`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn exchange(
    io: &mut dyn Io,
    request: &Request,
    upgraded: bool,
    head_only: bool,
    sink: &mut Sink,
    cancel: &CancelToken,
    rearm: &dyn Fn(&'static str) -> Result<(), Error>,
    sent: &mut Option<Instant>,
) -> Result<Answer, Error> {
    let mut conn = Conn {
        input: Input::new(io),
        decoder: loona_hpack::Decoder::new(),
        cancel,
        rearm,
        conn_window: 65_535,
        stream_window: 65_535,
        peer_initial: 65_535,
        peer_max_frame: MAX_FRAME,
        unacked_conn: 0,
        unacked_stream: 0,
        pending: None,
        answer: Answer::default(),
        head: false,
        done: false,
        goaway: None,
        head_only,
    };
    let mut out = PREFACE.to_vec();
    out.extend_from_slice(&frame(SETTINGS, 0, 0, &settings_payload()));
    out.extend_from_slice(&frame(
        WINDOW_UPDATE,
        0,
        0,
        &(WINDOW - 65_535).to_be_bytes(),
    ));
    let body = request.body;
    if !upgraded {
        let block = encode_fields(&request.fields());
        out.extend_from_slice(&header_frames(1, &block, body.is_empty(), MAX_FRAME));
    }
    conn.send(&out)?;
    // The body, as the server's windows allow; its frames are read
    // meanwhile (its SETTINGS, WINDOW_UPDATE, an early answer).
    let mut offset = 0;
    while !upgraded && offset < body.len() && !conn.done {
        let room = conn
            .conn_window
            .min(conn.stream_window)
            .min(conn.peer_max_frame as i64)
            .min((body.len() - offset) as i64);
        if room <= 0 {
            conn.step(sink)?;
            continue;
        }
        let end = offset + room as usize;
        let flags = if end == body.len() { END_STREAM } else { 0 };
        conn.send(&frame(DATA, flags, 1, &body[offset..end]))?;
        conn.conn_window -= room;
        conn.stream_window -= room;
        offset = end;
    }
    *sent = Some(Instant::now());
    while !conn.done {
        conn.step(sink)?;
    }
    // Politely: no more streams on this connection.
    let mut bye = 0u32.to_be_bytes().to_vec();
    bye.extend_from_slice(&0u32.to_be_bytes());
    let _ = send_all(
        conn.input.inner,
        &frame(GOAWAY, 0, 0, &bye),
        cancel,
        "sending",
    );
    if !conn.head {
        return Err(protocol("the stream ended without a response"));
    }
    Ok(conn.answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hpack_literals_decode_back() {
        let fields = vec![
            (":method".to_string(), "GET".to_string()),
            (":path".to_string(), "/a?b=1".to_string()),
            ("x-long".to_string(), "v".repeat(300)),
        ];
        let block = encode_fields(&fields);
        let decoded = loona_hpack::Decoder::new().decode(&block).unwrap();
        let decoded: Vec<(String, String)> = decoded
            .into_iter()
            .map(|(n, v)| (String::from_utf8(n).unwrap(), String::from_utf8(v).unwrap()))
            .collect();
        assert_eq!(decoded, fields);
    }

    #[test]
    fn a_large_block_goes_in_continuations() {
        let block = vec![0u8; 40_000];
        let frames = header_frames(1, &block, true, MAX_FRAME);
        // HEADERS (no END_HEADERS, END_STREAM), CONTINUATION, CONTINUATION (END_HEADERS).
        assert_eq!(frames[3], HEADERS);
        assert_eq!(frames[4], END_STREAM);
        let second = 9 + MAX_FRAME;
        assert_eq!(frames[second + 3], CONTINUATION);
        assert_eq!(frames[second + 4], 0);
        let third = second + 9 + MAX_FRAME;
        assert_eq!(frames[third + 3], CONTINUATION);
        assert_eq!(frames[third + 4], END_HEADERS);
        assert_eq!(frames.len(), 3 * 9 + 40_000);
    }
}
