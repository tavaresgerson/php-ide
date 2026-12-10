#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| phpide_fuzz::file_bytes(data));
