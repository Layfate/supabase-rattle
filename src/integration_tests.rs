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
