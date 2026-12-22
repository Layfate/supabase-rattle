//! Tests against a real Supabase stack (`supabase start` with the project in
//! `supabase/`). They do nothing unless `SUPABASE_INTEGRATION=1`, so a plain
//! `cargo test` stays offline. CI runs them; see `.github/workflows/ci.yml`.
//!
//! Environment: `SUPABASE_URL`, and at least one of each pair:
//! `SUPABASE_PUBLISHABLE_KEY` / `SUPABASE_ANON_KEY` (the public key) and
//! `SUPABASE_SECRET_KEY` / `SUPABASE_SERVICE_ROLE_KEY` (the admin key).

use crate::{Client, Error, FileOptions, Json};
use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) struct Stack {
    pub url: String,
    /// Publishable keys if the stack has them, else legacy anon keys.
    pub public_keys: Vec<String>,
    /// Secret keys if the stack has them, else legacy service-role keys.
    pub admin_keys: Vec<String>,
}

fn var(name: &str) -> Option<String> {
    match std::env::var(name) {
        Ok(value) if !value.trim().is_empty() => Some(value.trim().to_string()),
        _ => None,
    }
}

/// The stack, or `None` to skip.
pub(crate) fn stack() -> Option<Stack> {
    var("SUPABASE_INTEGRATION")?;
    let url = var("SUPABASE_URL").expect("SUPABASE_URL");
    let mut public_keys = Vec::new();
    let mut admin_keys = Vec::new();
    for name in ["SUPABASE_PUBLISHABLE_KEY", "SUPABASE_ANON_KEY"] {
        if let Some(key) = var(name) {
            public_keys.push(key);
        }
    }
    for name in ["SUPABASE_SECRET_KEY", "SUPABASE_SERVICE_ROLE_KEY"] {
        if let Some(key) = var(name) {
            admin_keys.push(key);
        }
    }
    assert!(!public_keys.is_empty(), "no public key");
    assert!(!admin_keys.is_empty(), "no admin key");
    Some(Stack {
        url,
        public_keys,
        admin_keys,
    })
}

impl Stack {
    pub fn public(&self) -> Client {
        Client::new(self.url.as_str(), self.public_keys[0].as_str()).unwrap()
    }

    pub fn admin(&self) -> Client {
        Client::new(self.url.as_str(), self.admin_keys[0].as_str()).unwrap()
    }
}

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// A name that no other test run has used.
pub(crate) fn unique(prefix: &str) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!(
        "{}{}{}",
        prefix,
        nanos,
        COUNTER.fetch_add(1, Ordering::SeqCst)
    )
}

pub(crate) fn new_user(client: &Client) -> (String, crate::Session) {
    let email = format!("{}@example.com", unique("user"));
    let signed_up = client
        .auth()
        .sign_up(email.as_str(), "a-long-test-password-1")
        .unwrap();
    let session = signed_up
        .session
        .expect("the local stack confirms email at once");
    (email, session)
}

#[test]
fn every_key_kind_reads_and_writes() {
    let stack = match stack() {
        Some(stack) => stack,
        None => return,
    };
    let mut keys = stack.public_keys.clone();
    keys.extend(stack.admin_keys.clone());
    for key in keys.iter() {
        let client = Client::new(stack.url.as_str(), key.as_str()).unwrap();
        let body = unique("note");
        let inserted = client
            .from("notes")
            .insert(Json::object().set("body", body.as_str()))
            .select("id,body")
            .single()
            .execute()
            .unwrap_or_else(|error| panic!("{:?} key: {}", client.key_kind(), error));
        assert_eq!(inserted.str_field("body"), Some(body.clone()));
        let id = inserted.get("id").unwrap().to_json_string();

        let found = client
            .from("notes")
            .select("body")
            .eq("id", id.as_str())
            .maybe_single()
            .execute()
            .unwrap();
        assert_eq!(found.str_field("body"), Some(body));

        client
            .from("notes")
            .delete()
            .eq("id", id.as_str())
            .execute()
            .unwrap();
    }
}

#[test]
fn queries_filter_order_count_and_page() {
    let stack = match stack() {
        Some(stack) => stack,
        None => return,
    };
    let client = stack.admin();
    let tag = unique("batch");
    let mut rows = Json::array();
    for score in 0..5 {
        rows = rows.push(
            Json::object()
                .set("body", format!("{}-{}", tag, score))
                .set("score", score)
                .set("meta", Json::object().set("tag", tag.as_str())),
        );
    }
    client
        .from("notes")
        .insert(rows)
        .returning_minimal()
        .execute()
        .unwrap();

    let pattern = format!("{}-%", tag);
    let (page, total) = client
        .from("notes")
        .select("score")
        .like("body", pattern.as_str())
        .gte("score", "1")
        .order("score", false)
        .range(0, 1)
        .count_exact()
        .execute_with_count()
        .unwrap();
    assert_eq!(total, Some(4));
    assert_eq!(page, Json::parse("[{\"score\":4},{\"score\":3}]").unwrap());

    let (_, total) = client
        .from("notes")
        .like("body", pattern.as_str())
        .count_exact()
        .head()
        .execute_with_count()
        .unwrap();
    assert_eq!(total, Some(5));

    let csv = client
        .from("notes")
        .select("score")
        .like("body", pattern.as_str())
        .order("score", true)
        .csv()
        .execute_text()
        .unwrap();
    assert_eq!(csv.trim(), "score\n0\n1\n2\n3\n4");

    let filter = format!("meta->>tag.eq.{}", tag);
    let rows = client
        .from("notes")
        .select("score")
        .or("score.eq.0,score.eq.4")
        .filter("meta->>tag", "eq", tag.as_str())
        .execute()
        .unwrap();
    assert_eq!(rows.as_array().unwrap().len(), 2, "{}", filter);

    client
        .from("notes")
        .delete()
        .like("body", pattern.as_str())
        .execute()
        .unwrap();
}

#[test]
fn reports_postgrest_errors_with_codes() {
    let stack = match stack() {
        Some(stack) => stack,
        None => return,
    };
    let error = stack
        .admin()
        .from("no_such_table")
        .select("*")
        .execute()
        .unwrap_err();
    match error {
        Error::Api(api) => {
            assert_eq!(api.status, 404);
            assert!(api.code.is_some(), "{:?}", api);
        }
        other => panic!("unexpected {:?}", other),
    }
}

#[test]
fn calls_functions_and_other_schemas() {
    let stack = match stack() {
        Some(stack) => stack,
        None => return,
    };
    let client = stack.public();
    let sum = client
        .rpc("add_numbers", Json::object().set("a", 2).set("b", 40))
        .execute()
        .unwrap();
    assert_eq!(sum.as_i64(), Some(42));

    let versions = client
        .from("versions")
        .schema("api")
        .select("name")
        .order("id", true)
        .execute()
        .unwrap();
    assert_eq!(
        versions,
        Json::parse("[{\"name\":\"one\"},{\"name\":\"two\"}]").unwrap()
    );
}

#[test]
fn row_level_security_keeps_users_apart() {
    let stack = match stack() {
        Some(stack) => stack,
        None => return,
    };
    let public = stack.public();
    let (_, ana) = new_user(&public);
    let (_, ben) = new_user(&public);
    let as_ana = public.with_auth(ana.access_token.as_str());
    let as_ben = public.with_auth(ben.access_token.as_str());

    as_ana
        .from("todos")
        .insert(Json::object().set("title", "ana's secret"))
        .execute()
        .unwrap();

    let anas = as_ana.from("todos").select("title").execute().unwrap();
    assert_eq!(anas.as_array().unwrap().len(), 1);
    let bens = as_ben.from("todos").select("title").execute().unwrap();
    assert_eq!(bens, Json::array(), "Ben must not see Ana's rows");
    let anonymous = public.from("todos").select("title").execute().unwrap();
    assert_eq!(anonymous, Json::array(), "anon must not see any rows");

    // Ben can't write as Ana, nor change her rows.
    let spoof = as_ben
        .from("todos")
        .insert(
            Json::object()
                .set("title", "forged")
                .set("owner", ana.user.id.as_str()),
        )
        .execute();
    assert_eq!(spoof.unwrap_err().code(), Some("42501"));
    let changed = as_ben
        .from("todos")
        .update(Json::object().set("done", true))
        .eq("title", "ana's secret")
        .execute()
        .unwrap();
    assert_eq!(changed, Json::array());

    // The secret key bypasses RLS.
    let seen_by_admin = stack
        .admin()
        .from("todos")
        .select("title")
        .eq("owner", ana.user.id.as_str())
        .execute()
        .unwrap();
    assert_eq!(seen_by_admin.as_array().unwrap().len(), 1);
}

#[test]
fn signs_up_in_refreshes_and_out() {
    let stack = match stack() {
        Some(stack) => stack,
        None => return,
    };
    let client = stack.public();
    let (email, first) = new_user(&client);
    let auth = client.auth();

    let session = auth
        .sign_in(email.as_str(), "a-long-test-password-1")
        .unwrap();
    assert_eq!(session.user.email.as_deref(), Some(email.as_str()));

    let wrong = auth.sign_in(email.as_str(), "wrong-password").unwrap_err();
    assert_eq!(wrong.status(), Some(400));
    assert_eq!(wrong.code(), Some("invalid_credentials"));

    let refreshed = auth.refresh(session.refresh_token.as_str()).unwrap();
    assert_eq!(refreshed.user.id, first.user.id);

    let user = auth.user(refreshed.access_token.as_str()).unwrap();
    assert_eq!(user.id, first.user.id);

    let updated = auth
        .update_user(
            refreshed.access_token.as_str(),
            Json::object().set("data", Json::object().set("nickname", "ana")),
        )
        .unwrap();
    assert_eq!(
        updated
            .raw
            .get("user_metadata")
            .and_then(|meta| meta.str_field("nickname")),
        Some("ana".to_string())
    );

    auth.sign_out(refreshed.access_token.as_str()).unwrap();
    assert!(auth.refresh(refreshed.refresh_token.as_str()).is_err());
}

#[test]
fn administers_users() {
    let stack = match stack() {
        Some(stack) => stack,
        None => return,
    };
    let admin = stack.admin().auth().admin();
    let email = format!("{}@example.com", unique("admin"));
    let user = admin
        .create_user(
            Json::object()
                .set("email", email.as_str())
                .set("password", "a-long-test-password-1")
                .set("email_confirm", true),
        )
        .unwrap();
    assert_eq!(admin.get_user(user.id.as_str()).unwrap().email, Some(email));
    let listed = admin.list_users(1, 1000).unwrap();
    assert!(listed.iter().any(|each| each.id == user.id));
    admin.delete_user(user.id.as_str()).unwrap();
    assert_eq!(
        admin.get_user(user.id.as_str()).unwrap_err().status(),
        Some(404)
    );

    // The public key can't use the admin API.
    let refused = stack.public().auth().admin().list_users(1, 10).unwrap_err();
    assert!(
        matches!(refused.status(), Some(401) | Some(403)),
        "{}",
        refused
    );
}

#[test]
fn stores_files() {
    let stack = match stack() {
        Some(stack) => stack,
        None => return,
    };
    let storage = stack.admin().storage();
    let bucket = unique("bucket");
    storage.create_bucket(bucket.as_str(), false).unwrap();
    let files = storage.from(bucket.as_str());

    let key = files
        .upload("dir/a.txt", b"hello", &FileOptions::new("text/plain"))
        .unwrap();
    assert_eq!(key, format!("{}/dir/a.txt", bucket));
    assert_eq!(files.download("dir/a.txt").unwrap(), b"hello".to_vec());
    assert!(files.exists("dir/a.txt").unwrap());
    assert!(!files.exists("dir/missing.txt").unwrap());

    files.copy_file("dir/a.txt", "dir/b.txt").unwrap();
    files.move_file("dir/b.txt", "dir/c.txt").unwrap();
    let listed = files.list("dir", 100, 0).unwrap();
    let names: Vec<&str> = listed.iter().map(|file| file.name.as_str()).collect();
    assert_eq!(names, vec!["a.txt", "c.txt"]);

    let signed = files.create_signed_url("dir/a.txt", 60).unwrap();
    let response = crate::http::Request::new(crate::http::Method::Get, signed.as_str())
        .send()
        .unwrap();
    assert_eq!(response.body, b"hello".to_vec());

    let mut streamed = Vec::new();
    files.download_to("dir/c.txt", &mut streamed).unwrap();
    assert_eq!(streamed, b"hello".to_vec());

    files.remove(&["dir/a.txt", "dir/c.txt"]).unwrap();
    storage.delete_bucket(bucket.as_str()).unwrap();
}

#[test]
fn invokes_edge_functions() {
    let stack = match stack() {
        Some(stack) => stack,
        None => return,
    };
    let reply = stack
        .public()
        .functions()
        .invoke("hello", &Json::object().set("name", "Rattle"))
        .unwrap();
    assert_eq!(
        reply.json().unwrap().str_field("greeting").as_deref(),
        Some("Hi Rattle")
    );
}

/// A TOTP code (RFC 6238, SHA-1, 6 digits, 30 s) for a base32 secret.
fn totp(secret: &str, unix_time: u64) -> String {
    let mut bits: u64 = 0;
    let mut count = 0;
    let mut key = Vec::new();
    for character in secret.chars() {
        let value = match character {
            'A'..='Z' => character as u64 - 'A' as u64,
            '2'..='7' => character as u64 - '2' as u64 + 26,
            _ => continue,
        };
        bits = (bits << 5) | value;
        count += 5;
        if count >= 8 {
            count -= 8;
            key.push((bits >> count) as u8);
            bits &= (1 << count) - 1;
        }
    }
    let digest = crate::sha1::hmac_sha1(key.as_slice(), &(unix_time / 30).to_be_bytes());
    let offset = (digest[19] & 0x0f) as usize;
    let code = ((digest[offset] as u32 & 0x7f) << 24)
        | ((digest[offset + 1] as u32) << 16)
        | ((digest[offset + 2] as u32) << 8)
        | (digest[offset + 3] as u32);
    format!("{:06}", code % 1_000_000)
}

#[test]
fn computes_rfc_6238_codes() {
    // RFC 6238's SHA-1 vector, truncated to 6 digits.
    let secret = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
    assert_eq!(totp(secret, 59), "287082");
    assert_eq!(totp(secret, 1111111109), "081804");
}

#[test]
fn signs_in_anonymously_and_upgrades_with_mfa() {
    let stack = match stack() {
        Some(stack) => stack,
        None => return,
    };
    let client = stack.public();
    let auth = client.auth();
    let anonymous = auth.sign_in_anonymously(Json::object(), None).unwrap();
    assert!(anonymous.is_anonymous());
    assert_eq!(
        anonymous.claims().unwrap().str_field("role").as_deref(),
        Some("authenticated")
    );

    let (_, session) = new_user(&client);
    let token = session.access_token.as_str();
    let mfa = auth.mfa();
    let enrolled = mfa
        .enroll_totp(token, Some("test phone"), Some("rattle"))
        .unwrap();
    assert!(enrolled.uri.starts_with("otpauth://totp/"));
    let now = crate::sync::now_seconds();
    let upgraded = mfa
        .challenge_and_verify(
            token,
            enrolled.id.as_str(),
            totp(enrolled.secret.as_str(), now).as_str(),
        )
        .unwrap();
    let level = mfa.assurance_level(upgraded.access_token.as_str()).unwrap();
    assert_eq!(level.current, "aal2");
    assert!(level.methods.contains(&"totp".to_string()));
    let factors = mfa.list_factors(upgraded.access_token.as_str()).unwrap();
    assert!(
        factors
            .iter()
            .any(|factor| factor.id == enrolled.id && factor.is_verified())
    );
    mfa.unenroll(upgraded.access_token.as_str(), enrolled.id.as_str())
        .unwrap();
}

#[test]
fn session_manager_refreshes_against_auth() {
    let stack = match stack() {
        Some(stack) => stack,
        None => return,
    };
    let client = stack.public();
    let (email, _) = new_user(&client);
    let store = std::sync::Arc::new(crate::MemoryStore::new());
    // A margin past the token's whole life forces a refresh on every use.
    let manager = crate::SessionManager::new(client.clone(), store)
        .unwrap()
        .refresh_margin(1_000_000);
    let first = manager
        .sign_in(email.as_str(), "a-long-test-password-1")
        .unwrap();
    let token = manager.access_token().unwrap();
    assert_ne!(token, first.access_token);
    let rows = manager
        .client()
        .unwrap()
        .from("todos")
        .select("*")
        .execute()
        .unwrap();
    assert_eq!(rows, Json::array());
    manager.sign_out(crate::SignOutScope::Global).unwrap();
    assert!(manager.access_token().is_err());
}

#[test]
fn realtime_broadcasts_and_streams_changes() {
    use crate::{ChannelConfig, PostgresChanges, RealtimeEvent};
    use std::time::{Duration, Instant};
    let stack = match stack() {
        Some(stack) => stack,
        None => return,
    };
    let client = stack.admin();
    let topic = unique("room");
    let mut realtime = client.realtime().connect().unwrap();
    realtime
        .join(
            topic.as_str(),
            ChannelConfig::default()
                .broadcast_self(true)
                .presence_key("tester")
                .postgres_changes(PostgresChanges::all("public", Some("notes"))),
        )
        .unwrap();
    realtime
        .track(topic.as_str(), Json::object().set("status", "online"))
        .unwrap();
    realtime
        .broadcast(topic.as_str(), "ping", Json::object().set("n", 1))
        .unwrap();
    let body = unique("realtime");
    let insert = || {
        client
            .from("notes")
            .insert(Json::object().set("body", body.as_str()))
            .returning_minimal()
            .execute()
            .unwrap();
    };

    // Realtime says when the postgres_changes subscription is live, with a
    // "system" message; a row inserted before that isn't sent.
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut got_broadcast = false;
    let mut got_change = false;
    let mut got_presence = false;
    let mut inserted_at: Option<Instant> = None;
    let mut log = Vec::new();
    while Instant::now() < deadline && !(got_broadcast && got_change && got_presence) {
        let due = match inserted_at {
            Some(at) => at.elapsed() > Duration::from_secs(5),
            None => false,
        };
        if due {
            insert();
            inserted_at = Some(Instant::now());
        }
        let event = realtime
            .next_event(Some(Duration::from_millis(500)))
            .unwrap();
        if let Some(event) = &event {
            log.push(format!("{:?}", event));
        }
        match event {
            Some(RealtimeEvent::System { payload, .. }) => {
                let ready = payload.str_field("status").as_deref() == Some("ok")
                    && payload.str_field("extension").as_deref() == Some("postgres_changes");
                if ready && inserted_at.is_none() {
                    insert();
                    inserted_at = Some(Instant::now());
                }
            }
            Some(RealtimeEvent::Broadcast { event, payload, .. }) => {
                assert_eq!(event, "ping");
                assert_eq!(payload.get("n"), Some(&Json::from(1i64)));
                got_broadcast = true;
            }
            Some(RealtimeEvent::PostgresChange { change, .. }) => {
                if change.record.str_field("body") == Some(body.clone()) {
                    assert_eq!(change.event_type, "INSERT");
                    got_change = true;
                }
            }
            Some(RealtimeEvent::PresenceSync { .. }) => {
                got_presence = realtime
                    .presence(topic.as_str())
                    .map(|state| state.contains_key("tester"))
                    .unwrap_or(false)
                    || got_presence;
            }
            _ => {}
        }
        // No system message after 10 s: insert anyway.
        if inserted_at.is_none() && deadline - Instant::now() < Duration::from_secs(20) {
            insert();
            inserted_at = Some(Instant::now());
        }
    }
    let log = log.join("\n");
    assert!(got_broadcast, "no broadcast; events:\n{}", log);
    assert!(got_change, "no postgres change; events:\n{}", log);
    assert!(got_presence, "no presence; events:\n{}", log);
    client
        .from("notes")
        .delete()
        .eq("body", body.as_str())
        .execute()
        .unwrap();
    realtime.close().unwrap();
}

#[test]
fn uploads_resumably_to_storage() {
    let stack = match stack() {
        Some(stack) => stack,
        None => return,
    };
    let storage = stack.admin().storage();
    let bucket = unique("tus");
    storage.create_bucket(bucket.as_str(), false).unwrap();
    let files = storage.from(bucket.as_str());
    let data: Vec<u8> = (0..100_000u32).map(|index| (index % 253) as u8).collect();
    let mut reader = std::io::Cursor::new(data.clone());
    let key = files
        .upload_resumable(
            "big/data.bin",
            &mut reader,
            data.len() as u64,
            &FileOptions::new("application/octet-stream"),
        )
        .unwrap();
    assert_eq!(key, format!("{}/big/data.bin", bucket));
    assert_eq!(files.download("big/data.bin").unwrap(), data);
    files.remove(&["big/data.bin"]).unwrap();
    storage.delete_bucket(bucket.as_str()).unwrap();
}

#[test]
fn invokes_functions_with_options() {
    use crate::functions::{FunctionRegion, InvokeOptions};
    let stack = match stack() {
        Some(stack) => stack,
        None => return,
    };
    let functions = stack.public().functions();
    let reply = functions
        .invoke_with_options(
            "hello",
            &InvokeOptions::default()
                .json(Json::object().set("name", "Ana"))
                .header("x-custom", "yes")
                .region(FunctionRegion::UsEast1)
                .timeout_seconds(20),
        )
        .unwrap()
        .json()
        .unwrap();
    assert_eq!(reply.str_field("greeting").as_deref(), Some("Hi Ana"));
    assert_eq!(reply.str_field("custom").as_deref(), Some("yes"));
    assert_eq!(reply.str_field("region").as_deref(), Some("us-east-1"));

    let binary = functions
        .invoke_with_options(
            "hello",
            &InvokeOptions::default()
                .method(crate::http::Method::Get)
                .header("Accept", "application/octet-stream"),
        )
        .unwrap();
    assert_eq!(binary.body, vec![0, 1, 2, 254, 255]);
}

#[test]
fn generates_types_from_the_live_schema() {
    let stack = match stack() {
        Some(stack) => stack,
        None => return,
    };
    let openapi = crate::codegen::fetch_openapi(&stack.admin(), None).unwrap();
    let source = crate::codegen::generate(&openapi).unwrap();
    assert!(source.contains("pub struct Todos {"), "{}", source);
    assert!(source.contains("pub struct NotesInsert {"));
    assert!(source.contains("    pub title: String,\n"));
    // The generated file must match the one the typed example builds with.
    if let Ok(path) = std::env::var("SUPABASE_GENERATED_TYPES") {
        std::fs::write(path, source).unwrap();
    }
}

#[test]
fn typed_queries_round_trip() {
    use crate::typed::Table;
    struct Note {
        id: i64,
        body: String,
        score: i32,
    }
    struct NewNote {
        body: String,
        score: i32,
    }
    impl crate::FromJson for Note {
        fn from_json(json: &Json) -> crate::Result<Note> {
            Ok(Note {
                id: json.field("id")?,
                body: json.field("body")?,
                score: json.field("score")?,
            })
        }
    }
    impl crate::ToJson for Note {
        fn to_json(&self) -> Json {
            Json::object()
                .set("id", self.id)
                .set("body", self.body.as_str())
                .set("score", self.score)
        }
    }
    impl crate::ToJson for NewNote {
        fn to_json(&self) -> Json {
            Json::object()
                .set("body", self.body.as_str())
                .set("score", self.score)
        }
    }
    impl Table for Note {
        const NAME: &'static str = "notes";
        type Insert = NewNote;
    }
    let stack = match stack() {
        Some(stack) => stack,
        None => return,
    };
    let client = stack.admin();
    let body = unique("typed");
    let added = client
        .table::<Note>()
        .insert(&[
            NewNote {
                body: format!("{}-a", body),
                score: 3,
            },
            NewNote {
                body: format!("{}-b", body),
                score: 9,
            },
        ])
        .unwrap();
    assert_eq!(added.len(), 2);
    let pattern = format!("{}-%", body);
    let (page, total) = client
        .table::<Note>()
        .with(|query| query.like("body", pattern.as_str()))
        .order("score", false)
        .range(0, 0)
        .execute_page()
        .unwrap();
    assert_eq!(total, Some(2));
    assert_eq!(page[0].score, 9);
    let gone = client
        .table::<Note>()
        .with(|query| query.like("body", pattern.as_str()))
        .delete()
        .unwrap();
    assert_eq!(gone.len(), 2);
}

#[test]
fn newer_database_operations_work() {
    let stack = match stack() {
        Some(stack) => stack,
        None => return,
    };
    let client = stack.admin();
    let sum = client
        .rpc_get("add_numbers", &Json::object().set("a", 2).set("b", 40))
        .execute()
        .unwrap();
    assert_eq!(sum.as_i64(), Some(42));

    let tag = unique("newer");
    let added = client
        .from("notes")
        .returning_minimal()
        .insert(
            Json::array()
                .push(Json::object().set("body", format!("{} one", tag)))
                .push(Json::object().set("body", format!("{} two", tag))),
        )
        .execute()
        .unwrap();
    assert_eq!(added, Json::Null);

    let like = format!("{}%", tag);
    // Line breaks in a select, and columns that are null left out.
    let rows = client
        .from("notes")
        .select("id,\n   body, meta")
        .ilike_all_of("body", &[like.as_str(), "%ONE"])
        .strip_nulls()
        .execute()
        .unwrap();
    let row = rows.at(0).unwrap().clone();
    assert!(rows.at(1).is_none());
    assert!(
        row.get("body").is_some() && row.get("meta").is_none(),
        "{}",
        row
    );
    let matched = client
        .from("notes")
        .select("id")
        .matches_regex("body", format!("^{} t", tag).as_str())
        .execute()
        .unwrap();
    assert_eq!(matched.as_array().unwrap().len(), 1);

    // An existing row stays as it is. (The id of a note can't be chosen.)
    let versions = || client.from("versions").schema("api");
    let kept = versions()
        .upsert(Json::object().set("id", 1).set("name", "changed"))
        .ignore_duplicates()
        .execute()
        .unwrap();
    assert_eq!(kept, Json::array());
    let name = versions()
        .select("name")
        .eq("id", "1")
        .single()
        .execute()
        .unwrap();
    assert_eq!(name.str_field("name").as_deref(), Some("one"));

    // Two rows match, so a limit of one stops the delete.
    let refused = client
        .from("notes")
        .delete()
        .like("body", like.as_str())
        .max_affected(1)
        .execute()
        .unwrap_err();
    assert_eq!(refused.code(), Some("PGRST124"), "{}", refused);
    let deleted = client
        .from("notes")
        .delete()
        .like("body", like.as_str())
        .max_affected(2)
        .execute()
        .unwrap();
    assert_eq!(deleted.as_array().unwrap().len(), 2);
}

#[test]
fn signs_in_with_a_phone_and_a_token_hash() {
    use crate::{AuthOptions, OtpType, PhoneChannel, PhoneOtpType};
    let stack = match stack() {
        Some(stack) => stack,
        None => return,
    };
    // The number and its code are in supabase/config.toml, so no SMS is sent.
    let auth = stack.public().auth();
    auth.send_phone_otp("+4712345678", PhoneChannel::Sms, &AuthOptions::new())
        .unwrap();
    assert!(
        auth.verify_phone_otp("+4712345678", "000000", PhoneOtpType::Sms)
            .is_err()
    );
    let session = auth
        .verify_phone_otp("+4712345678", "123456", PhoneOtpType::Sms)
        .unwrap();
    assert_eq!(session.user.phone().as_deref(), Some("4712345678"));

    let (email, first) = new_user(&stack.public());
    let link = stack
        .admin()
        .auth()
        .admin()
        .generate_link("magiclink", email.as_str(), Json::object())
        .unwrap();
    let hash = match link.str_field("hashed_token") {
        Some(hash) => hash,
        None => link
            .get("properties")
            .and_then(|properties| properties.str_field("hashed_token"))
            .unwrap(),
    };
    let session = auth
        .verify_token_hash(hash.as_str(), OtpType::Magiclink)
        .unwrap();
    assert_eq!(session.user.id, first.user.id);

    // Not set up here, so Auth refuses them; but it knows the endpoints.
    for refused in [
        auth.sign_in_with_id_token("google", "not-a-token", None, None),
        auth.sign_in_with_web3("ethereum", "message", "0x00"),
    ] {
        let error = refused.unwrap_err();
        assert!(
            matches!(error.status(), Some(status) if (400..500).contains(&status) && status != 404 && status != 405),
            "{}",
            error
        );
    }
}

#[test]
fn enforces_bucket_limits_and_copies_across_buckets() {
    use crate::BucketOptions;
    let stack = match stack() {
        Some(stack) => stack,
        None => return,
    };
    let storage = stack.admin().storage();
    let (first, second) = (unique("limited"), unique("target"));
    let limits = BucketOptions::new()
        .file_size_limit(10)
        .allow_mime_type("text/plain");
    storage.create_bucket_with(first.as_str(), &limits).unwrap();
    storage.create_bucket(second.as_str(), false).unwrap();
    let files = storage.from(first.as_str());
    let text = FileOptions::new("text/plain");
    files.upload("a.txt", b"small", &text).unwrap();
    assert!(files.upload("b.txt", b"far too large", &text).is_err());
    assert!(
        files
            .upload("c.png", b"small", &FileOptions::new("image/png"))
            .is_err()
    );

    let key = files
        .copy_to_bucket("a.txt", second.as_str(), "copy.txt")
        .unwrap();
    assert_eq!(key, format!("{}/copy.txt", second));
    files
        .move_to_bucket("a.txt", second.as_str(), "moved.txt")
        .unwrap();
    assert!(!files.exists("a.txt").unwrap());
    let target = storage.from(second.as_str());
    assert_eq!(target.download("moved.txt").unwrap(), b"small".to_vec());

    // A signed upload that may replace the file.
    let signed = target
        .create_signed_upload_url_with("copy.txt", true)
        .unwrap();
    target
        .upload_to_signed_url("copy.txt", signed.token.as_str(), b"new", &text)
        .unwrap();
    assert_eq!(target.download("copy.txt").unwrap(), b"new".to_vec());

    target.remove(&["copy.txt", "moved.txt"]).unwrap();
    storage.delete_bucket(first.as_str()).unwrap();
    storage.delete_bucket(second.as_str()).unwrap();
}

#[test]
fn a_channel_can_be_joined_again() {
    use crate::{ChannelConfig, RealtimeEvent};
    use std::time::{Duration, Instant};
    let stack = match stack() {
        Some(stack) => stack,
        None => return,
    };
    let topic = unique("again");
    let mut realtime = stack.admin().realtime().connect().unwrap();
    realtime
        .join(topic.as_str(), ChannelConfig::default())
        .unwrap();
    realtime
        .join(
            topic.as_str(),
            ChannelConfig::default().broadcast_self(true),
        )
        .unwrap();
    // The server has closed the first join by now; the second one still works.
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut log = Vec::new();
    loop {
        assert!(Instant::now() < deadline, "no broadcast: {:?}", log);
        realtime
            .broadcast(topic.as_str(), "ping", Json::object())
            .unwrap();
        match realtime.next_event(Some(Duration::from_secs(1))).unwrap() {
            Some(RealtimeEvent::Broadcast { event, .. }) if event == "ping" => break,
            other => log.push(other),
        }
    }
}
