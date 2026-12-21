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
            // Say so, or the client would pool this connection, which we close.
            let response = match response.find("\r\n") {
                Some(end) => format!(
                    "{}\r\nConnection: close{}",
                    &response[..end],
                    &response[end..]
                ),
                None => response,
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
    assert!(request.has_header("Connection: keep-alive"));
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
        Err(Error::Api(api)) => {
            assert_eq!(api.status, 404);
            assert_eq!(api.code.as_deref(), Some("42P01"));
            assert_eq!(api.message, "relation \"public.nope\" does not exist");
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

#[derive(Debug, PartialEq)]
struct Todo {
    id: i64,
    title: String,
}

impl crate::FromJson for Todo {
    fn from_json(json: &Json) -> crate::Result<Todo> {
        Ok(Todo {
            id: json.field("id")?,
            title: json.field("title")?,
        })
    }
}

#[test]
fn reads_typed_rows_and_maybe_single() {
    let (url, _seen) = serve(vec![
        json_response(
            "200 OK",
            "[{\"id\":1,\"title\":\"a\"},{\"id\":2,\"title\":\"b\"}]",
        ),
        json_response("200 OK", "[]"),
    ]);
    let client = Client::new(url.as_str(), "anon").unwrap();
    let todos: Vec<Todo> = client.from("todos").select("*").execute_as().unwrap();
    assert_eq!(
        todos[1],
        Todo {
            id: 2,
            title: "b".to_string()
        }
    );

    let missing: Option<Todo> = client
        .from("todos")
        .eq("id", "99")
        .maybe_single()
        .execute_as()
        .unwrap();
    assert_eq!(missing, None);
}

#[test]
fn counts_with_head() {
    let head = "HTTP/1.1 200 OK\r\nContent-Range: */17\r\nContent-Length: 30\r\n\r\n";
    let (url, seen) = serve(vec![head.to_string()]);
    let client = Client::new(url.as_str(), "anon").unwrap();
    let (rows, count) = client
        .from("todos")
        .count_exact()
        .head()
        .execute_with_count()
        .unwrap();
    assert_eq!(rows, Json::Null);
    assert_eq!(count, Some(17));
    assert_eq!(
        seen.recv().unwrap().request_line(),
        "HEAD /rest/v1/todos HTTP/1.1"
    );
}

#[test]
fn invokes_edge_functions() {
    let (url, seen) = serve(vec![json_response("200 OK", "{\"greeting\":\"Hi Ana\"}")]);
    let client = Client::new(url.as_str(), "anon").unwrap();
    let reply = client
        .functions()
        .invoke("hello", &Json::object().set("name", "Ana"))
        .unwrap();
    assert_eq!(
        reply.json().unwrap().str_field("greeting").as_deref(),
        Some("Hi Ana")
    );
    let request = seen.recv().unwrap();
    assert_eq!(request.request_line(), "POST /functions/v1/hello HTTP/1.1");
    assert_eq!(request.body, b"{\"name\":\"Ana\"}".to_vec());
}

#[test]
fn verifies_otps_and_exchanges_codes() {
    let session = "{\"access_token\":\"jwt\",\"refresh_token\":\"r\",\"expires_in\":60,\"user\":{\"id\":\"u\"}}";
    let (url, seen) = serve(vec![
        json_response("200 OK", session),
        json_response("200 OK", session),
    ]);
    let client = Client::new(url.as_str(), "anon").unwrap();

    let first = client
        .auth()
        .verify_otp("ana@example.com", "123456", crate::OtpType::Email)
        .unwrap();
    assert_eq!(first.access_token, "jwt");
    let request = seen.recv().unwrap();
    assert_eq!(request.request_line(), "POST /auth/v1/verify HTTP/1.1");
    assert_eq!(
        Json::parse_bytes(request.body.as_slice()).unwrap(),
        Json::parse("{\"email\":\"ana@example.com\",\"token\":\"123456\",\"type\":\"email\"}")
            .unwrap()
    );

    client
        .auth()
        .exchange_code_for_session("code-1", "verifier-1")
        .unwrap();
    let request = seen.recv().unwrap();
    assert_eq!(
        request.request_line(),
        "POST /auth/v1/token?grant_type=pkce HTTP/1.1"
    );
}

#[test]
fn manages_users_as_admin() {
    let (url, seen) = serve(vec![
        json_response(
            "200 OK",
            "{\"users\":[{\"id\":\"u1\",\"email\":\"a@b.c\"}],\"aud\":\"authenticated\"}",
        ),
        json_response("200 OK", "{}"),
    ]);
    let client = Client::new(url.as_str(), "service").unwrap();
    let admin = client.auth().admin();

    let users = admin.list_users(1, 50).unwrap();
    assert_eq!(users[0].email.as_deref(), Some("a@b.c"));
    let request = seen.recv().unwrap();
    assert_eq!(
        request.request_line(),
        "GET /auth/v1/admin/users?page=1&per_page=50 HTTP/1.1"
    );
    assert!(request.has_header("Authorization: Bearer service"));

    admin.delete_user("u1").unwrap();
    assert_eq!(
        seen.recv().unwrap().request_line(),
        "DELETE /auth/v1/admin/users/u1 HTTP/1.1"
    );
}

#[test]
fn checks_storage_files() {
    let (url, seen) = serve(vec![
        "HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\n".to_string(),
        "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_string(),
        json_response(
            "200 OK",
            "{\"url\":\"/object/upload/sign/avatars/a.png?token=tok-1\"}",
        ),
        json_response("200 OK", "{\"Key\":\"avatars/a.png\"}"),
        json_response(
            "200 OK",
            "[{\"path\":\"a.png\",\"signedURL\":\"/object/sign/avatars/a.png?token=t\",\"error\":null},\
             {\"path\":\"gone.png\",\"signedURL\":null,\"error\":\"Either the object does not exist or you do not have access to it\"}]",
        ),
    ]);
    let client = Client::new(url.as_str(), "service").unwrap();
    let avatars = client.storage().from("avatars");

    assert!(avatars.exists("a.png").unwrap());
    assert_eq!(
        seen.recv().unwrap().request_line(),
        "HEAD /storage/v1/object/avatars/a.png HTTP/1.1"
    );
    assert!(!avatars.exists("nope.png").unwrap());
    seen.recv().unwrap();

    let signed = avatars.create_signed_upload_url("a.png").unwrap();
    assert_eq!(signed.token, "tok-1");
    assert_eq!(
        signed.url,
        format!(
            "{}/storage/v1/object/upload/sign/avatars/a.png?token=tok-1",
            url
        )
    );
    assert_eq!(
        seen.recv().unwrap().request_line(),
        "POST /storage/v1/object/upload/sign/avatars/a.png HTTP/1.1"
    );

    let key = avatars
        .upload_to_signed_url(
            "a.png",
            signed.token.as_str(),
            &[9],
            &FileOptions::new("image/png"),
        )
        .unwrap();
    assert_eq!(key, "avatars/a.png");
    assert_eq!(
        seen.recv().unwrap().request_line(),
        "PUT /storage/v1/object/upload/sign/avatars/a.png?token=tok-1 HTTP/1.1"
    );

    let urls = avatars
        .create_signed_urls(&["a.png", "gone.png"], 60)
        .unwrap();
    assert_eq!(
        urls[0].url.as_deref(),
        Some(format!("{}/storage/v1/object/sign/avatars/a.png?token=t", url).as_str())
    );
    assert_eq!(urls[1].url, None);
    assert!(urls[1].error.is_some());
}

#[test]
fn refuses_responses_over_the_cap() {
    let big = json_response("200 OK", format!("\"{}\"", "x".repeat(5000)).as_str());
    let (url, _seen) = serve(vec![big]);
    let options = crate::ClientOptions::default().max_response_bytes(1000);
    let client = Client::with_options(url.as_str(), "anon", options).unwrap();
    match client.from("todos").select("*").execute() {
        Err(Error::Protocol(message)) => assert!(message.contains("larger than the limit")),
        other => panic!("unexpected {:?}", other),
    }
}

#[test]
fn times_out_on_a_silent_server() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        thread::sleep(std::time::Duration::from_secs(5));
        drop(stream);
    });
    let options = crate::ClientOptions::default()
        .timeout_seconds(1)
        .retry(crate::RetryPolicy::none());
    let url = format!("http://127.0.0.1:{}", port);
    let client = Client::with_options(url.as_str(), "anon", options).unwrap();
    let started = std::time::Instant::now();
    assert_eq!(
        client.from("todos").select("*").execute().unwrap_err(),
        Error::Timeout
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(4));
}

/// Answers `count` requests on one connection, as keep-alive allows.
fn serve_keep_alive(count: usize) -> (String, mpsc::Receiver<Seen>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut raw: Vec<u8> = Vec::new();
        let mut buffer = [0u8; 4096];
        for index in 0..count {
            loop {
                if let Some(end) = find(raw.as_slice(), b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&raw[..end]).to_string();
                    let total = end + 4 + content_length(head.as_str());
                    if raw.len() >= total {
                        let seen = Seen {
                            head,
                            body: raw[end + 4..total].to_vec(),
                        };
                        raw.drain(..total);
                        sender.send(seen).unwrap();
                        break;
                    }
                }
                let read = stream.read(&mut buffer).unwrap();
                if read == 0 {
                    return;
                }
                raw.extend_from_slice(&buffer[..read]);
            }
            // Alternate framings, to check that each leaves the connection usable.
            let response = if index % 2 == 0 {
                json_response("200 OK", format!("[{}]", index).as_str())
            } else {
                format!(
                    "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n1\r\n[\r\n{:x}\r\n{}]\r\n0\r\n\r\n",
                    index.to_string().len() + 1,
                    index
                )
            };
            stream.write_all(response.as_bytes()).unwrap();
        }
    });
    (format!("http://127.0.0.1:{}", port), receiver)
}

#[test]
fn reuses_one_connection() {
    let (url, seen) = serve_keep_alive(4);
    let client = Client::new(url.as_str(), "anon").unwrap();
    for index in 0..4 {
        let rows = client
            .from("todos")
            .insert(Json::object().set("n", index))
            .execute()
            .unwrap();
        assert_eq!(rows.at(0).unwrap().as_i64(), Some(index as i64));
        let request = seen.recv().unwrap();
        assert!(request.has_header("Connection: keep-alive"));
    }
}

#[test]
fn streams_downloads_and_cancels() {
    let body = "x".repeat(100_000);
    let (url, _seen) = serve(vec![format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{}",
        body.len(),
        body
    )]);
    let client = Client::with_options(
        url.as_str(),
        "anon",
        crate::ClientOptions::default().max_response_bytes(10),
    )
    .unwrap();
    // Streaming isn't bound by the buffering cap.
    let mut sink: Vec<u8> = Vec::new();
    client
        .storage()
        .from("big")
        .download_to("file.bin", &mut sink)
        .unwrap();
    assert_eq!(sink.len(), 100_000);

    // A server that never answers, and a cancel from another thread.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        thread::sleep(std::time::Duration::from_secs(5));
        drop(stream);
    });
    let client = Client::new(format!("http://127.0.0.1:{}", port).as_str(), "anon").unwrap();
    let token = crate::CancelToken::new();
    let canceller = token.clone();
    thread::spawn(move || {
        thread::sleep(std::time::Duration::from_millis(200));
        canceller.cancel();
    });
    let started = std::time::Instant::now();
    let result = client
        .from("todos")
        .select("*")
        .cancel_with(&token)
        .execute();
    assert_eq!(result.unwrap_err(), Error::Cancelled);
    assert!(started.elapsed() < std::time::Duration::from_secs(3));
}

#[test]
fn retries_gateway_errors_on_reads() {
    let (url, _seen) = serve(vec![
        "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n".to_string(),
        json_response("200 OK", "[1]"),
    ]);
    let client = Client::new(url.as_str(), "anon").unwrap();
    let rows = client.from("todos").select("*").execute().unwrap();
    assert_eq!(rows, Json::parse("[1]").unwrap());
}
