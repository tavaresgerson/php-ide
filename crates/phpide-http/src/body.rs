//! Response bodies (L-26): kept in memory up to a size, and beyond it in
//! a temporary file, so a body of any size is read (and still cancelled
//! at once) instead of failing. gzip and deflate are undone after the
//! download, from memory or from the file, into another body of the same
//! kind.

use std::fs::File;
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Arc;

use crate::client::{CancelToken, Error};

/// A body in a temporary file, deleted when the last response holding it
/// goes.
pub struct TempBody {
    path: tempfile::TempPath,
    len: u64,
}

impl TempBody {
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Its size in bytes.
    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn open(&self) -> io::Result<File> {
        File::open(&self.path)
    }

    /// Up to `len` bytes from `offset`.
    pub fn read_range(&self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        let mut file = self.open()?;
        file.seek(SeekFrom::Start(offset))?;
        let mut out = Vec::with_capacity(len.min(64 << 20));
        file.take(len as u64).read_to_end(&mut out)?;
        Ok(out)
    }

    /// Copies the whole body to `to`.
    pub fn copy_to(&self, to: &Path) -> io::Result<u64> {
        std::fs::copy(&self.path, to)
    }
}

impl std::fmt::Debug for TempBody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TempBody")
            .field("path", &self.path.to_path_buf())
            .field("len", &self.len)
            .finish()
    }
}

impl PartialEq for TempBody {
    fn eq(&self, other: &Self) -> bool {
        *self.path == *other.path
    }
}

impl TempBody {
    /// A temporary body written by `write` (for what is made from a body,
    /// such as its pretty-printed form).
    pub fn create(
        write: impl FnOnce(&mut dyn Write) -> io::Result<bool>,
    ) -> io::Result<Option<Arc<TempBody>>> {
        let file = tempfile::Builder::new()
            .prefix("phpide-http-body-")
            .tempfile()?;
        let (file, path) = file.into_parts();
        let mut writer = BufWriter::with_capacity(256 << 10, file);
        if !write(&mut writer)? {
            return Ok(None);
        }
        writer.flush()?;
        let len = std::fs::metadata(&path)?.len();
        Ok(Some(Arc::new(TempBody { path, len })))
    }
}

/// A JSON body in a file, indented into another (L-26): `None` when it is
/// not JSON (or `stop` says to give up).
pub fn reindent_file(
    body: &TempBody,
    stop: &dyn Fn() -> bool,
) -> io::Result<Option<Arc<TempBody>>> {
    let mut input = io::BufReader::with_capacity(1 << 20, body.open()?);
    TempBody::create(|out| {
        let mut r = crate::json::Reindenter::new();
        let mut buf = vec![0u8; 1 << 20];
        let mut pretty = Vec::with_capacity(2 << 20);
        loop {
            if stop() {
                return Ok(false);
            }
            let n = input.read(&mut buf)?;
            if n == 0 {
                break;
            }
            pretty.clear();
            if !r.push(&buf[..n], &mut pretty) {
                return Ok(false);
            }
            out.write_all(&pretty)?;
        }
        pretty.clear();
        let ok = r.finish(&mut pretty);
        out.write_all(&pretty)?;
        Ok(ok)
    })
}

/// Where `needle` (ASCII, any case) is in a body's file: byte offsets, at
/// most `limit` of them (`stop` gives up).
pub fn find_in_file(
    body: &TempBody,
    needle: &str,
    limit: usize,
    stop: &dyn Fn() -> bool,
) -> io::Result<Vec<usize>> {
    let needle = needle.to_ascii_lowercase().into_bytes();
    let mut found = Vec::new();
    if needle.is_empty() {
        return Ok(found);
    }
    let mut file = body.open()?;
    let chunk = 4 << 20;
    let mut buf: Vec<u8> = Vec::with_capacity(chunk + needle.len());
    // Where `buf[0]` is in the file.
    let mut base = 0usize;
    let mut piece = vec![0u8; chunk];
    loop {
        if stop() {
            break;
        }
        let n = file.read(&mut piece)?;
        if n == 0 {
            break;
        }
        buf.extend(piece[..n].iter().map(u8::to_ascii_lowercase));
        let mut i = 0;
        while i + needle.len() <= buf.len() {
            if buf[i..i + needle.len()] == needle[..] {
                found.push(base + i);
                if found.len() >= limit {
                    return Ok(found);
                }
            }
            i += 1;
        }
        // Keep the end that may start a match across the pieces.
        let keep = (needle.len() - 1).min(buf.len());
        let drop = buf.len() - keep;
        buf.drain(..drop);
        base += drop;
    }
    Ok(found)
}

/// A body as it was read: `head` holds all of it, or (when it went to a
/// file) its first bytes.
#[derive(Debug, Default)]
pub(crate) struct Stored {
    pub head: Vec<u8>,
    pub file: Option<Arc<TempBody>>,
}

/// Where a body goes while it is read.
pub(crate) struct Sink {
    memory: Vec<u8>,
    /// Bytes kept in memory; beyond them the body goes to a file.
    spill_after: Option<usize>,
    /// The largest body accepted (`None`: any).
    max: Option<u64>,
    file: Option<(BufWriter<File>, tempfile::TempPath)>,
    len: u64,
}

impl Sink {
    pub fn new(spill_after: Option<usize>, max: Option<u64>) -> Sink {
        Sink {
            memory: Vec::new(),
            spill_after,
            max,
            file: None,
            len: 0,
        }
    }

    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn write(&mut self, data: &[u8]) -> Result<(), Error> {
        if data.is_empty() {
            return Ok(());
        }
        let len = self.len + data.len() as u64;
        if let Some(max) = self.max {
            if len > max {
                return Err(Error::TooLarge(max as usize));
            }
        }
        self.len = len;
        if let Some((file, _)) = &mut self.file {
            return file.write_all(data).map_err(file_error);
        }
        match self.spill_after {
            Some(limit) if self.memory.len() + data.len() > limit => {
                // The head stays in memory (what the views and scripts
                // read first); the whole body goes to the file.
                let file = tempfile::Builder::new()
                    .prefix("phpide-http-body-")
                    .tempfile()
                    .map_err(file_error)?;
                let (file, path) = file.into_parts();
                let mut file = BufWriter::with_capacity(256 << 10, file);
                file.write_all(&self.memory).map_err(file_error)?;
                file.write_all(data).map_err(file_error)?;
                let room = limit.saturating_sub(self.memory.len()).min(data.len());
                self.memory.extend_from_slice(&data[..room]);
                self.file = Some((file, path));
            }
            _ => self.memory.extend_from_slice(data),
        }
        Ok(())
    }

    pub fn finish(self) -> Result<Stored, Error> {
        let file = match self.file {
            Some((mut writer, path)) => {
                writer.flush().map_err(file_error)?;
                Some(Arc::new(TempBody {
                    path,
                    len: self.len,
                }))
            }
            None => None,
        };
        Ok(Stored {
            head: self.memory,
            file,
        })
    }
}

fn file_error(e: io::Error) -> Error {
    Error::Io(format!("writing the body to a temporary file: {e}"))
}

impl Stored {
    fn reader(&self) -> io::Result<Box<dyn Read + '_>> {
        Ok(match &self.file {
            Some(file) => Box::new(io::BufReader::with_capacity(256 << 10, file.open()?)),
            None => Box::new(self.head.as_slice()),
        })
    }
}

/// Decoded bodies may always reach this size, whatever their ratio.
pub const EXPANSION_FLOOR: u64 = 256 << 20;

/// How far a decoded (gzip, deflate) body may grow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct DecodeLimit {
    /// The largest decoded body (the request's `max_body`): beyond it,
    /// [`Error::TooLarge`].
    pub max: Option<u64>,
    /// At most this many times the bytes on the wire (but always
    /// `floor`): beyond it the body is taken for a compression bomb.
    pub expansion: Option<u64>,
    pub floor: u64,
}

fn human(bytes: u64) -> String {
    if bytes >= 1 << 20 {
        format!("{} MiB", bytes >> 20)
    } else {
        format!("{} KiB", bytes.div_ceil(1024))
    }
}

/// `raw` with its `Content-Encoding` (gzip, deflate) undone, into a body
/// kept as `raw` was; anything else, or a broken stream, as it came. The
/// decoded body keeps to `limit` (a small compressed body must not fill
/// the memory or the disk).
pub(crate) fn decode(
    raw: Stored,
    encoding: &str,
    spill_after: Option<usize>,
    limit: DecodeLimit,
    cancel: &CancelToken,
) -> Result<Stored, Error> {
    let wire = match &raw.file {
        Some(file) => file.len(),
        None => raw.head.len() as u64,
    };
    let allowed = limit
        .expansion
        .map(|ratio| wire.saturating_mul(ratio).max(limit.floor));
    #[derive(Clone, Copy)]
    enum Kind {
        Gzip,
        Zlib,
        Deflate,
    }
    fn wrap<'a>(kind: Kind, r: Box<dyn Read + 'a>) -> Box<dyn Read + 'a> {
        match kind {
            Kind::Gzip => Box::new(flate2::read::MultiGzDecoder::new(r)),
            Kind::Zlib => Box::new(flate2::read::ZlibDecoder::new(r)),
            Kind::Deflate => Box::new(flate2::read::DeflateDecoder::new(r)),
        }
    }
    let encoding = encoding.trim().to_ascii_lowercase();
    // deflate is zlib by the RFC, raw deflate by some servers.
    let attempts: &[Kind] = match encoding.as_str() {
        "gzip" | "x-gzip" => &[Kind::Gzip],
        "deflate" => &[Kind::Zlib, Kind::Deflate],
        _ => &[],
    };
    for &attempt in attempts {
        let Ok(reader) = raw.reader() else { break };
        let mut decoder = wrap(attempt, reader);
        // Past memory the decoded body goes to a file too; it keeps to
        // the request's limit and to its expansion ratio.
        let mut out = Sink::new(spill_after, limit.max);
        let mut buf = vec![0u8; 64 << 10];
        let ok = loop {
            if cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            match decoder.read(&mut buf) {
                Ok(0) => break true,
                Ok(n) => {
                    out.write(&buf[..n])?;
                    if let (Some(allowed), Some(ratio)) = (allowed, limit.expansion) {
                        if out.len() > allowed {
                            return Err(Error::Protocol(format!(
                                "the {encoding} body decodes to more than {} ({ratio} times \
                                 its {} on the wire): stopped, as a compression bomb would be",
                                human(allowed),
                                human(wire)
                            )));
                        }
                    }
                }
                Err(_) => break false,
            }
        };
        if ok {
            return out.finish();
        }
    }
    Ok(raw)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn small_bodies_stay_in_memory_and_large_ones_go_to_a_file() {
        let mut sink = Sink::new(Some(10), None);
        sink.write(b"hello").unwrap();
        let stored = sink.finish().unwrap();
        assert_eq!(stored.head, b"hello");
        assert!(stored.file.is_none());

        let mut sink = Sink::new(Some(10), None);
        for _ in 0..5 {
            sink.write(b"0123456").unwrap();
        }
        let stored = sink.finish().unwrap();
        assert_eq!(stored.head, b"0123456012");
        let file = stored.file.clone().unwrap();
        assert_eq!(file.len(), 35);
        assert_eq!(
            std::fs::read(file.path()).unwrap(),
            b"01234560123456012345601234560123456"
        );
        assert_eq!(file.read_range(7, 3).unwrap(), b"012");
        let path = file.path().to_path_buf();
        drop(stored);
        drop(file);
        assert!(!path.exists(), "the temporary file goes with the body");
    }

    #[test]
    fn a_limit_still_stops_a_body_when_one_is_set() {
        let mut sink = Sink::new(None, Some(4));
        sink.write(b"1234").unwrap();
        assert_eq!(sink.write(b"5"), Err(Error::TooLarge(4)));
    }

    #[test]
    fn gzip_is_undone_from_memory_or_from_the_file() {
        let text: Vec<u8> = (0..200_000u32)
            .flat_map(|i| format!("line {i}\n").into_bytes())
            .collect();
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(&text).unwrap();
        let compressed = gz.finish().unwrap();
        for spill in [None, Some(1000)] {
            let mut sink = Sink::new(spill, None);
            for chunk in compressed.chunks(4096) {
                sink.write(chunk).unwrap();
            }
            let raw = sink.finish().unwrap();
            let decoded = decode(
                raw,
                "gzip",
                spill,
                DecodeLimit::default(),
                &CancelToken::new(),
            )
            .unwrap();
            let all = match &decoded.file {
                Some(f) => std::fs::read(f.path()).unwrap(),
                None => decoded.head.clone(),
            };
            assert_eq!(all, text);
        }
        // Not really gzip: kept as it came.
        let mut sink = Sink::new(None, None);
        sink.write(b"plain").unwrap();
        let kept = decode(
            sink.finish().unwrap(),
            "gzip",
            None,
            DecodeLimit::default(),
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(kept.head, b"plain");
    }

    /// Some 64 KiB of gzip that decode to 64 MiB of zeros.
    pub(crate) fn bomb() -> Vec<u8> {
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let zeros = vec![0u8; 1 << 20];
        for _ in 0..64 {
            gz.write_all(&zeros).unwrap();
        }
        gz.finish().unwrap()
    }

    #[test]
    fn a_decoded_body_keeps_to_the_limit_and_the_ratio() {
        let bomb = bomb();
        assert!(bomb.len() < 1 << 20, "{}", bomb.len());
        let raw = || {
            let mut sink = Sink::new(None, None);
            sink.write(&bomb).unwrap();
            sink.finish().unwrap()
        };
        // The request's limit holds for what is decoded too.
        let limited = decode(
            raw(),
            "gzip",
            None,
            DecodeLimit {
                max: Some(4 << 20),
                ..DecodeLimit::default()
            },
            &CancelToken::new(),
        );
        assert_eq!(limited.err(), Some(Error::TooLarge(4 << 20)));
        // Without one (a body that may go to a file), the ratio stops it
        // past the floor.
        let bombed = decode(
            raw(),
            "gzip",
            Some(1 << 20),
            DecodeLimit {
                max: None,
                expansion: Some(100),
                floor: 1 << 20,
            },
            &CancelToken::new(),
        );
        match bombed {
            Err(Error::Protocol(e)) => assert!(e.contains("compression bomb"), "{e}"),
            other => panic!("{other:?}"),
        }
        // A body that compresses well but within the ratio decodes.
        let text: Vec<u8> = (0..300_000u32)
            .flat_map(|i| format!("{{\"id\":{i}}},").into_bytes())
            .collect();
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
        gz.write_all(&text).unwrap();
        let mut sink = Sink::new(None, None);
        sink.write(&gz.finish().unwrap()).unwrap();
        let ok = decode(
            sink.finish().unwrap(),
            "gzip",
            None,
            DecodeLimit {
                max: Some(512 << 20),
                expansion: Some(100),
                floor: EXPANSION_FLOOR,
            },
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(ok.head, text);
    }

    fn file_of(bytes: &[u8], spill: usize) -> Arc<TempBody> {
        let mut sink = Sink::new(Some(spill), None);
        for chunk in bytes.chunks(7) {
            sink.write(chunk).unwrap();
        }
        sink.finish().unwrap().file.unwrap()
    }

    #[test]
    fn a_json_file_is_indented_into_another_and_searched() {
        let json = format!(
            "[{}]",
            (0..20_000)
                .map(|i| format!(r#"{{"id":{i},"tags":[],"name":"Item-{i}"}}"#))
                .collect::<Vec<_>>()
                .join(",")
        );
        let file = file_of(json.as_bytes(), 1000);
        let pretty = reindent_file(&file, &|| false).unwrap().unwrap();
        let text = std::fs::read_to_string(pretty.path()).unwrap();
        assert_eq!(Some(text.clone()), crate::json::pretty_text(&json));
        assert_eq!(pretty.len(), text.len() as u64);
        // Not JSON: no file.
        let plain = file_of(b"hello, world, not json at all", 4);
        assert!(reindent_file(&plain, &|| false).unwrap().is_none());
        // Found across the reads' edges, any case; the limit holds.
        let found = find_in_file(&file, "item-19999", 100, &|| false).unwrap();
        assert_eq!(found, vec![json.find("Item-19999").unwrap()]);
        assert_eq!(
            find_in_file(&file, "\"tags\"", 5, &|| false).unwrap().len(),
            5
        );
        assert_eq!(
            find_in_file(&file, "\"tags\"", usize::MAX, &|| false)
                .unwrap()
                .len(),
            20_000
        );
    }
}
