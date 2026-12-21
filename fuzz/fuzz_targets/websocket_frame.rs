#![no_main]
use libfuzzer_sys::fuzz_target;
use supabase::websocket::{encode_frame, parse_frame};

fuzz_target!(|data: &[u8]| {
    if let Ok(Some((frame, used))) = parse_frame(data, 1 << 16) {
        assert!(used <= data.len());
        // A parsed frame encodes back to a frame that parses the same.
        let again = encode_frame(frame.opcode, frame.payload.as_slice(), None);
        let (round, _) = parse_frame(again.as_slice(), 1 << 16).unwrap().unwrap();
        assert_eq!(round.payload, frame.payload);
    }
});
