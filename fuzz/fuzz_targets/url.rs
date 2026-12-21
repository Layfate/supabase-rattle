#![no_main]
use libfuzzer_sys::fuzz_target;
use supabase::url::{Url, encode_component};

fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    if let Ok(url) = Url::parse(&text) {
        assert!(url.target.starts_with('/'));
        let _ = url.host_header();
    }
    // Encoded text is only unreserved characters and %XX.
    let encoded = encode_component(&text);
    assert!(encoded.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._~%".contains(&b)));
});
