#![no_main]
use libfuzzer_sys::fuzz_target;
use supabase::base64;

fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    if let Some(bytes) = base64::decode(&text) {
        assert_eq!(base64::decode(&base64::encode(&bytes)), Some(bytes));
    }
    assert_eq!(base64::decode(&base64::encode_url(data)).as_deref(), Some(data));
    let _ = supabase::auth::jwt_claims(&text);
});
