//! The text encoding of a file on disk.
//!
//! A file opens in the encoding it was written in and saves back in that
//! same encoding, so an unedited line keeps its bytes: nothing is converted
//! unless the user asks for it (Phase 31.5, P-20).
//!
//! Detection is simple on purpose, so it is predictable:
//! 1. a byte order mark wins (UTF-8, UTF-16LE, UTF-16BE);
//! 2. otherwise, valid UTF-8 is UTF-8;
//! 3. otherwise, a NUL byte near the start means a binary file, which does
//!    not open;
//! 4. otherwise, the file is windows-1252, the superset of ISO-8859-1 that
//!    legacy PHP projects use. It reads every byte as a character of its
//!    own, so any file reads and saves back unchanged even when the guess is
//!    wrong; the user then reopens it in the right encoding.
//!
//! The conversions themselves come from `encoding_rs` (the WHATWG encodings
//! that browsers use).

use std::fs;
use std::io;
use std::path::Path;

use encoding_rs::{EncoderResult, UTF_16BE, UTF_16LE, UTF_8, WINDOWS_1252};

/// How much of the start of a file is searched for NUL bytes (as Git does).
const BINARY_SNIFF: usize = 8000;

/// How the text of a file is stored on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Encoding {
    charset: &'static encoding_rs::Encoding,
    /// The file starts with a byte order mark (UTF-8 and UTF-16 only).
    bom: bool,
}

impl Default for Encoding {
    fn default() -> Self {
        Encoding::utf8()
    }
}

impl Encoding {
    /// UTF-8 without a byte order mark: new files and every valid UTF-8 file.
    pub fn utf8() -> Self {
        Encoding::plain(UTF_8)
    }

    /// What a file that is neither UTF-8 nor binary is read as.
    pub fn fallback() -> Self {
        Encoding::plain(WINDOWS_1252)
    }

    fn plain(charset: &'static encoding_rs::Encoding) -> Self {
        Encoding {
            charset,
            bom: false,
        }
    }

    /// The encodings offered to reopen or convert a file, in menu order.
    pub fn choices() -> Vec<Encoding> {
        use encoding_rs::{
            BIG5, EUC_JP, EUC_KR, GB18030, ISO_8859_15, ISO_8859_2, KOI8_R, SHIFT_JIS,
            WINDOWS_1250, WINDOWS_1251,
        };
        let with_bom = |charset| Encoding { charset, bom: true };
        vec![
            Encoding::plain(UTF_8),
            with_bom(UTF_8),
            with_bom(UTF_16LE),
            with_bom(UTF_16BE),
            Encoding::plain(WINDOWS_1252),
            Encoding::plain(ISO_8859_15),
            Encoding::plain(WINDOWS_1250),
            Encoding::plain(ISO_8859_2),
            Encoding::plain(WINDOWS_1251),
            Encoding::plain(KOI8_R),
            Encoding::plain(SHIFT_JIS),
            Encoding::plain(EUC_JP),
            Encoding::plain(GB18030),
            Encoding::plain(BIG5),
            Encoding::plain(EUC_KR),
        ]
    }

    /// Short name for the status bar ("UTF-8", "UTF-8 with BOM", "windows-1252").
    pub fn label(self) -> &'static str {
        match self.charset.name() {
            "UTF-8" if self.bom => "UTF-8 with BOM",
            "gb18030" => "GB18030",
            name => name,
        }
    }

    /// Name with the languages it is for, for menus.
    pub fn description(self) -> String {
        let region = match self.label() {
            "windows-1252" => "Western, ISO-8859-1",
            "ISO-8859-15" => "Western with the euro sign",
            "windows-1250" | "ISO-8859-2" => "Central European",
            "windows-1251" | "KOI8-R" => "Cyrillic",
            "Shift_JIS" | "EUC-JP" => "Japanese",
            "GB18030" => "Chinese, Simplified",
            "Big5" => "Chinese, Traditional",
            "EUC-KR" => "Korean",
            _ => return self.label().to_string(),
        };
        format!("{} - {region}", self.label())
    }

    /// The same menu choice: the charset, and for UTF-8 also the byte order mark.
    pub fn matches(self, other: Encoding) -> bool {
        self.charset == other.charset && (self.charset != UTF_8 || self.bom == other.bom)
    }

    pub fn is_utf8(self) -> bool {
        self.charset == UTF_8
    }

    fn is_utf16(self) -> bool {
        self.charset == UTF_16LE || self.charset == UTF_16BE
    }

    /// One byte per ASCII character, like windows-1252 or Shift_JIS.
    fn is_legacy(self) -> bool {
        !self.is_utf8() && !self.is_utf16()
    }

    fn bom_bytes(self) -> &'static [u8] {
        match self.charset.name() {
            "UTF-8" => b"\xEF\xBB\xBF",
            "UTF-16LE" => b"\xFF\xFE",
            "UTF-16BE" => b"\xFE\xFF",
            _ => b"",
        }
    }

    /// Reads `bytes` as this encoding. The encoding returned says whether
    /// the bytes start with a byte order mark. Fails when the bytes are not
    /// valid in this encoding, or would not save back to the same bytes —
    /// opening must never be the first step of losing data.
    pub fn decode(self, bytes: &[u8]) -> io::Result<(String, Encoding)> {
        let bom = !self.bom_bytes().is_empty() && bytes.starts_with(self.bom_bytes());
        let found = Encoding {
            charset: self.charset,
            bom,
        };
        let body = &bytes[if bom { self.bom_bytes().len() } else { 0 }..];
        let text = self
            .charset
            .decode_without_bom_handling_and_without_replacement(body)
            .ok_or_else(|| invalid(format!("the file is not valid {}", self.label())))?
            .into_owned();
        if found.is_legacy() && found.encode(&text).ok().as_deref() != Some(body) {
            return Err(invalid(format!(
                "{} would not save the file back unchanged",
                self.label()
            )));
        }
        Ok((text, found))
    }

    /// The bytes of `text` in this encoding, byte order mark included.
    /// Fails on the first character this encoding cannot store, naming it
    /// and its line: saving must never drop or replace a character.
    pub fn encode(self, text: &str) -> io::Result<Vec<u8>> {
        let mut bytes = if self.bom {
            self.bom_bytes().to_vec()
        } else {
            Vec::new()
        };
        if self.is_utf8() {
            bytes.extend_from_slice(text.as_bytes());
        } else if self.charset == UTF_16LE {
            bytes.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        } else if self.charset == UTF_16BE {
            bytes.extend(text.encode_utf16().flat_map(u16::to_be_bytes));
        } else {
            self.encode_legacy(text, &mut bytes)?;
        }
        Ok(bytes)
    }

    fn encode_legacy(self, text: &str, bytes: &mut Vec<u8>) -> io::Result<()> {
        let mut encoder = self.charset.new_encoder();
        let room = encoder
            .max_buffer_length_from_utf8_without_replacement(text.len())
            .ok_or_else(|| invalid("the file is too large".to_string()))?;
        bytes.reserve(room);
        let (result, read) = encoder.encode_from_utf8_to_vec_without_replacement(text, bytes, true);
        match result {
            EncoderResult::InputEmpty => Ok(()),
            EncoderResult::Unmappable(c) => {
                let line = 1 + text.as_bytes()[..read]
                    .iter()
                    .filter(|b| **b == b'\n')
                    .count();
                Err(invalid(format!(
                    "{} cannot store \u{201c}{c}\u{201d} (line {line}): convert the file to UTF-8 in the status bar",
                    self.label()
                )))
            }
            // Cannot happen: the buffer was sized for the worst case.
            EncoderResult::OutputFull => Err(invalid("the file is too large".to_string())),
        }
    }
}

/// Reads `bytes` in the encoding they appear to be in (see the module docs).
pub fn detect(bytes: &[u8]) -> io::Result<(String, Encoding)> {
    if let Some((charset, _)) = encoding_rs::Encoding::for_bom(bytes) {
        let marked = Encoding { charset, bom: true };
        if let Ok(found) = marked.decode(bytes) {
            return Ok(found);
        }
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        return Ok((text.to_owned(), Encoding::utf8()));
    }
    if bytes.iter().take(BINARY_SNIFF).any(|b| *b == 0) {
        return Err(invalid("binary file".to_string()));
    }
    Encoding::fallback().decode(bytes)
}

/// Like [`detect`], for a file read before as `previous` that changed on
/// disk: when detection can only guess, `previous` stays if the bytes are
/// valid in it. An encoding the user picked survives a `git checkout`, and a
/// windows-1252 file that lost its last accent does not turn into UTF-8.
pub fn redetect(bytes: &[u8], previous: Encoding) -> io::Result<(String, Encoding)> {
    let detected = detect(bytes);
    let keep = if previous.is_utf16() {
        // Without a byte order mark, UTF-16 looks binary, or like UTF-8
        // full of NUL characters.
        detected
            .as_ref()
            .map_or(true, |(text, found)| !found.bom && text.contains('\0'))
    } else {
        matches!(&detected, Ok((text, found))
            if (*found == Encoding::fallback() && previous.is_legacy())
                || (!found.bom && text.is_ascii()))
    };
    if keep {
        if let Ok(found) = previous.decode(bytes) {
            return Ok(found);
        }
    }
    detected
}

/// Reads a file in the encoding it appears to be in.
pub fn read(path: &Path) -> io::Result<(String, Encoding)> {
    detect(&fs::read(path)?)
}

/// Saves `text` in `encoding`, atomically (see [`crate::fsutil::write_atomic`]).
/// Nothing is written when the encoding cannot store the text.
pub fn write(path: &Path, text: &str, encoding: Encoding) -> io::Result<()> {
    crate::fsutil::write_atomic(path, &encoding.encode(text)?)
}

fn invalid(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests;
