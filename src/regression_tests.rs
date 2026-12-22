//! One test per bug that was found by review, so none comes back.

use crate::json::FromJson;
use crate::mock_tests::{
    Seen, json_response, mock_realtime, serve, session_json, ws_client, ws_message,
};
use crate::realtime::RealtimeOptions;
use crate::session::{AuthEvent, Phase};
use crate::storage::RESUMABLE_CHUNK_BYTES;
use crate::{
    CancelToken, ChannelConfig, Client, ClientOptions, Error, FileOptions, Json, MemoryStore,
    RealtimeEvent, Session, SessionManager, SessionStore, SignOutScope,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

const SECOND: Duration = Duration::from_secs(1);

fn session(token: &str, refresh: &str, expires_at: u64) -> Session {
    let text = session_json(token, refresh, expires_at);
    Session::from_json(&Json::parse(text.as_str()).unwrap()).unwrap()
}

// ------------------------------------------------------------ realtime

#[test]
fn sending_while_disconnected_does_not_put_off_the_reconnect() {
    let mock = mock_realtime(vec![(Vec::new(), true), (Vec::new(), false)]);
    let options = RealtimeOptions {
        heartbeat_interval: Duration::from_secs(20),
        reply_timeout: Duration::from_secs(5),
        // Were a failed send to count as another dropped link, the second
        // delay would apply, and this test would time out.
        reconnect_delays: vec![Duration::from_millis(100), Duration::from_secs(60)],
    };
    let mut realtime = ws_client(&mock).realtime().connect_with(options).unwrap();
    realtime.join("room", ChannelConfig::default()).unwrap();
    while realtime.is_connected() {
        realtime
            .next_event(Some(Duration::from_millis(20)))
            .unwrap();
    }
    for _ in 0..10 {
        assert!(realtime.broadcast("room", "x", Json::object()).is_err());
    }
    let started = Instant::now();
    let mut disconnects = 0;
    loop {
        assert!(started.elapsed() < 5 * SECOND, "never reconnected");
        match realtime
            .next_event(Some(Duration::from_millis(50)))
            .unwrap()
        {
            Some(RealtimeEvent::Reconnected) => break,
            Some(RealtimeEvent::Disconnected { .. }) => disconnects += 1,
            _ => {}
        }
    }
    assert!(disconnects <= 1, "{} Disconnected events", disconnects);
}

#[test]
fn a_channel_that_the_server_drops_is_joined_again() {
    let mock = mock_realtime(vec![(
        vec![ws_message("room", "phx_error", Json::object())],
        false,
    )]);
    let options = RealtimeOptions {
        reconnect_delays: vec![Duration::from_millis(50)],
        ..RealtimeOptions::default()
    };
    let mut realtime = ws_client(&mock).realtime().connect_with(options).unwrap();
    realtime.join("room", ChannelConfig::default()).unwrap();
    let started = Instant::now();
    let mut subscribed = 0;
    let mut errors = 0;
    while subscribed < 2 {
        assert!(started.elapsed() < 5 * SECOND, "never joined again");
        match realtime
            .next_event(Some(Duration::from_millis(50)))
            .unwrap()
        {
            Some(RealtimeEvent::Subscribed { .. }) => subscribed += 1,
            Some(RealtimeEvent::ChannelError { .. }) => errors += 1,
            _ => {}
        }
    }
    assert_eq!(errors, 1);
}

#[test]
fn an_old_channel_error_does_not_fail_a_new_join() {
    let mock = mock_realtime(vec![(
        vec![ws_message("room", "phx_error", Json::object())],
        false,
    )]);
    let mut realtime = ws_client(&mock).realtime().connect().unwrap();
    realtime.join("room", ChannelConfig::default()).unwrap();
    // Joining another channel reads the error for "room" into the queue.
    realtime.join("other", ChannelConfig::default()).unwrap();
    realtime.join("room", ChannelConfig::default()).unwrap();
}

#[test]
fn a_join_that_times_out_is_called_off() {
    let mock = mock_realtime(vec![(Vec::new(), false)]);
    let options = crate::RealtimeOptions {
        reply_timeout: Duration::from_millis(200),
        ..crate::RealtimeOptions::default()
    };
    let mut realtime = ws_client(&mock).realtime().connect_with(options).unwrap();
    let error = realtime
        .join("silent", ChannelConfig::default())
        .unwrap_err();
    assert_eq!(error, crate::Error::Timeout);
    // It isn't joined, and the server heard so.
    assert!(realtime.broadcast("silent", "x", Json::object()).is_err());
    let events: Vec<String> = (0..2)
        .map(|_| {
            mock.received
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .str_field("event")
                .unwrap()
        })
        .collect();
    assert_eq!(events, vec!["phx_join", "phx_leave"]);
}

#[test]
fn the_close_of_an_earlier_join_leaves_the_new_one_alone() {
    // Joining a topic twice makes Phoenix close the first join, by its ref.
    let close = Json::object()
        .set("topic", "realtime:room")
        .set("event", "phx_close")
        .set("payload", Json::object())
        .set("ref", "an earlier join")
        .to_json_string();
    let mock = mock_realtime(vec![(vec![close], false)]);
    let mut realtime = ws_client(&mock).realtime().connect().unwrap();
    realtime.join("room", ChannelConfig::default()).unwrap();
    realtime
        .next_event(Some(Duration::from_millis(200)))
        .unwrap();
    assert_eq!(
        realtime
            .next_event(Some(Duration::from_millis(200)))
            .unwrap(),
        None
    );
    realtime.broadcast("room", "x", Json::object()).unwrap();
}

#[test]
fn polling_with_no_wait_still_reads_the_socket() {
    let payload = Json::object()
        .set("type", "broadcast")
        .set("event", "hi")
        .set("payload", Json::object());
    let mock = mock_realtime(vec![(
        vec![ws_message("room", "broadcast", payload)],
        false,
    )]);
    let mut realtime = ws_client(&mock).realtime().connect().unwrap();
    realtime.join("room", ChannelConfig::default()).unwrap();
    let started = Instant::now();
    loop {
        assert!(started.elapsed() < 3 * SECOND, "the broadcast never came");
        match realtime.next_event(Some(Duration::from_secs(0))).unwrap() {
            Some(RealtimeEvent::Broadcast { event, .. }) => {
                assert_eq!(event, "hi");
                break;
            }
            Some(_) => {}
            None => thread::sleep(Duration::from_millis(5)),
        }
    }
}

// ------------------------------------------------------------ sessions

#[test]
fn a_listener_may_use_the_manager() {
    let client = Client::new("http://127.0.0.1:9", "anon").unwrap();
    let manager = Arc::new(SessionManager::new(client, Arc::new(MemoryStore::new())).unwrap());
    let (sender, receiver) = mpsc::channel();
    let sender = Mutex::new(sender);
    let inner = manager.clone();
    manager.on_change(move |event, _| {
        let token = inner.session().map(|session| session.access_token);
        sender
            .lock()
            .unwrap()
            .send((event, token, inner.phase()))
            .unwrap();
    });
    let worker = manager.clone();
    thread::spawn(move || {
        worker
            .set_session(session("t", "r", 4_000_000_000))
            .unwrap()
    });
    let heard = receiver.recv_timeout(3 * SECOND).expect("a deadlock");
    assert_eq!(
        heard,
        (AuthEvent::SignedIn, Some("t".to_string()), Phase::Active)
    );
}

/// A store whose disk can be full.
struct Flaky {
    inner: MemoryStore,
    full: AtomicBool,
}

impl SessionStore for Flaky {
    fn load(&self) -> crate::Result<Option<Session>> {
        self.inner.load()
    }
    fn save(&self, session: &Session) -> crate::Result<()> {
        if self.full.load(Ordering::SeqCst) {
            return Err(Error::Io("disk full".to_string()));
        }
        self.inner.save(session)
    }
    fn clear(&self) -> crate::Result<()> {
        if self.full.load(Ordering::SeqCst) {
            return Err(Error::Io("disk full".to_string()));
        }
        self.inner.clear()
    }
}

#[test]
fn a_refreshed_token_survives_a_store_that_fails() {
    // Auth has already retired "r1" when the save fails, so losing "r2"
    // would sign the user out.
    let (url, _seen) = serve(vec![json_response(
        "200 OK",
        session_json("fresh", "r2", 4_000_000_000).as_str(),
    )]);
    let client = Client::new(url.as_str(), "anon").unwrap();
    let store = Arc::new(Flaky {
        inner: MemoryStore::new(),
        full: AtomicBool::new(false),
    });
    let manager = SessionManager::new(client, store.clone()).unwrap();
    manager.set_session(session("stale", "r1", 10)).unwrap();

    store.full.store(true, Ordering::SeqCst);
    assert_eq!(manager.access_token().unwrap(), "fresh");
    assert_eq!(manager.session().unwrap().refresh_token, "r2");

    // Once there is room again, the next use saves it.
    store.full.store(false, Ordering::SeqCst);
    assert_eq!(manager.access_token().unwrap(), "fresh");
    assert_eq!(store.load().unwrap().unwrap().refresh_token, "r2");
}

#[test]
fn signing_out_forgets_the_session_even_if_the_store_fails() {
    let (url, _seen) = serve(vec!["HTTP/1.1 204 No Content\r\n\r\n".to_string()]);
    let client = Client::new(url.as_str(), "anon").unwrap();
    let store = Arc::new(Flaky {
        inner: MemoryStore::new(),
        full: AtomicBool::new(false),
    });
    let manager = SessionManager::new(client, store.clone()).unwrap();
    manager
        .set_session(session("t", "r", 4_000_000_000))
        .unwrap();
    store.full.store(true, Ordering::SeqCst);
    assert!(manager.sign_out(SignOutScope::Local).is_err());
    assert_eq!(manager.session(), None);
    assert_eq!(manager.phase(), Phase::SignedOut);
}

#[test]
fn signing_out_other_devices_keeps_this_session() {
    let (url, seen) = serve(vec!["HTTP/1.1 204 No Content\r\n\r\n".to_string()]);
    let client = Client::new(url.as_str(), "anon").unwrap();
    let manager = SessionManager::new(client, Arc::new(MemoryStore::new())).unwrap();
    manager
        .set_session(session("t", "r", 4_000_000_000))
        .unwrap();
    manager.sign_out(SignOutScope::Others).unwrap();
    assert_eq!(
        seen.recv().unwrap().request_line(),
        "POST /auth/v1/logout?scope=others HTTP/1.1"
    );
    assert_eq!(manager.phase(), Phase::Active);
    assert_eq!(manager.session().unwrap().access_token, "t");
}

// ------------------------------------------------------------ resumable uploads

const CREATED: &str = "HTTP/1.1 201 Created\r\nLocation: /storage/v1/upload/resumable/abc\r\nContent-Length: 0\r\n\r\n";

fn patched(offset: usize) -> String {
    format!(
        "HTTP/1.1 204 No Content\r\nUpload-Offset: {}\r\n\r\n",
        offset
    )
}

fn upload(responses: Vec<String>, data: &[u8]) -> (crate::Result<String>, mpsc::Receiver<Seen>) {
    let (url, seen) = serve(responses);
    let client = Client::new(url.as_str(), "anon").unwrap();
    let mut reader = std::io::Cursor::new(data.to_vec());
    let result = client.storage().from("b").upload_resumable(
        "f",
        &mut reader,
        data.len() as u64,
        &FileOptions::new("text/plain"),
    );
    (result, seen)
}

#[test]
fn a_partly_accepted_chunk_is_filled_up_again() {
    let chunk = RESUMABLE_CHUNK_BYTES;
    let data: Vec<u8> = (0..chunk + 300).map(|index| (index % 253) as u8).collect();
    let (result, seen) = upload(
        vec![CREATED.to_string(), patched(400), patched(data.len())],
        data.as_slice(),
    );
    result.unwrap();
    seen.recv().unwrap();
    assert!(seen.recv().unwrap().body == data[..chunk]);
    // Supabase takes only whole chunks before the last, so not a short one.
    let second = seen.recv().unwrap();
    assert!(second.has_header("Upload-Offset: 400"));
    assert!(second.body == data[400..]);
}

#[test]
fn an_upload_that_makes_no_progress_fails() {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let (result, _seen) = upload(
            vec![CREATED.to_string(), patched(0), patched(0), patched(0)],
            b"hello",
        );
        sender.send(result).unwrap();
    });
    let result = receiver.recv_timeout(5 * SECOND).expect("it loops");
    assert!(matches!(result, Err(Error::Protocol(_))), "{:?}", result);
}

// ------------------------------------------------------------ requests

#[test]
fn a_url_can_not_smuggle_headers() {
    for text in [
        "http://h/a b",
        "http://h/a\r\nX-Evil: 1",
        "http://h\r\nX-Evil: 1",
        "http://h/\u{7f}",
    ] {
        assert!(crate::url::Url::parse(text).is_err(), "accepted {:?}", text);
    }
    assert!(Client::new("http://h\r\nX-Evil: 1", "anon").is_err());
}

#[test]
fn a_query_with_a_slash_is_not_part_of_the_host() {
    let url = crate::url::Url::parse("http://h?next=/home").unwrap();
    assert_eq!(url.host, "h");
    assert_eq!(url.target, "/?next=/home");
    let url = crate::url::Url::parse("http://h/a#part").unwrap();
    assert_eq!(url.target, "/a");
}

#[test]
fn a_header_that_can_not_be_sent_is_an_error() {
    // Dropped silently, this would have queried the default schema.
    let client = Client::new("http://127.0.0.1:9", "anon").unwrap();
    let error = client
        .from("todos")
        .select("*")
        .schema("private\n")
        .execute()
        .unwrap_err();
    assert!(
        matches!(&error, Error::InvalidInput(why) if why.contains("Accept-Profile")),
        "{:?}",
        error
    );
    // The value may be a secret, so the message must not repeat it.
    let error = client
        .with_auth("secret-token\n")
        .from("todos")
        .select("*")
        .execute()
        .unwrap_err();
    assert!(!error.to_string().contains("secret-token"), "{}", error);
}

#[test]
fn a_key_with_a_stray_newline_still_works() {
    let (url, seen) = serve(vec![json_response("200 OK", "[]")]);
    let client = Client::new(url.as_str(), "sb_secret_abc\n").unwrap();
    client.from("todos").select("*").execute().unwrap();
    assert!(seen.recv().unwrap().has_header("apikey: sb_secret_abc"));
}

#[test]
fn cancelling_interrupts_the_wait_before_a_retry() {
    let (url, _seen) = serve(vec![
        "HTTP/1.1 503 Service Unavailable\r\nRetry-After: 4\r\nContent-Length: 0\r\n\r\n"
            .to_string(),
        json_response("200 OK", "[]"),
    ]);
    let client = Client::with_options(url.as_str(), "anon", ClientOptions::default()).unwrap();
    let token = CancelToken::new();
    let canceller = token.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(200));
        canceller.cancel();
    });
    let started = Instant::now();
    let result = client
        .from("todos")
        .select("*")
        .cancel_with(&token)
        .execute();
    assert_eq!(result.unwrap_err(), Error::Cancelled);
    assert!(started.elapsed() < 2 * SECOND, "{:?}", started.elapsed());
}
