#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    // Lossy conversion exercises arbitrary bytes while preserving valid UTF-8
    // input unchanged. Tree construction and Document drop must not panic.
    let input = String::from_utf8_lossy(data);
    let _ = inoda_core::html::parse_html(&input);
});
