//! The fuzz targets on generated inputs, with the stable toolchain: real
//! samples, those samples with bytes changed, and random bytes. The night
//! job in `fuzz/` goes much further; this keeps the targets honest in the
//! normal test run, and keeps what the fuzzer found fixed.

/// Inputs per target: samples mutated plus random bytes
/// (`PHPIDE_FUZZ_CASES` runs more, and `PHPIDE_FUZZ_SEED` others).
fn cases() -> usize {
    std::env::var("PHPIDE_FUZZ_CASES")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(3000)
}

fn seed() -> u64 {
    std::env::var("PHPIDE_FUZZ_SEED")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(0x9e37_79b9_7f4a_7c15)
}

/// A small, fixed random source (xorshift64*), so a failure repeats.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

/// Every sample as it is, then [`cases`] inputs: a sample with a few bytes
/// changed, cut or repeated, or random bytes.
fn run(target: fn(&[u8]), samples: &[&[u8]]) {
    let mut random = Random(seed() | 1);
    for sample in samples {
        target(sample);
    }
    for case in 0..cases() {
        let mut input = if case % 4 == 3 || samples.is_empty() {
            (0..random.below(256))
                .map(|_| random.next() as u8)
                .collect()
        } else {
            samples[random.below(samples.len())].to_vec()
        };
        for _ in 0..random.below(4) {
            if input.is_empty() {
                break;
            }
            let at = random.below(input.len());
            match random.below(4) {
                0 => input[at] = random.next() as u8,
                1 => input.truncate(at),
                2 => {
                    let tail = input[at..].to_vec();
                    input.extend(tail);
                }
                _ => input.insert(at, [0, b'\n', b'\r', 0xff][random.below(4)]),
            }
        }
        target(&input);
    }
}

#[test]
fn file_bytes() {
    run(
        phpide_fuzz::file_bytes,
        &[
            b"<?php\necho 'ol\xe1';\r\n",
            "<?php echo 'olá 😀';\n".as_bytes(),
            b"\xef\xbb\xbf<?php\n",
            b"\xff\xfe<\0?\0p\0h\0p\0",
            b"\xfe\xff\0<\0?",
            b"\x89PNG\r\n\x1a\n\0\0",
        ],
    );
}

#[test]
fn change_sets() {
    run(
        phpide_fuzz::change_sets,
        &[
            b"\x10<?php\necho 'x';\n\x01\x02\x03\x05\x00\x07",
            "\x08olá 😀\r\nab\x02\x01\x05\x00\x00\x06\x09\x02\x04".as_bytes(),
        ],
    );
}

#[test]
fn lsp_stream() {
    let frame = |body: &str| format!("Content-Length: {}\r\n\r\n{body}", body.len());
    let samples = [
        frame(
            r#"{"jsonrpc":"2.0","id":1,"result":[{"uri":"file:///p/a.php","range":{"start":{"line":1,"character":2},"end":{"line":1,"character":5}}}]}"#,
        ),
        frame(
            r#"{"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":"file:///p/a.php","diagnostics":[{"range":{"start":{"line":0,"character":0},"end":{"line":0,"character":5}},"severity":1,"message":"x"}]}}"#,
        ),
        frame(
            r#"{"jsonrpc":"2.0","id":2,"result":{"isIncomplete":false,"items":[{"label":"foo","kind":2,"textEdit":{"range":{"start":{"line":1,"character":0},"end":{"line":1,"character":1}},"newText":"foo()"}}]}}"#,
        ),
        frame(
            r#"{"jsonrpc":"2.0","id":3,"result":{"changes":{"file:///p/a.php":[{"range":{"start":{"line":9,"character":99},"end":{"line":0,"character":0}},"newText":"x"}]}},"position":{"line":99,"character":99}}"#,
        ),
        // A length far beyond what follows, and one no memory holds.
        "Content-Length: 99999999999999\r\n\r\n{}".to_string(),
        "Content-Length: 18446744073709551615\r\n\r\n".to_string(),
    ];
    let samples: Vec<&[u8]> = samples.iter().map(|s| s.as_bytes()).collect();
    run(phpide_fuzz::lsp_stream, &samples);
}

#[test]
fn dbgp_stream() {
    run(
        phpide_fuzz::dbgp_stream,
        &[
            b"204\0<init xmlns=\"urn:debugger_protocol_v1\" fileuri=\"file:///p/index.php\" idekey=\"PHPSTORM\"></init>\0",
            b"<response command=\"stack_get\" transaction_id=\"4\"><stack where=\"{main}\" level=\"0\" type=\"file\" filename=\"file:///p/index.php\" lineno=\"7\"/></response>\0",
            b"<response command=\"context_get\" transaction_id=\"5\"><property name=\"$s\" fullname=\"$s\" type=\"string\" encoding=\"base64\"><![CDATA[b2zDoQ==]]></property></response>\0",
            b"<response command=\"run\" transaction_id=\"3\" status=\"break\" reason=\"ok\"><xdebug:message filename=\"file:///p/a.php\" lineno=\"x\"/></response>\0",
            b"<response command=\"eval\"><error code=\"206\"><message>bad</message></error></response>\0",
        ],
    );
}

#[test]
fn sql_script() {
    run(
        phpide_fuzz::sql_script,
        &[
            b"SELECT 1; SELECT 'a;b' -- c;\n; /* ; */ SELECT \"x;\";",
            b"CREATE PROCEDURE p AS BEGIN SELECT 1; END\nGO\nSELECT [a;b]",
            b"BEGIN\n  NULL;\nEND;\n/\nSELECT q'[it's;]' FROM dual",
            "SELECT $$ ; $$; SELECT 'olá';".as_bytes(),
            b"DELIMITER //\nCREATE TRIGGER t BEFORE INSERT ON x FOR EACH ROW BEGIN SET @a = 1; END//\nDELIMITER ;",
        ],
    );
}
