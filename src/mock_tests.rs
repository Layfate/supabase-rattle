//! End-to-end tests over real sockets: a small server on 127.0.0.1 answers
//! with canned responses and hands back each request that it got.

use crate::{Client, Error, FileOptions, Json};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::mpsc;
use std::thread;

/// What the server saw of one request.
struct Seen {
    head: String,
    body: Vec<u8>,
}

impl Seen {
    fn request_line(&self) -> &str {
        self.head.as_str().lines().next().unwrap_or("")
    }

    fn has_header(&self, line: &str) -> bool {
        self.head
            .as_str()
            .lines()
            .any(|each| each.eq_ignore_ascii_case(line))
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if haystack.len() < needle.len() {
        return None;
    }
    (0..=haystack.len() - needle.len()).find(|&at| &haystack[at..at + needle.len()] == needle)
}

fn content_length(head: &str) -> usize {
    for line in head.lines() {
        if let Some(colon) = line.find(':') {
            if line[..colon].trim().eq_ignore_ascii_case("content-length") {
                return line[colon + 1..].trim().parse::<usize>().unwrap_or(0);
            }
        }
    }
    0
}

/// Starts a server that answers each connection with the next response, then
/// stops. Returns the client's base URL and the requests as they arrive.
fn serve(responses: Vec<String>) -> (String, mpsc::Receiver<Seen>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        for response in responses {
            let (mut stream, _) = listener.accept().unwrap();
            let mut raw: Vec<u8> = Vec::new();
            let mut buffer = [0u8; 4096];
            let mut head_end: Option<usize> = None;
            loop {
                if let Some(end) = head_end {
                    let head = String::from_utf8_lossy(&raw[..end]).to_string();
                    if raw.len() >= end + 4 + content_length(head.as_str()) {
                        break;
                    }
                }
                let count = stream.read(&mut buffer).unwrap();
                if count == 0 {
                    break;
                }
                raw.extend_from_slice(&buffer[..count]);
                if head_end.is_none() {
                    head_end = find(raw.as_slice(), b"\r\n\r\n");
                }
            }
            let end = head_end.unwrap();
            let seen = Seen {
                head: String::from_utf8_lossy(&raw[..end]).to_string(),
                body: raw[end + 4..].to_vec(),
            };
            stream.write_all(response.as_bytes()).unwrap();
            sender.send(seen).unwrap();
        }
    });
    (format!("http://127.0.0.1:{}", port), receiver)
}

fn json_response(status: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        status,
        body.len(),
        body
    )
}

#[test]
fn selects_rows() {
    let (url, seen) = serve(vec![json_response(
        "200 OK",
        "[{\"id\":1,\"title\":\"Buy milk\"}]",
    )]);
    let client = Client::new(url.as_str(), "anon").unwrap();
    let rows = client
        .from("todos")
        .select("id,title")
        .eq("done", "false")
        .execute()
        .unwrap();
    assert_eq!(
        rows.at(0).unwrap().str_field("title").as_deref(),
        Some("Buy milk")
    );

    let request = seen.recv().unwrap();
    assert_eq!(
        request.request_line(),
        "GET /rest/v1/todos?select=id%2Ctitle&done=eq.false HTTP/1.1"
    );
    assert!(request.has_header("apikey: anon"));
    assert!(request.has_header("Authorization: Bearer anon"));
    assert!(request.has_header("Connection: close"));
}

#[test]
fn inserts_and_counts() {
    let chunked = "HTTP/1.1 200 OK\r\nContent-Range: 0-0/42\r\nTransfer-Encoding: chunked\r\n\r\n\
                   3\r\n[{}\r\n1\r\n]\r\n0\r\n\r\n";
    let (url, seen) = serve(vec![
        json_response("201 Created", "[{\"id\":7,\"title\":\"x\"}]"),
        chunked.to_string(),
    ]);
    let client = Client::new(url.as_str(), "anon").unwrap();

    let inserted = client
        .from("todos")
        .insert(Json::object().set("title", "x"))
        .execute()
        .unwrap();
    assert_eq!(inserted.at(0).unwrap().get("id").unwrap().as_i64(), Some(7));
    let request = seen.recv().unwrap();
    assert_eq!(request.request_line(), "POST /rest/v1/todos HTTP/1.1");
    assert!(request.has_header("Prefer: return=representation"));
    assert_eq!(request.body, b"{\"title\":\"x\"}".to_vec());

    let (rows, count) = client
        .from("todos")
        .select("*")
        .limit(1)
        .count_exact()
        .execute_with_count()
        .unwrap();
    assert_eq!(rows, Json::parse("[{}]").unwrap());
    assert_eq!(count, Some(42));
}

#[test]
fn reports_api_errors() {
    let body = "{\"code\":\"42P01\",\"message\":\"relation \\\"public.nope\\\" does not exist\"}";
    let (url, _seen) = serve(vec![json_response("404 Not Found", body)]);
    let client = Client::new(url.as_str(), "anon").unwrap();
    match client.from("nope").select("*").execute() {
        Err(Error::Api {
            status, message, ..
        }) => {
            assert_eq!(status, 404);
            assert_eq!(message, "relation \"public.nope\" does not exist");
        }
        other => panic!("unexpected {:?}", other),
    }
}

#[test]
fn signs_in_and_queries_as_the_user() {
    let session = "{\"access_token\":\"jwt-1\",\"refresh_token\":\"r-1\",\"token_type\":\"bearer\",\
                   \"expires_in\":3600,\"user\":{\"id\":\"u-1\",\"email\":\"ana@example.com\"}}";
    let (url, seen) = serve(vec![
        json_response("200 OK", session),
        json_response("200 OK", "[]"),
    ]);
    let client = Client::new(url.as_str(), "anon").unwrap();

    let session = client.auth().sign_in("ana@example.com", "secret").unwrap();
    assert_eq!(session.user.id, "u-1");
    let request = seen.recv().unwrap();
    assert_eq!(
        request.request_line(),
        "POST /auth/v1/token?grant_type=password HTTP/1.1"
    );
    assert_eq!(
        Json::parse_bytes(request.body.as_slice()).unwrap(),
        Json::parse("{\"email\":\"ana@example.com\",\"password\":\"secret\"}").unwrap()
    );

    let rows = client
        .with_auth(session.access_token.as_str())
        .from("todos")
        .select("*")
        .execute()
        .unwrap();
    assert_eq!(rows, Json::Array(Vec::new()));
    let request = seen.recv().unwrap();
    assert!(request.has_header("Authorization: Bearer jwt-1"));
    assert!(request.has_header("apikey: anon"));
}

#[test]
fn uploads_and_downloads_files() {
    let (url, seen) = serve(vec![
        json_response("200 OK", "{\"Key\":\"avatars/ana/face.png\"}"),
        "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: 4\r\n\r\n\u{1}\u{2}\u{3}\u{4}".to_string(),
    ]);
    let client = Client::new(url.as_str(), "service").unwrap();
    let avatars = client.storage().from("avatars");

    let key = avatars
        .upload(
            "ana/face.png",
            &[1, 2, 3, 4],
            &FileOptions::new("image/png").upsert(true),
        )
        .unwrap();
    assert_eq!(key, "avatars/ana/face.png");
    let request = seen.recv().unwrap();
    assert_eq!(
        request.request_line(),
        "POST /storage/v1/object/avatars/ana/face.png HTTP/1.1"
    );
    assert!(request.has_header("Content-Type: image/png"));
    assert!(request.has_header("x-upsert: true"));
    assert_eq!(request.body, vec![1, 2, 3, 4]);

    assert_eq!(avatars.download("ana/face.png").unwrap(), vec![1, 2, 3, 4]);
}

#[test]
fn fails_cleanly_when_nothing_listens() {
    // Bind and drop a listener to find a port with nothing behind it.
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let client = Client::new(format!("http://127.0.0.1:{}", port).as_str(), "anon").unwrap();
    assert!(matches!(
        client.from("todos").select("*").execute(),
        Err(Error::Io(_))
    ));
}
