#![no_main]
use libfuzzer_sys::fuzz_target;
use supabase::http::{ChunkedDecoder, decode_chunked};

// Decoding all at once and in pieces must agree.
fuzz_target!(|data: &[u8]| {
    let whole = decode_chunked(data);
    let mut decoder = ChunkedDecoder::new();
    let mut out = Vec::new();
    let mut failed = false;
    for piece in data.chunks(3) {
        let mut input = piece;
        while !input.is_empty() && !decoder.is_done() {
            match decoder.feed(input, &mut out) {
                Ok(0) => break,
                Ok(used) => input = &input[used..],
                Err(_) => {
                    failed = true;
                    break;
                }
            }
        }
        if failed || decoder.is_done() {
            break;
        }
    }
    if let Ok(body) = whole {
        if !failed {
            assert_eq!(body, out);
        }
    }
});
