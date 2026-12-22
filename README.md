<p align="center">
  <img src="assets/logo.png" alt="supabase-rattle logo: a rattlesnake coiled around a database" width="200">
</p>

<h1 align="center">supabase-rattle</h1>

<p align="center">
  <a href="https://github.com/Layfate/supabase-rattle/actions/workflows/ci.yml"><img src="https://github.com/Layfate/supabase-rattle/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/Layfate/supabase-rattle/actions/workflows/fuzz.yml"><img src="https://github.com/Layfate/supabase-rattle/actions/workflows/fuzz.yml/badge.svg" alt="Fuzz"></a>
</p>

A [Supabase](https://supabase.com) client for [Rattle](https://github.com/anthropics/rattle), Anthropic's Rust-like language that proves programs correct down to machine code.

It covers the database (PostgREST), Auth (including MFA, anonymous sign-in and self-refreshing sessions), Storage (including resumable uploads), Edge Functions, Realtime (Broadcast, Presence, Postgres Changes) and the Management API. It has **no dependencies**: Rattle has no package registry, so HTTP/1.1, JSON, WebSockets, base64, SHA-1 and SHA-256 are written here on top of Rattle's `std::net::TcpStream`.

```rust
use supabase::{Client, FromJson, Json};

struct Todo {
    id: i64,
    title: String,
}

impl FromJson for Todo {
    fn from_json(json: &Json) -> supabase::Result<Todo> {
        Ok(Todo { id: json.field("id")?, title: json.field("title")? })
    }
}

// SUPABASE_URL, SUPABASE_KEY (sb_publishable_... or sb_secret_...),
// and SUPABASE_TLS_BRIDGE for https:// projects.
let client = Client::from_env()?;

let todos: Vec<Todo> = client
    .from("todos")
    .select("id,title")
    .eq("done", "false")
    .order("id", true)
    .execute_as()?;

client.from("todos").insert(Json::object().set("title", "Buy milk")).execute()?;
```

## Status

An **experimental** SDK for a research-preview language. Don't use it in production.

**Who it's for:** people trying out Rattle who want a real network service to talk to, and anyone curious what a dependency-free client looks like in it. If you write ordinary Rust, JavaScript, Go or Python, use one of [Supabase's own or community SDKs](https://supabase.com/docs/reference) instead.

- **Tested against real Supabase.** CI starts a local Supabase stack and runs 21 integration tests against it, with both the new `sb_publishable_` / `sb_secret_` keys and the legacy JWT keys. They cover row level security, MFA, phone sign-in, Realtime, resumable uploads, Edge Functions and type generation. 120+ unit and mock-server tests run too, and every parser is fuzzed.
- **Not yet compiled by Rattle.** The code is in Rattle's [Rust dialect](https://github.com/anthropics/rattle/blob/main/rattle/tests/dialect/README.md) and keeps to its rules, but CI builds it with stock Rust. Bootstrapping Rattle needs x86-64 Linux, hours and 32 GB of memory, which hosted CI runners don't have. Every `std` name that the code uses has been checked against Rattle's library source, but not the types. See [docs/RATTLE.md](docs/RATTLE.md) to build it natively. So **no proofs have run yet**; [VERIFICATION.md](VERIFICATION.md) lists what is planned and what is assumed.
- **HTTPS goes through a bridge.** Rattle's `std` has no TLS, and this SDK doesn't write its own. `https://` projects work through `tools/tls-bridge`, a small rustls proxy on 127.0.0.1. See [docs/TLS.md](docs/TLS.md). Local stacks (`http://127.0.0.1:54321`) need nothing.
- **Linux only**, like Rattle. On Windows, use WSL.

The [roadmap](ROADMAP.md) has the details, and the [compatibility matrix](COMPATIBILITY.md) compares it with the official Supabase SDKs.

## Install

With Bazel, next to a Rattle checkout (see [docs/RATTLE.md](docs/RATTLE.md)):

```starlark
# MODULE.bazel
bazel_dep(name = "supabase_rattle")
git_override(
    module_name = "supabase_rattle",
    remote = "https://github.com/Layfate/supabase-rattle",
    tag = "v0.5.0",
)
```

```starlark
# BUILD.bazel
rattle_binary(
    name = "app",
    deps = ["@supabase_rattle//:supabase", "@rattle//library/std"],
)
```

To try the code without Rattle, on any OS: `cargo test`. The `Cargo.toml` is only there for that.

## Configuration

```rust
let options = ClientOptions::default()
    .timeout_seconds(10)          // connect, read and write (default 30)
    .max_response_bytes(8 << 20)  // cap on buffered responses (default 64 MiB)
    .header("x-app", "todos")     // sent with every request
    .schema("api")                // default schema for queries
    .tls_bridge("127.0.0.1:8443") // for https:// URLs
    .keep_alive(true)             // pool connections (default)
    .retry(RetryPolicy::default());  // 2 retries of idempotent requests
let client = Client::with_options("https://abc.supabase.co", "sb_publishable_...", options)?;
```

`Client::from_env()` reads `SUPABASE_URL`, the key from `SUPABASE_KEY` (or `SUPABASE_PUBLISHABLE_KEY`, `SUPABASE_ANON_KEY`, `SUPABASE_SECRET_KEY`, `SUPABASE_SERVICE_ROLE_KEY`), and optionally `SUPABASE_TLS_BRIDGE`, `SUPABASE_TIMEOUT_SECONDS` and `SUPABASE_SCHEMA`.

Keys: `sb_publishable_` keys are safe in apps that run on users' machines and act as the `anon` role. `sb_secret_` keys bypass row level security and belong on servers. Supabase retires the legacy `anon` and `service_role` JWT keys in early 2027; both kinds work here.

You can also plug in your own `Transport` with `ClientOptions::transport`.

## Database

```rust
// Joins (embedded resources), filters, ordering and paging.
let (posts, total) = client
    .from("posts")
    .select("id,title,author:users(name),comments(body)")
    .ilike("title", "%rattle%")
    .or("status.eq.published,featured.is.true")
    .order_nulls("published_at", false, false)
    .order_foreign("comments", "created_at", false)
    .limit_foreign("comments", 3)
    .range(0, 19)
    .count_exact()
    .execute_with_count()?;

// Bulk insert: rows may have different keys; missing ones get defaults.
client.from("todos")
    .insert(Json::array().push(Json::object().set("title", "a"))
                         .push(Json::object().set("title", "b").set("done", true)))
    .default_to_null(false)
    .returning_minimal()
    .execute()?;

let sum = client.rpc("add_numbers", Json::object().set("a", 1).set("b", 2)).execute()?;
```

Verbs: `select`, `insert`, `upsert`, `upsert_on_conflict`, `update`, `delete`, `rpc`, and `rpc_get` for functions that only read. Filters: `eq`, `neq`, `gt`, `gte`, `lt`, `lte`, `like`, `ilike`, `like_any_of`, `like_all_of`, `ilike_any_of`, `ilike_all_of`, `matches_regex`, `is`, `is_distinct`, `in_list`, `match_columns`, `not`, `or`, `or_foreign`, `contains`, `contained_by`, `overlaps`, the range operators, `text_search`, `text_search_with`, and `filter` for anything else. Modifiers: `order`, `order_nulls`, `order_foreign`, `limit`, `limit_foreign`, `offset`, `range`, `single`, `maybe_single`, `count_exact`, `count_planned`, `count_estimated`, `head`, `returning_minimal`, `ignore_duplicates`, `max_affected`, `strip_nulls`, `default_to_null`, `csv`, `explain`, `rollback`, `schema`, `cancel_with`.

### Typed queries and generated types

```sh
SUPABASE_URL=http://127.0.0.1:54321 SUPABASE_KEY=sb_secret_... bazel run //examples/gen_types > src/db.rs
```

This writes a struct per table and view, an `…Insert` struct (columns with defaults optional), constants for column names, and the `Table`, `FromJson` and `ToJson` impls:

```rust
let notes = client.table::<Notes>();
let added = notes.insert(&[NotesInsert { id: None, body: "hi".to_string(), score: None, meta: None }])?;
let (page, total) = notes.gte(Notes::SCORE, "5").order(Notes::ID, false).range(0, 9).execute_page()?;
```

## Auth

```rust
let auth = client.auth();
let session = auth.sign_in("ana@example.com", "password")?;
let as_ana = client.with_auth(session.access_token.as_str()); // queries run under RLS as Ana

// Anonymous users, MFA, identities.
let guest = auth.sign_in_anonymously(Json::object(), None)?;
let factor = auth.mfa().enroll_totp(token, Some("phone"), None)?;   // show factor.qr_code
let aal2 = auth.mfa().challenge_and_verify(token, factor.id.as_str(), "123456")?;
let url = auth.link_identity(token, "github", Some("https://app/callback"), None)?;

// Codes by SMS or WhatsApp.
auth.send_phone_otp("+4712345678", PhoneChannel::Sms, &AuthOptions::new())?;
let session = auth.verify_phone_otp("+4712345678", "123456", PhoneOtpType::Sms)?;

// Emails with a redirect, metadata, a CAPTCHA or PKCE.
let options = AuthOptions::new().redirect_to("https://app/callback").captcha_token(answer);
auth.send_magic_link_with("ana@example.com", &options)?;
```

Also: `sign_up`, `refresh`, `user`, `update_user`, `sign_out_with_scope`, `reset_password_for_email`, `send_magic_link`, `verify_otp`, `verify_token_hash`, `resend`, `reauthenticate`, sign-in with a phone and password, an ID token (`sign_in_with_id_token`), SAML SSO (`sign_in_with_sso`) or a wallet (`sign_in_with_web3`), OAuth with PKCE (`sign_in_with_provider_pkce`, `exchange_code_for_session`), `unlink_identity`, `mfa().assurance_level`, and the admin API (`admin()`: invite, create, list, get, update, delete and soft-delete users, `generate_link`, `delete_factor`).

**Sessions that look after themselves**: `SessionManager` refreshes the token before it expires (once, under a lock, since refresh tokens rotate), saves it in a `SessionStore` (`MemoryStore`, or `FileStore` with mode 0600), tells listeners about changes, and can refresh in the background. If the store fails, the session stays usable in memory and is saved again on the next use:

```rust
let manager = Arc::new(SessionManager::new(client.clone(), Arc::new(FileStore::new("session.json")))?);
manager.on_change(|event, _| println!("{:?}", event));
let _refresher = SessionManager::start_auto_refresh(&manager, Duration::from_secs(30));
let rows = manager.client()?.from("todos").select("*").execute()?;
```

## Storage

```rust
let files = client.storage().from("avatars");
files.upload("ana/face.png", &bytes, &FileOptions::new("image/png").upsert(true))?;
files.download_to("ana/face.png", &mut std::fs::File::create("face.png")?)?;   // streamed

// Big files: resumable (TUS) uploads in 6 MiB chunks, from any reader.
let key = files.upload_resumable("videos/talk.mp4", &mut file, size, &FileOptions::new("video/mp4"))?;

// Image transformations.
let thumb = TransformOptions::new().width(200).height(200).resize("cover").quality(80);
let url = files.public_url_with("ana/face.png", &thumb);
```

Also buckets (`list_buckets`, `create_bucket`, `create_bucket_with` for size and type limits, …), `list_with`, `move_file`, `copy_file`, `move_to_bucket`, `copy_to_bucket`, `remove`, `exists`, `file_info`, signed URLs (with transforms and download names), signed upload URLs, metadata, and resuming an upload later (`resumable_offset`, `upload_chunks`).

## Edge Functions

```rust
let reply = client.functions().invoke_with_options(
    "resize",
    &InvokeOptions::default()
        .bytes(image, "image/png")
        .header("x-size", "200")
        .region(FunctionRegion::EuWest2)
        .timeout_seconds(60),
)?;
let resized: Vec<u8> = reply.body;
```

## Realtime

```rust
let mut realtime = client.realtime().connect()?;
realtime.join("room-1", ChannelConfig::default()
    .broadcast_self(true)
    .presence_key("ana")
    .postgres_changes(PostgresChanges::on(ChangeEvent::Insert, "public", Some("messages"))))?;
realtime.track("room-1", Json::object().set("status", "online"))?;
realtime.broadcast("room-1", "typing", Json::object().set("user", "ana"))?;
loop {
    match realtime.next_event(Some(Duration::from_secs(1)))? {
        Some(RealtimeEvent::PostgresChange { change, .. }) => println!("new row {}", change.record),
        Some(RealtimeEvent::Broadcast { event, payload, .. }) => println!("{} {}", event, payload),
        Some(RealtimeEvent::PresenceSync { .. }) => println!("{:?}", realtime.presence("room-1")),
        Some(other) => println!("{:?}", other),
        None => {}
    }
}
```

`next_event` also sends heartbeats and reconnects with backoff, rejoining every channel. A channel that the server drops is joined again too, until you `leave` it. Postgres Changes start once Realtime sends a `System` event with status `ok`. `set_auth` switches channels to a refreshed token.

## Errors, retries and cancellation

Every call returns `supabase::Result<T>`. `Error::Api(ApiError)` carries the status, the service's `code` (such as `23505` or `invalid_credentials`), message, details and hint. Other variants are `Io`, `Timeout`, `Cancelled`, `TlsNotSupported`, `Protocol`, `Json`, `Realtime`, `InvalidUrl` and `InvalidInput`. `error.is_retryable()` says whether trying again may help.

`Client::execute` already retries idempotent requests (GET, HEAD, PUT, DELETE) on connection errors, timeouts, 408, 429 and 5xx gateway errors, with exponential backoff and `Retry-After`. Inserts and other POSTs are never retried for you.

To stop a request from another thread, pass a `CancelToken` with `.cancel_with(&token)` and call `token.cancel()`.

## Management API

```rust
// tls-bridge --listen 127.0.0.1:8444 --target api.supabase.com
let management = ManagementClient::new("sbp_...", ClientOptions::default().tls_bridge("127.0.0.1:8444"))?;
let keys = management.list_api_keys("abcdefghijklmnop", false)?;
let rows = management.run_query("abcdefghijklmnop", "select count(*) from todos")?;
```

## Examples

| Example | What it shows |
|---|---|
| [`examples/todos`](examples/todos/src/main.rs) | CRUD with your own `FromJson` / `ToJson` types |
| [`examples/typed`](examples/typed/src/main.rs) | Generated types and `client.table::<T>()` |
| [`examples/gen_types`](examples/gen_types/src/main.rs) | The type generator |
| [`examples/ping`](examples/ping/src/main.rs) | Checking a project or a TLS bridge |
| [`examples/bench`](examples/bench/src/main.rs) | The benchmark |

## More

- [ARCHITECTURE.md](ARCHITECTURE.md): how it fits together
- [VERIFICATION.md](VERIFICATION.md): what is proved, tested and assumed
- [SECURITY.md](SECURITY.md): reporting problems, and how secrets are handled
- [COMPATIBILITY.md](COMPATIBILITY.md): feature coverage next to the official Supabase SDKs
- [ROADMAP.md](ROADMAP.md), [CHANGELOG.md](CHANGELOG.md), [CONTRIBUTING.md](CONTRIBUTING.md)
- API reference: `cargo doc --open`, or the [published docs](https://layfate.github.io/supabase-rattle/supabase/)

## License

MIT
