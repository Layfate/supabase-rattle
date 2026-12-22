//! End-to-end tests over real sockets: a small server on 127.0.0.1 answers
//! with canned responses and hands back each request that it got.

use crate::json::FromJson;
use crate::{Client, Error, FileOptions, Json};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::mpsc;
use std::thread;

/// What the server saw of one request.
pub(crate) struct Seen {
    pub(crate) head: String,
    pub(crate) body: Vec<u8>,
}

impl Seen {
    pub(crate) fn request_line(&self) -> &str {
        self.head.as_str().lines().next().unwrap_or("")
    }

    pub(crate) fn has_header(&self, line: &str) -> bool {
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
pub(crate) fn serve(responses: Vec<String>) -> (String, mpsc::Receiver<Seen>) {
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

pub(crate) fn json_response(status: &str, body: &str) -> String {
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

/// A JWT with the given claims (unsigned: the client never checks).
fn fake_jwt(claims: &str) -> String {
    format!(
        "eyJhbGciOiJIUzI1NiJ9.{}.c2ln",
        crate::base64::encode_url(claims.as_bytes())
    )
}

pub(crate) fn session_json(token: &str, refresh: &str, expires_at: u64) -> String {
    format!(
        "{{\"access_token\":\"{}\",\"refresh_token\":\"{}\",\"token_type\":\"bearer\",\
         \"expires_in\":3600,\"expires_at\":{},\"user\":{{\"id\":\"u-1\",\"is_anonymous\":true}}}}",
        token, refresh, expires_at
    )
}

#[test]
fn signs_in_anonymously_and_manages_mfa() {
    let aal2 = fake_jwt(
        "{\"sub\":\"u-1\",\"aal\":\"aal2\",\"amr\":[{\"method\":\"password\"},{\"method\":\"totp\"}]}",
    );
    let (url, seen) = serve(vec![
        json_response(
            "200 OK",
            session_json("anon-jwt", "r1", 4_000_000_000).as_str(),
        ),
        json_response(
            "200 OK",
            "{\"id\":\"f-1\",\"type\":\"totp\",\"totp\":{\"qr_code\":\"<svg/>\",\"secret\":\"JBSWY3DPEHPK3PXP\",\"uri\":\"otpauth://totp/x\"}}",
        ),
        json_response("200 OK", "{\"id\":\"c-1\",\"expires_at\":1}"),
        json_response(
            "200 OK",
            session_json(aal2.as_str(), "r2", 4_000_000_000).as_str(),
        ),
        json_response(
            "200 OK",
            "{\"id\":\"u-1\",\"factors\":[{\"id\":\"f-1\",\"factor_type\":\"totp\",\"status\":\"verified\",\"friendly_name\":null}],\
             \"identities\":[{\"identity_id\":\"i-1\",\"id\":\"x\",\"provider\":\"github\",\"identity_data\":{\"email\":\"a@b.c\"}}]}",
        ),
        json_response(
            "200 OK",
            "{\"url\":\"https://github.com/login/oauth/authorize?x=1\"}",
        ),
        "HTTP/1.1 204 No Content\r\n\r\n".to_string(),
    ]);
    let client = Client::new(url.as_str(), "sb_publishable_abc").unwrap();
    let auth = client.auth();

    let session = auth
        .sign_in_anonymously(Json::object(), Some("captcha"))
        .unwrap();
    assert!(session.is_anonymous());
    assert_eq!(session.expires_at, 4_000_000_000);
    let request = seen.recv().unwrap();
    assert_eq!(request.request_line(), "POST /auth/v1/signup HTTP/1.1");
    assert!(!request.head.to_ascii_lowercase().contains("authorization"));
    assert_eq!(
        Json::parse_bytes(request.body.as_slice()).unwrap(),
        Json::parse("{\"data\":{},\"gotrue_meta_security\":{\"captcha_token\":\"captcha\"}}")
            .unwrap()
    );

    let mfa = auth.mfa();
    let enrolled = mfa.enroll_totp("anon-jwt", Some("phone"), None).unwrap();
    assert_eq!(enrolled.secret, "JBSWY3DPEHPK3PXP");
    assert!(!format!("{:?}", enrolled).contains("JBSWY3DPEHPK3PXP"));
    let request = seen.recv().unwrap();
    assert_eq!(request.request_line(), "POST /auth/v1/factors HTTP/1.1");
    assert!(request.has_header("Authorization: Bearer anon-jwt"));

    let upgraded = mfa
        .challenge_and_verify("anon-jwt", "f-1", "123456")
        .unwrap();
    assert_eq!(
        seen.recv().unwrap().request_line(),
        "POST /auth/v1/factors/f-1/challenge HTTP/1.1"
    );
    let request = seen.recv().unwrap();
    assert_eq!(
        request.request_line(),
        "POST /auth/v1/factors/f-1/verify HTTP/1.1"
    );
    assert_eq!(
        Json::parse_bytes(request.body.as_slice()).unwrap(),
        Json::parse("{\"challenge_id\":\"c-1\",\"code\":\"123456\"}").unwrap()
    );

    let level = mfa.assurance_level(upgraded.access_token.as_str()).unwrap();
    assert_eq!(level.current, "aal2");
    assert_eq!(level.next, "aal2");
    assert_eq!(
        level.methods,
        vec!["password".to_string(), "totp".to_string()]
    );
    assert_eq!(
        seen.recv().unwrap().request_line(),
        "GET /auth/v1/user HTTP/1.1"
    );

    let link = auth
        .link_identity(
            upgraded.access_token.as_str(),
            "github",
            Some("http://app/cb"),
            None,
        )
        .unwrap();
    assert!(link.starts_with("https://github.com/"));
    assert_eq!(
        seen.recv().unwrap().request_line(),
        "GET /auth/v1/user/identities/authorize?provider=github&skip_http_redirect=true&redirect_to=http%3A%2F%2Fapp%2Fcb HTTP/1.1"
    );

    auth.sign_out_with_scope(upgraded.access_token.as_str(), crate::SignOutScope::Others)
        .unwrap();
    assert_eq!(
        seen.recv().unwrap().request_line(),
        "POST /auth/v1/logout?scope=others HTTP/1.1"
    );
}

#[test]
fn session_manager_refreshes_before_expiry() {
    let (url, seen) = serve(vec![
        json_response(
            "200 OK",
            session_json("fresh", "r2", 4_000_000_000).as_str(),
        ),
        json_response("200 OK", "[]"),
        json_response(
            "400 Bad Request",
            "{\"code\":400,\"error_code\":\"refresh_token_not_found\",\"msg\":\"Invalid Refresh Token\"}",
        ),
    ]);
    let client = Client::new(url.as_str(), "sb_publishable_abc").unwrap();
    let store = std::sync::Arc::new(crate::MemoryStore::new());
    let manager = crate::SessionManager::new(client, store.clone()).unwrap();
    let stale =
        crate::Session::from_json(&Json::parse(session_json("stale", "r1", 10).as_str()).unwrap())
            .unwrap();
    manager.set_session(stale).unwrap();

    // The token expired long ago, so asking for a client refreshes first.
    manager
        .client()
        .unwrap()
        .from("todos")
        .select("*")
        .execute()
        .unwrap();
    let refresh = seen.recv().unwrap();
    assert_eq!(
        refresh.request_line(),
        "POST /auth/v1/token?grant_type=refresh_token HTTP/1.1"
    );
    assert!(String::from_utf8_lossy(&refresh.body).contains("\"r1\""));
    assert!(
        seen.recv()
            .unwrap()
            .has_header("Authorization: Bearer fresh")
    );
    assert_eq!(store.load_token(), Some("fresh".to_string()));

    // A dead refresh token signs the user out.
    let error = manager.refresh().unwrap_err();
    assert_eq!(error.code(), Some("refresh_token_not_found"));
    assert_eq!(manager.phase(), crate::session::Phase::SignedOut);
    assert_eq!(store.load_token(), None);
}

trait LoadToken {
    fn load_token(&self) -> Option<String>;
}

impl LoadToken for crate::MemoryStore {
    fn load_token(&self) -> Option<String> {
        use crate::SessionStore;
        self.load().unwrap().map(|session| session.access_token)
    }
}

/// A mock Realtime server on one WebSocket connection per entry in
/// `sessions`. Each session answers joins and heartbeats, sends its scripted
/// messages after the first join, and closes the socket if `drop_after` says.
pub(crate) struct MockRealtime {
    url: String,
    pub(crate) received: mpsc::Receiver<Json>,
}

fn ws_server_accept(stream: &mut std::net::TcpStream) -> String {
    let mut raw = Vec::new();
    let mut buffer = [0u8; 1024];
    while find(raw.as_slice(), b"\r\n\r\n").is_none() {
        let count = stream.read(&mut buffer).unwrap();
        raw.extend_from_slice(&buffer[..count]);
    }
    let head = String::from_utf8_lossy(raw.as_slice()).to_string();
    let key = head
        .lines()
        .find_map(|line| {
            let lower = line.to_ascii_lowercase();
            if lower.starts_with("sec-websocket-key:") {
                Some(line[18..].trim().to_string())
            } else {
                None
            }
        })
        .unwrap();
    let reply = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
        crate::websocket::accept_key(key.as_str())
    );
    stream.write_all(reply.as_bytes()).unwrap();
    head
}

fn ws_server_send(stream: &mut std::net::TcpStream, text: &str) {
    let frame =
        crate::websocket::encode_frame(crate::websocket::Opcode::Text, text.as_bytes(), None);
    stream.write_all(frame.as_slice()).unwrap();
}

fn ws_server_read(stream: &mut std::net::TcpStream, raw: &mut Vec<u8>) -> Option<Json> {
    let mut buffer = [0u8; 4096];
    loop {
        if let Some((frame, used)) = crate::websocket::parse_frame(raw.as_slice(), 1 << 20).unwrap()
        {
            raw.drain(..used);
            assert!(frame.masked, "client frames must be masked");
            if frame.opcode != crate::websocket::Opcode::Text {
                return None;
            }
            return Some(Json::parse_bytes(frame.payload.as_slice()).unwrap());
        }
        match stream.read(&mut buffer) {
            Ok(0) | Err(_) => return None,
            Ok(count) => raw.extend_from_slice(&buffer[..count]),
        }
    }
}

pub(crate) fn mock_realtime(sessions: Vec<(Vec<String>, bool)>) -> MockRealtime {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (sender, received) = mpsc::channel();
    thread::spawn(move || {
        for (script, drop_after) in sessions {
            let (mut stream, _) = listener.accept().unwrap();
            let head = ws_server_accept(&mut stream);
            assert!(head.starts_with(
                "GET /realtime/v1/websocket?apikey=sb_publishable_abc&vsn=1.0.0 HTTP/1.1"
            ));
            let mut raw = Vec::new();
            let mut sent_script = false;
            while let Some(message) = ws_server_read(&mut stream, &mut raw) {
                let topic = message.str_field("topic").unwrap_or_default();
                let event = message.str_field("event").unwrap_or_default();
                let reference = message.str_field("ref").unwrap_or_default();
                sender.send(message.clone()).unwrap();
                // A channel of this name never hears back.
                let is_ignored = topic == "realtime:silent";
                if (event == "phx_join" && !is_ignored) || event == "heartbeat" {
                    let reply = Json::object()
                        .set("topic", topic.as_str())
                        .set("event", "phx_reply")
                        .set("ref", reference.as_str())
                        .set(
                            "payload",
                            Json::object()
                                .set("status", "ok")
                                .set("response", Json::object()),
                        );
                    ws_server_send(&mut stream, reply.to_json_string().as_str());
                }
                if event == "phx_join" && !sent_script {
                    sent_script = true;
                    for line in script.iter() {
                        ws_server_send(&mut stream, line.as_str());
                    }
                    if drop_after {
                        break;
                    }
                }
            }
        }
    });
    MockRealtime {
        url: format!("http://127.0.0.1:{}", port),
        received,
    }
}

/// A client for the mock, with the key it expects.
pub(crate) fn ws_client(mock: &MockRealtime) -> Client {
    Client::new(mock.url.as_str(), "sb_publishable_abc").unwrap()
}

/// A message from the server, for a mock's script.
pub(crate) fn ws_message(topic: &str, event: &str, payload: Json) -> String {
    Json::object()
        .set("topic", format!("realtime:{}", topic))
        .set("event", event)
        .set("payload", payload)
        .set("ref", Json::Null)
        .to_json_string()
}

#[test]
fn realtime_joins_receives_and_reconnects() {
    use crate::{ChannelConfig, PostgresChanges, RealtimeEvent, RealtimeOptions};
    use std::time::Duration;
    let first = vec![
        "{\"topic\":\"realtime:room\",\"event\":\"presence_state\",\"payload\":{\"ana\":{\"metas\":[{\"phx_ref\":\"p1\"}]}},\"ref\":null}".to_string(),
        "{\"topic\":\"realtime:room\",\"event\":\"broadcast\",\"payload\":{\"type\":\"broadcast\",\"event\":\"cursor\",\"payload\":{\"x\":1}},\"ref\":null}".to_string(),
        "{\"topic\":\"realtime:room\",\"event\":\"postgres_changes\",\"payload\":{\"ids\":[1],\"data\":{\"type\":\"INSERT\",\"schema\":\"public\",\"table\":\"todos\",\"commit_timestamp\":\"t\",\"record\":{\"id\":7},\"columns\":[],\"errors\":null}},\"ref\":null}".to_string(),
    ];
    let mock = mock_realtime(vec![(first, true), (Vec::new(), false)]);
    let client = Client::new(mock.url.as_str(), "sb_publishable_abc").unwrap();
    let options = RealtimeOptions {
        heartbeat_interval: Duration::from_millis(300),
        reply_timeout: Duration::from_secs(5),
        reconnect_delays: vec![Duration::from_millis(50)],
    };
    let mut realtime = client.realtime().connect_with(options).unwrap();
    realtime
        .join(
            "room",
            ChannelConfig::default()
                .presence_key("ana")
                .postgres_changes(PostgresChanges::all("public", Some("todos"))),
        )
        .unwrap();
    let join = mock.received.recv().unwrap();
    assert_eq!(join.str_field("event").as_deref(), Some("phx_join"));
    assert_eq!(join.str_field("topic").as_deref(), Some("realtime:room"));
    // A publishable key isn't a JWT, so no access_token goes with the join.
    assert!(join.get("payload").unwrap().get("access_token").is_none());

    let wait = Some(Duration::from_secs(5));
    let mut seen = Vec::new();
    while seen.len() < 7 {
        match realtime.next_event(wait).unwrap() {
            Some(event) => seen.push(event),
            None => panic!("no event; got {:?}", seen),
        }
        if matches!(seen.last(), Some(RealtimeEvent::Subscribed { .. })) && seen.len() > 1 {
            break;
        }
    }
    assert!(matches!(&seen[0], RealtimeEvent::Subscribed { topic } if topic == "room"));
    assert!(matches!(&seen[1], RealtimeEvent::PresenceSync { .. }));
    assert!(
        matches!(&seen[2], RealtimeEvent::Broadcast { event, payload, .. }
        if event == "cursor" && payload.get("x") == Some(&Json::from(1i64)))
    );
    assert!(
        matches!(&seen[3], RealtimeEvent::PostgresChange { change, .. }
        if change.event_type == "INSERT" && change.record.get("id") == Some(&Json::from(7i64)))
    );
    assert!(
        matches!(&seen[4], RealtimeEvent::Disconnected { .. }),
        "{:?}",
        seen
    );
    assert!(matches!(&seen[5], RealtimeEvent::Reconnected), "{:?}", seen);
    assert!(
        matches!(&seen[6], RealtimeEvent::Subscribed { .. }),
        "{:?}",
        seen
    );
    // The presence state came through, and the rejoin used a new ref.
    let rejoin = mock.received.recv().unwrap();
    assert_eq!(rejoin.str_field("event").as_deref(), Some("phx_join"));
    assert_ne!(rejoin.str_field("ref"), join.str_field("ref"));

    realtime
        .broadcast("room", "hello", Json::object().set("n", 1))
        .unwrap();
    let sent = mock.received.recv().unwrap();
    assert_eq!(sent.str_field("event").as_deref(), Some("broadcast"));
    assert_eq!(
        sent.get("payload").unwrap().to_json_string(),
        "{\"type\":\"broadcast\",\"event\":\"hello\",\"payload\":{\"n\":1}}"
    );

    // Idle long enough, and the connection sends a heartbeat.
    assert_eq!(
        realtime
            .next_event(Some(Duration::from_millis(700)))
            .unwrap(),
        None
    );
    let heartbeat = mock.received.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(heartbeat.str_field("topic").as_deref(), Some("phoenix"));
    assert_eq!(heartbeat.str_field("event").as_deref(), Some("heartbeat"));
    assert!(realtime.is_connected());
    realtime.close().unwrap();
}

#[test]
fn uploads_resumably_and_recovers_from_a_failed_chunk() {
    let six = crate::storage::RESUMABLE_CHUNK_BYTES as u64;
    let total = six + 10;
    let (url, seen) = serve(vec![
        "HTTP/1.1 201 Created\r\nLocation: http://kong:8000/storage/v1/upload/resumable/abc\r\nTus-Resumable: 1.0.0\r\nContent-Length: 0\r\n\r\n".to_string(),
        format!("HTTP/1.1 204 No Content\r\nUpload-Offset: {}\r\n\r\n", six),
        "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n".to_string(),
        format!("HTTP/1.1 200 OK\r\nUpload-Offset: {}\r\nUpload-Length: {}\r\nContent-Length: 0\r\n\r\n", six, total),
        format!("HTTP/1.1 204 No Content\r\nUpload-Offset: {}\r\n\r\n", total),
    ]);
    let client = Client::new(url.as_str(), "sb_secret_abc").unwrap();
    let files = client.storage().from("videos");
    let data: Vec<u8> = (0..total).map(|index| (index % 256) as u8).collect();
    let mut reader = std::io::Cursor::new(data.clone());
    let options = FileOptions::new("video/mp4")
        .upsert(true)
        .metadata(Json::object().set("owner", "ana"));
    let mut upload = files
        .start_resumable("clips/a.mp4", total, &options)
        .unwrap();
    assert_eq!(upload.url, "/storage/v1/upload/resumable/abc");
    let mut progress = Vec::new();
    let mut record = |sent: u64, _total: u64| progress.push(sent);
    files
        .upload_chunks(&mut upload, &mut reader, Some(&mut record))
        .unwrap();
    assert!(upload.is_complete());
    assert_eq!(progress, vec![six, total]);

    let create = seen.recv().unwrap();
    assert_eq!(
        create.request_line(),
        "POST /storage/v1/upload/resumable HTTP/1.1"
    );
    assert!(create.has_header("Tus-Resumable: 1.0.0"));
    assert!(create.has_header(format!("Upload-Length: {}", total).as_str()));
    assert!(create.has_header("x-upsert: true"));
    let metadata = format!(
        "Upload-Metadata: bucketName {},objectName {},contentType {},metadata {}",
        crate::base64::encode(b"videos"),
        crate::base64::encode(b"clips/a.mp4"),
        crate::base64::encode(b"video/mp4"),
        crate::base64::encode(b"{\"owner\":\"ana\"}")
    );
    assert!(create.has_header(metadata.as_str()), "{}", create.head);

    let first = seen.recv().unwrap();
    assert_eq!(
        first.request_line(),
        "PATCH /storage/v1/upload/resumable/abc HTTP/1.1"
    );
    assert!(first.has_header("Upload-Offset: 0"));
    assert!(first.has_header("Content-Type: application/offset+octet-stream"));
    assert_eq!(first.body.len() as u64, six);
    let failed = seen.recv().unwrap();
    assert!(failed.has_header(format!("Upload-Offset: {}", six).as_str()));
    assert_eq!(
        seen.recv().unwrap().request_line(),
        "HEAD /storage/v1/upload/resumable/abc HTTP/1.1"
    );
    let last = seen.recv().unwrap();
    assert_eq!(last.body, data[six as usize..].to_vec());
}

#[test]
fn invokes_functions_with_options_and_transforms_images() {
    use crate::functions::{FunctionRegion, InvokeOptions};
    let (url, seen) = serve(vec![
        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: 3\r\n\r\n\x00\x01\x02".to_string(),
        "HTTP/1.1 502 Bad Gateway\r\nx-relay-error: true\r\nContent-Length: 2\r\n\r\n{}".to_string(),
        "HTTP/1.1 200 OK\r\nContent-Type: image/webp\r\nContent-Length: 4\r\n\r\nRIFF".to_string(),
        json_response("200 OK", "{\"signedURL\":\"/object/sign/img/a.png?token=t\"}"),
    ]);
    let client = Client::new(url.as_str(), "sb_publishable_abc").unwrap();
    let options = InvokeOptions::default()
        .bytes(vec![9, 8, 7], "application/octet-stream")
        .header("x-custom", "yes")
        .region(FunctionRegion::EuWest2)
        .timeout_seconds(5);
    let reply = client
        .functions()
        .invoke_with_options("resize", &options)
        .unwrap();
    assert_eq!(reply.body, vec![0, 1, 2]);
    let request = seen.recv().unwrap();
    assert_eq!(
        request.request_line(),
        "POST /functions/v1/resize?forceFunctionRegion=eu-west-2 HTTP/1.1"
    );
    assert!(request.has_header("x-region: eu-west-2"));
    assert!(request.has_header("x-custom: yes"));
    assert_eq!(request.body, vec![9, 8, 7]);

    let relay = client
        .functions()
        .invoke_with_options(
            "resize",
            &InvokeOptions::default().method(crate::http::Method::Post),
        )
        .unwrap_err();
    assert_eq!(relay.code(), Some("relay_error"));
    seen.recv().unwrap();

    let transform = crate::TransformOptions::new()
        .width(100)
        .height(80)
        .resize("contain")
        .quality(70);
    let images = client.storage().from("img");
    assert_eq!(
        images.download_with("a.png", &transform).unwrap(),
        b"RIFF".to_vec()
    );
    assert_eq!(
        seen.recv().unwrap().request_line(),
        "GET /storage/v1/render/image/authenticated/img/a.png?width=100&height=80&resize=contain&quality=70 HTTP/1.1"
    );
    assert_eq!(
        images.public_url_with("a.png", &transform),
        format!(
            "{}/storage/v1/render/image/public/img/a.png?width=100&height=80&resize=contain&quality=70",
            url
        )
    );
    let signed = images
        .create_signed_url_with("a.png", 60, Some(&transform), Some("pic.png"))
        .unwrap();
    assert!(signed.ends_with("/storage/v1/object/sign/img/a.png?token=t&download=pic.png"));
    let request = seen.recv().unwrap();
    assert_eq!(
        Json::parse_bytes(request.body.as_slice()).unwrap(),
        Json::parse("{\"expiresIn\":60,\"transform\":{\"width\":100,\"height\":80,\"resize\":\"contain\",\"quality\":70}}").unwrap()
    );
}

#[test]
fn calls_the_management_api() {
    let (url, seen) = serve(vec![
        json_response("200 OK", "[{\"id\":\"abc\",\"name\":\"app\"}]"),
        json_response(
            "201 Created",
            "{\"id\":\"k1\",\"type\":\"secret\",\"api_key\":\"sb_secret_new\"}",
        ),
        json_response("201 Created", "[{\"n\":1}]"),
        json_response("401 Unauthorized", "{\"message\":\"Unauthorized\"}"),
    ]);
    let management = crate::ManagementClient::with_base(
        url.as_str(),
        "sbp_token",
        crate::ClientOptions::default(),
    )
    .unwrap();
    assert!(!format!("{:?}", management).contains("sbp_token"));
    let projects = management.list_projects().unwrap();
    assert_eq!(
        projects.at(0).unwrap().str_field("id").as_deref(),
        Some("abc")
    );
    let request = seen.recv().unwrap();
    assert_eq!(request.request_line(), "GET /v1/projects HTTP/1.1");
    assert!(request.has_header("Authorization: Bearer sbp_token"));
    assert!(!request.head.to_ascii_lowercase().contains("apikey"));

    let key = management
        .create_api_key("abc", crate::ApiKeyType::Secret, "ci", None)
        .unwrap();
    assert_eq!(key.str_field("type").as_deref(), Some("secret"));
    let request = seen.recv().unwrap();
    assert_eq!(
        request.request_line(),
        "POST /v1/projects/abc/api-keys HTTP/1.1"
    );
    assert_eq!(
        String::from_utf8_lossy(&request.body),
        "{\"type\":\"secret\",\"name\":\"ci\"}"
    );

    let rows = management.run_query("abc", "select 1 as n").unwrap();
    assert_eq!(rows, Json::parse("[{\"n\":1}]").unwrap());
    assert_eq!(
        seen.recv().unwrap().request_line(),
        "POST /v1/projects/abc/database/query HTTP/1.1"
    );
    assert_eq!(
        management.list_organizations().unwrap_err().status(),
        Some(401)
    );
}

#[test]
fn broadcasts_over_http() {
    let (url, seen) = serve(vec![
        "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\n\r\n".to_string(),
    ]);
    let client = Client::new(url.as_str(), "sb_secret_abc").unwrap();
    client
        .realtime()
        .broadcast_http(&[("room", "ping", Json::object().set("n", 1))], false)
        .unwrap();
    let request = seen.recv().unwrap();
    assert_eq!(
        request.request_line(),
        "POST /realtime/v1/api/broadcast HTTP/1.1"
    );
    assert_eq!(
        String::from_utf8_lossy(&request.body),
        "{\"messages\":[{\"topic\":\"room\",\"event\":\"ping\",\"payload\":{\"n\":1},\"private\":false}]}"
    );
}

fn body_of(request: &Seen) -> Json {
    Json::parse_bytes(request.body.as_slice()).unwrap()
}

#[test]
fn signs_in_every_other_way() {
    use crate::{AuthOptions, OtpType, PhoneChannel, PhoneOtpType, SsoProvider};
    let session = session_json("jwt", "r", 4_000_000_000);
    let answer = json_response("200 OK", session.as_str());
    let empty = json_response("200 OK", "{}");
    let (url, seen) = serve(vec![
        answer.clone(), // phone sign-up
        answer.clone(), // phone and password
        empty.clone(),  // phone code
        answer.clone(), // checking it
        answer.clone(), // token hash
        answer.clone(), // ID token
        answer.clone(), // web3
        json_response("200 OK", "{\"url\":\"https://idp.example.com/saml\"}"),
        empty.clone(), // resend
        empty.clone(), // resend to a phone
        empty,         // reauthenticate
        answer,        // password with a CAPTCHA
    ]);
    let auth = Client::new(url.as_str(), "anon").unwrap().auth();
    let none = AuthOptions::new();
    let expect = |line: &str, body: &str| {
        let request = seen.recv().unwrap();
        assert_eq!(request.request_line(), format!("{} HTTP/1.1", line));
        if body.is_empty() {
            assert!(request.body.is_empty());
        } else {
            assert_eq!(body_of(&request), Json::parse(body).unwrap(), "{}", line);
        }
        request
    };

    auth.sign_up_with_phone("+471", "pw", PhoneChannel::Whatsapp, &none)
        .unwrap()
        .session
        .unwrap();
    expect(
        "POST /auth/v1/signup",
        "{\"phone\":\"+471\",\"password\":\"pw\",\"channel\":\"whatsapp\",\"data\":{}}",
    );
    auth.sign_in_with_phone("+471", "pw").unwrap();
    expect(
        "POST /auth/v1/token?grant_type=password",
        "{\"phone\":\"+471\",\"password\":\"pw\"}",
    );
    auth.send_phone_otp(
        "+471",
        PhoneChannel::Sms,
        &none.clone().existing_users_only(),
    )
    .unwrap();
    expect(
        "POST /auth/v1/otp",
        "{\"phone\":\"+471\",\"channel\":\"sms\",\"create_user\":false}",
    );
    auth.verify_phone_otp("+471", "123456", PhoneOtpType::Sms)
        .unwrap();
    expect(
        "POST /auth/v1/verify",
        "{\"phone\":\"+471\",\"token\":\"123456\",\"type\":\"sms\"}",
    );
    auth.verify_token_hash("h", OtpType::Recovery).unwrap();
    expect(
        "POST /auth/v1/verify",
        "{\"token_hash\":\"h\",\"type\":\"recovery\"}",
    );
    auth.sign_in_with_id_token("google", "id", Some("at"), Some("n"))
        .unwrap();
    expect(
        "POST /auth/v1/token?grant_type=id_token",
        "{\"provider\":\"google\",\"id_token\":\"id\",\"access_token\":\"at\",\"nonce\":\"n\"}",
    );
    auth.sign_in_with_web3("ethereum", "msg", "0xsig").unwrap();
    expect(
        "POST /auth/v1/token?grant_type=web3",
        "{\"chain\":\"ethereum\",\"message\":\"msg\",\"signature\":\"0xsig\"}",
    );
    let target = auth
        .sign_in_with_sso(
            &SsoProvider::Domain("example.com".to_string()),
            &none.clone().redirect_to("https://app/cb"),
        )
        .unwrap();
    assert_eq!(target, "https://idp.example.com/saml");
    expect(
        "POST /auth/v1/sso",
        "{\"skip_http_redirect\":true,\"domain\":\"example.com\",\"redirect_to\":\"https://app/cb\"}",
    );
    auth.resend(
        "a@b.c",
        OtpType::Signup,
        &none.clone().redirect_to("https://app/?a=1"),
    )
    .unwrap();
    expect(
        "POST /auth/v1/resend?redirect_to=https%3A%2F%2Fapp%2F%3Fa%3D1",
        "{\"email\":\"a@b.c\",\"type\":\"signup\"}",
    );
    auth.resend_to_phone("+471", PhoneOtpType::PhoneChange, &none)
        .unwrap();
    expect(
        "POST /auth/v1/resend",
        "{\"phone\":\"+471\",\"type\":\"phone_change\"}",
    );
    auth.reauthenticate("user-token").unwrap();
    let request = expect("GET /auth/v1/reauthenticate", "");
    assert!(request.has_header("Authorization: Bearer user-token"));
    auth.sign_in_with("a@b.c", "pw", &none.captcha_token("c"))
        .unwrap();
    expect(
        "POST /auth/v1/token?grant_type=password",
        "{\"email\":\"a@b.c\",\"password\":\"pw\",\"gotrue_meta_security\":{\"captcha_token\":\"c\"}}",
    );
}

#[test]
fn emails_carry_redirects_captchas_and_pkce() {
    use crate::AuthOptions;
    let empty = json_response("200 OK", "{}");
    let (url, seen) = serve(vec![
        empty.clone(),
        empty,
        json_response(
            "200 OK",
            "{\"id\":\"u\",\"email\":\"a@b.c\",\"phone\":\"\"}",
        ),
    ]);
    let auth = Client::new(url.as_str(), "anon").unwrap().auth();
    // The example of RFC 7636.
    let options = AuthOptions::new()
        .redirect_to("https://app/cb")
        .captcha_token("c")
        .pkce("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk");
    let shared = "\"code_challenge\":\"E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM\",\"code_challenge_method\":\"s256\"";
    let captcha = "\"gotrue_meta_security\":{\"captcha_token\":\"c\"}";
    let redirect = "?redirect_to=https%3A%2F%2Fapp%2Fcb HTTP/1.1";
    assert!(!format!("{:?}", options).contains("dBjf"));

    auth.send_magic_link_with("a@b.c", &options).unwrap();
    let request = seen.recv().unwrap();
    assert_eq!(
        request.request_line(),
        format!("POST /auth/v1/otp{}", redirect)
    );
    assert_eq!(
        body_of(&request).to_json_string(),
        format!(
            "{{\"email\":\"a@b.c\",{},\"create_user\":true,{}}}",
            shared, captcha
        )
    );
    auth.reset_password_for_email_with("a@b.c", &options)
        .unwrap();
    let request = seen.recv().unwrap();
    assert_eq!(
        request.request_line(),
        format!("POST /auth/v1/recover{}", redirect)
    );
    assert_eq!(
        body_of(&request).to_json_string(),
        format!("{{\"email\":\"a@b.c\",{},{}}}", shared, captcha)
    );
    let signed_up = auth
        .sign_up_with(
            "a@b.c",
            "pw",
            &options.data(Json::object().set("nickname", "ana")),
        )
        .unwrap();
    assert!(signed_up.session.is_none());
    assert_eq!(signed_up.user.phone(), None);
    let request = seen.recv().unwrap();
    assert_eq!(
        request.request_line(),
        format!("POST /auth/v1/signup{}", redirect)
    );
    assert_eq!(
        body_of(&request).to_json_string(),
        format!(
            "{{\"email\":\"a@b.c\",\"password\":\"pw\",{},\"data\":{{\"nickname\":\"ana\"}},{}}}",
            shared, captcha
        )
    );
}

#[test]
fn limits_buckets_and_moves_between_them() {
    use crate::BucketOptions;
    let (url, seen) = serve(vec![
        json_response("200 OK", "{\"name\":\"a\"}"),
        json_response("200 OK", "{\"message\":\"Successfully updated\"}"),
        json_response("200 OK", "{\"Key\":\"b/y\"}"),
        json_response("200 OK", "{\"message\":\"Successfully moved\"}"),
        json_response("200 OK", "{\"url\":\"/object/upload/sign/a/x?token=t\"}"),
    ]);
    let storage = Client::new(url.as_str(), "service").unwrap().storage();
    storage
        .create_bucket_with(
            "a",
            &BucketOptions::new()
                .public(true)
                .file_size_limit(1024)
                .allow_mime_type("image/*"),
        )
        .unwrap();
    assert_eq!(
        body_of(&seen.recv().unwrap()).to_json_string(),
        "{\"id\":\"a\",\"name\":\"a\",\"public\":true,\"file_size_limit\":1024,\"allowed_mime_types\":[\"image/*\"]}"
    );
    storage
        .update_bucket_with("a", &BucketOptions::new())
        .unwrap();
    let request = seen.recv().unwrap();
    assert_eq!(request.request_line(), "PUT /storage/v1/bucket/a HTTP/1.1");
    assert_eq!(
        body_of(&request).to_json_string(),
        "{\"id\":\"a\",\"name\":\"a\",\"public\":false,\"file_size_limit\":null,\"allowed_mime_types\":null}"
    );

    let files = storage.from("a");
    assert_eq!(files.copy_to_bucket("x", "b", "y").unwrap(), "b/y");
    let request = seen.recv().unwrap();
    assert_eq!(
        request.request_line(),
        "POST /storage/v1/object/copy HTTP/1.1"
    );
    let body = "{\"bucketId\":\"a\",\"sourceKey\":\"x\",\"destinationKey\":\"y\",\"destinationBucket\":\"b\"}";
    assert_eq!(body_of(&request).to_json_string(), body);
    files.move_to_bucket("x", "b", "y").unwrap();
    let request = seen.recv().unwrap();
    assert_eq!(
        request.request_line(),
        "POST /storage/v1/object/move HTTP/1.1"
    );
    assert_eq!(body_of(&request).to_json_string(), body);

    files.create_signed_upload_url_with("x", true).unwrap();
    assert!(seen.recv().unwrap().has_header("x-upsert: true"));
}
