#![no_main]
use libfuzzer_sys::fuzz_target;
use supabase::http::{parse_head, parse_response};

fuzz_target!(|data: &[u8]| {
    if let Some((&flag, rest)) = data.split_first() {
        let _ = parse_response(rest, flag & 1 == 1);
        if let Ok(Some((_, used))) = parse_head(rest) {
            assert!(used <= rest.len());
        }
    }
});
