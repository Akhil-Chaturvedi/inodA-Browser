#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    // Unknown properties and malformed rules are valid fuzz inputs; parser
    // recovery and StyleSheet drop must not panic.
    let input = String::from_utf8_lossy(data);
    let _ = inoda_core::css::parse_stylesheet(&input);
});
