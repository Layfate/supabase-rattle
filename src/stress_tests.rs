//! No-panic tests for the parsers: thousands of random and mutated inputs
//! must give `Ok` or `Err`, never a panic. In the Rust dialect a panic aborts
//! the whole process, so this matters more than it would in Rust.
//!
//! The inputs come from a fixed-seed xorshift generator, so a failure always
//! reproduces.

use crate::http::{decode_chunked, parse_response};
use crate::json::Json;
use crate::url::Url;

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    /// A number in `0..bound`, for `bound > 0`.
    fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }

    fn pick<'a>(&mut self, items: &[&'a [u8]]) -> &'a [u8] {
        items[self.below(items.len())]
    }
}

const JSON_SEEDS: [&[u8]; 6] = [
    b"{\"id\":1,\"title\":\"Buy milk\",\"tags\":[\"a\",\"b\"],\"done\":false,\"note\":null}",
    b"[1,-2.5e10,0.0,{\"nested\":[[[]]]},\"\\u00e9\\ud83d\\ude00\\n\"]",
    b"\"plain\"",
    b"{\"a\":{\"b\":{\"c\":{\"d\":[true,false,null]}}}}",
    b"  123  ",
    b"[]",
];

const HTTP_SEEDS: [&[u8]; 4] = [
    b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n[]",
    b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nabcd\r\n2;x\r\nef\r\n0\r\n\r\n",
    b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n",
    b"HTTP/1.0 200 OK\r\n\r\nbody until close",
];

/// Bytes that tend to find parser bugs: structure, escapes, digits, CRLF.
const INTERESTING: &[u8] =
    b"{}[]\":,\\/u0123456789abcdefABCDEF-+.eE \r\n\t;truefalsenull\x00\x7f\xc3\xa9\xff";

/// Changes a few bytes: flips, inserts, deletes, truncates or duplicates.
fn mutate(random: &mut Random, seed: &[u8]) -> Vec<u8> {
    let mut data = seed.to_vec();
    let edits = 1 + random.below(4);
    for _ in 0..edits {
        let choice = random.below(5);
        if data.is_empty() {
            data.push(INTERESTING[random.below(INTERESTING.len())]);
            continue;
        }
        let at = random.below(data.len());
        if choice == 0 {
            data[at] = INTERESTING[random.below(INTERESTING.len())];
        } else if choice == 1 {
            data.insert(at, INTERESTING[random.below(INTERESTING.len())]);
        } else if choice == 2 {
            data.remove(at);
        } else if choice == 3 {
            data.truncate(at);
        } else {
            let end = (at + 1 + random.below(8)).min(data.len());
            let copy = data[at..end].to_vec();
            for (offset, byte) in copy.iter().enumerate() {
                data.insert(at + offset, *byte);
            }
        }
    }
    data
}

fn random_bytes(random: &mut Random) -> Vec<u8> {
    let length = random.below(64);
    let mut data = Vec::new();
    for _ in 0..length {
        data.push(INTERESTING[random.below(INTERESTING.len())]);
    }
    data
}

#[test]
fn json_parser_never_panics() {
    let mut random = Random(0x5EED_0001);
    for _ in 0..20_000 {
        let seed = random.pick(&JSON_SEEDS);
        let input = if random.below(4) == 0 {
            random_bytes(&mut random)
        } else {
            mutate(&mut random, seed)
        };
        // Whatever it says, a value that parses must write and parse back the same.
        if let Ok(value) = Json::parse_bytes(input.as_slice()) {
            let text = value.to_json_string();
            assert_eq!(Json::parse(text.as_str()).unwrap(), value);
        }
    }
}

#[test]
fn http_parser_never_panics() {
    let mut random = Random(0x5EED_0002);
    for _ in 0..20_000 {
        let seed = random.pick(&HTTP_SEEDS);
        let input = if random.below(4) == 0 {
            random_bytes(&mut random)
        } else {
            mutate(&mut random, seed)
        };
        let no_body = random.below(2) == 0;
        let _ = parse_response(input.as_slice(), no_body);
        let _ = decode_chunked(input.as_slice());
    }
}

#[test]
fn url_parser_never_panics() {
    let seeds: [&[u8]; 4] = [
        b"http://localhost:54321/rest/v1/todos?select=*",
        b"https://abc.supabase.co",
        b"http://[::1]:8000/a",
        b"http://h?x=1",
    ];
    let mut random = Random(0x5EED_0003);
    for _ in 0..20_000 {
        let seed = random.pick(&seeds);
        let input = mutate(&mut random, seed);
        let text = String::from_utf8_lossy(input.as_slice()).to_string();
        if let Ok(url) = Url::parse(text.as_str()) {
            assert!(url.target.starts_with('/'));
            let _ = url.host_header();
        }
    }
}

/// Builds a random JSON value no deeper than `depth`.
fn random_value(random: &mut Random, depth: usize) -> Json {
    let kinds = if depth == 0 { 4 } else { 6 };
    match random.below(kinds) {
        0 => Json::Null,
        1 => Json::Bool(random.below(2) == 0),
        2 => {
            let numbers = ["0", "-1", "42", "3.25", "-0.5e-3", "12345678901234567890"];
            Json::Number(numbers[random.below(numbers.len())].to_string())
        }
        3 => {
            let mut text = String::new();
            let pieces = [
                "a",
                "\"",
                "\\",
                "\n",
                "\u{1}",
                "\u{e9}",
                "\u{1F600}",
                " ",
                "/",
            ];
            for _ in 0..random.below(6) {
                text.push_str(pieces[random.below(pieces.len())]);
            }
            Json::String(text)
        }
        4 => {
            let mut items = Vec::new();
            for _ in 0..random.below(4) {
                items.push(random_value(random, depth - 1));
            }
            Json::Array(items)
        }
        _ => {
            let mut fields = Vec::new();
            for index in 0..random.below(4) {
                fields.push((format!("k{}", index), random_value(random, depth - 1)));
            }
            Json::Object(fields)
        }
    }
}

#[test]
fn json_round_trips() {
    let mut random = Random(0x5EED_0004);
    for _ in 0..5_000 {
        let value = random_value(&mut random, 4);
        let text = value.to_json_string();
        assert_eq!(Json::parse(text.as_str()).unwrap(), value, "{}", text);
    }
}

#[test]
fn websocket_frame_parser_never_panics() {
    use crate::websocket::{Opcode, encode_frame, parse_frame};
    let seeds: Vec<Vec<u8>> = vec![
        encode_frame(Opcode::Text, b"{\"event\":\"phx_reply\"}", None),
        encode_frame(
            Opcode::Binary,
            vec![7u8; 300].as_slice(),
            Some([1, 2, 3, 4]),
        ),
        encode_frame(Opcode::Ping, b"", None),
        encode_frame(Opcode::Close, &[0x03, 0xe8, b'b', b'y', b'e'], None),
        vec![0x82, 0x7F, 0, 0, 0, 0, 0, 1, 0, 0],
    ];
    let mut random = Random(0x5EED_0004);
    for _ in 0..20_000 {
        let seed = seeds[random.below(seeds.len())].as_slice();
        let input = if random.below(4) == 0 {
            random_bytes(&mut random)
        } else {
            mutate(&mut random, seed)
        };
        if let Ok(Some((frame, used))) = parse_frame(input.as_slice(), 4096) {
            assert!(used <= input.len());
            assert!(frame.payload.len() <= 4096);
        }
    }
}

#[test]
fn base64_and_jwt_decoding_never_panic() {
    let seeds: [&[u8]; 3] = [
        b"Zm9vYmFy",
        b"eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJ1LTEiLCJhYWwiOiJhYWwxIn0.c2ln",
        b"TWFu-_+/==",
    ];
    let mut random = Random(0x5EED_0005);
    for _ in 0..20_000 {
        let seed = random.pick(&seeds);
        let input = mutate(&mut random, seed);
        let text = String::from_utf8_lossy(input.as_slice()).to_string();
        if let Some(bytes) = crate::base64::decode(text.as_str()) {
            // Whatever decodes must encode back to the same bytes.
            assert_eq!(
                crate::base64::decode(crate::base64::encode(bytes.as_slice()).as_str()),
                Some(bytes)
            );
        }
        let _ = crate::auth::jwt_claims(text.as_str());
    }
}

#[test]
fn schema_driven_code_never_panics() {
    // Any JSON at all: the generator and the presence parser must cope.
    let mut random = Random(0x5EED_0006);
    for _ in 0..3_000 {
        let value = random_value(&mut random, 5);
        let wrapped = Json::object().set("definitions", value.clone());
        let _ = crate::codegen::generate(&wrapped);
        let _ = crate::realtime::parse_presence(&value);
        let _ = crate::codegen::field_name(value.to_json_string().as_str());
        let _ = crate::codegen::type_name(value.to_json_string().as_str());
        let _ = crate::error::ApiError::from_body(400, "Bad", value.to_json_string().as_bytes());
    }
}
