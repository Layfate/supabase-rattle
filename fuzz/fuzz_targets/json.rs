#![no_main]
use libfuzzer_sys::fuzz_target;
use supabase::Json;

// Parsing never panics, and whatever parses writes back to the same value.
fuzz_target!(|data: &[u8]| {
    if let Ok(value) = Json::parse_bytes(data) {
        let text = value.to_json_string();
        assert_eq!(Json::parse(text.as_str()).unwrap(), value);
    }
});
