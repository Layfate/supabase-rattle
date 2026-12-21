<p align="center">
  <img src="assets/logo.png" alt="supabase-rattle logo: a rattlesnake coiled around a database" width="200">
</p>

<h1 align="center">supabase-rattle</h1>

<p align="center">
  <a href="https://github.com/Layfate/supabase-rattle/actions/workflows/ci.yml"><img src="https://github.com/Layfate/supabase-rattle/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
</p>

A [Supabase](https://supabase.com) client for [Rattle](https://github.com/anthropics/rattle), Anthropic's Rust-like language that proves programs correct down to machine code. It is in the spirit of [nedpals/supabase-go](https://github.com/nedpals/supabase-go).

It covers the database (PostgREST), Auth (including OAuth with PKCE and the admin API), Storage and Edge Functions. It has **no dependencies**: Rattle has no package registry yet, so HTTP/1.1, JSON, URL encoding, SHA-256 and base64url are written here on top of Rattle's `std::net::TcpStream`.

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

let client = Client::new("http://localhost:54321", "your-anon-key")?;

let todos: Vec<Todo> = client
    .from("todos")
    .select("id,title")
    .eq("done", "false")
    .order("id", true)
    .execute_as()?;

client.from("todos").insert(Json::object().set("title", "Buy milk")).execute()?;
```

## Status

- **Local Supabase only, for now.** Rattle's `std` has no TLS, so only `http://` URLs work. That covers a local stack from `supabase start` (`http://localhost:54321`), or a project behind a plain-HTTP proxy that you trust. Hosted projects (`https://*.supabase.co`) return `Error::TlsNotSupported`.
- **Linux only.** Rattle runs only on x86-64 Linux. On Windows, use WSL.
- **Checked with stock Rust, not yet with the Rattle compiler.** The code is in Rattle's [Rust dialect](https://github.com/anthropics/rattle/blob/main/rattle/tests/dialect/README.md) (`.rs` files) and only uses APIs that Rattle's `std` has. CI builds it with stock Rust on Ubuntu and runs 64 tests, but it hasn't been through `rattle` itself yet. Expect a few small fixes the first time. Reports and pull requests from people with a Rattle toolchain are very welcome.
- **No Realtime.** Realtime needs websockets, and the hosted service needs TLS too.
- Rattle is an unmaintained research preview. Don't use it, or this, in production.

## Build

You need a built Rattle toolchain. See [Rattle's README](https://github.com/anthropics/rattle/blob/main/rattle/README.md): bootstrapping takes a few hours and 16–32 GB of memory.

```sh
# Next to this folder, so Rattle is at ../rattle/rattle (or change MODULE.bazel,
# or put an override in user.bazelrc).
git clone https://github.com/anthropics/rattle ../rattle

bazel build //:supabase          # builds the crate and proves it free of undefined behavior
bazel test //:supabase_test      # runs every #[test], including the mock-server ones
bazel run //examples/todos       # needs SUPABASE_URL and SUPABASE_KEY
```

If proof generation chokes on something, `rattle build --unproved` or `proved = False` in `BUILD.bazel` gets you a working build without proofs.

To check the code without Rattle, on any OS, run `cargo test`. The `Cargo.toml` is only there for that.

## Coming from supabase-go

| supabase-go | supabase-rattle |
|---|---|
| `supabase.CreateClient(url, key)` | `Client::new(url, key)?` or `Client::with_options(url, key, options)?` |
| `client.DB.From("t").Select("*", "", false).Eq("id", "1").Execute(&out)` | `client.from("t").select("*").eq("id", "1").execute_as::<Vec<Row>>()?` |
| `.Insert(row, false, "", "", "")` | `.insert(row.to_json())` |
| `.Upsert(row, "email", "", "")` | `.upsert_on_conflict(row, "email")` |
| `.Update(values, "", "").Eq(...)` | `.update(values).eq(...)` |
| `.Delete("", "").Eq(...)` | `.delete().eq(...)` |
| `client.DB.Rpc("fn", "", params)` | `client.rpc("fn", params).execute()?` |
| `client.Auth.SignUp(ctx, creds)` | `client.auth().sign_up(email, password)?` |
| `client.Auth.SignIn(ctx, creds)` | `client.auth().sign_in(email, password)?` |
| `client.Auth.RefreshUser(ctx, token, refresh)` | `client.auth().refresh(refresh_token)?` |
| `client.Auth.User(ctx, token)` | `client.auth().user(token)?` |
| `client.Auth.UpdateUser(ctx, token, data)` | `client.auth().update_user(token, attributes)?` |
| `client.Auth.SignOut(ctx, token)` | `client.auth().sign_out(token)?` |
| `client.Auth.SendMagicLink(ctx, email)` | `client.auth().send_magic_link(email)?` |
| `client.Auth.ResetPasswordForEmail(ctx, email)` | `client.auth().reset_password_for_email(email)?` |
| `client.Auth.SignInWithProvider(opts)` | `client.auth().sign_in_with_provider(provider, redirect, scopes)` |
| `client.Auth.ExchangeCode(ctx, opts)` | `client.auth().exchange_code_for_session(code, verifier)?` |
| `client.Auth.InviteUserByEmail(ctx, email)` | `client.auth().admin().invite_user_by_email(email)?` |
| `client.Admin.CreateUser(ctx, params)` | `client.auth().admin().create_user(attributes)?` |
| `client.Storage.CreateBucket(...)` | `client.storage().create_bucket(id, public)?` |
| `client.Storage.From("b").Upload(path, file)` | `client.storage().from("b").upload(path, &bytes, &FileOptions::new("image/png"))?` |
| `client.Storage.From("b").GetPublicUrl(path)` | `client.storage().from("b").public_url(path)` |

The other differences:

- **JSON is a value, not reflection.** Rattle has no procedural macros, so there is no serde. Build bodies with `Json::object().set(..)`, and read results with `.get("field")`, `.at(i)`, `.as_str()` and the like. Or implement `ToJson` and `FromJson` for your types (`Json::field` does most of the work) and use `execute_as::<T>()`. Numbers keep their exact text, so a `bigint` never loses precision.
- **Errors are values.** Every call returns `supabase::Result<T>`. `Error::Api { status, message, body }` carries PostgREST's, Auth's or Storage's message.
- **Acting as a user:** `client.with_auth(session.access_token.as_str())` gives a client whose queries run under row level security as that user.

## API

**Client**
- `Client::new(url, key)` and `Client::with_options(url, key, ClientOptions)`. `ClientOptions` sets a timeout, a response-size cap (64 MiB by default), extra headers and a default schema.
- `client.with_auth(access_token)` acts as a signed-in user.

**Database** (`client.from(table)` / `client.rpc(function, params)`)
- Verbs: `select`, `insert`, `upsert`, `upsert_on_conflict`, `update`, `delete`
- Filters: `eq`, `neq`, `gt`, `gte`, `lt`, `lte`, `like`, `ilike`, `is`, `in_list`, `match_columns`, `not`, `or`, `contains`, `contained_by`, `overlaps`, `text_search`, and `filter(column, operator, value)` for any other
- Modifiers: `order`, `limit`, `offset`, `range`, `single`, `maybe_single`, `count_exact`, `head`, `returning_minimal`, `csv`, `schema`
- Running: `execute()`, `execute_as::<T>()`, `execute_with_count()`, `execute_text()`, and `build()` for the `Request` without sending it

**Auth** (`client.auth()`)
- `sign_up`, `sign_up_with_data`, `sign_in`, `refresh`, `user`, `update_user`, `sign_out`
- `reset_password_for_email`, `send_magic_link`, `verify_otp`
- OAuth: `sign_in_with_provider`, `sign_in_with_provider_pkce` and `exchange_code_for_session`, with `pkce::generate_code_verifier()`
- Admin, with the service-role key (`.admin()`): `invite_user_by_email`, `create_user`, `list_users`, `get_user`, `update_user`, `delete_user`

**Storage** (`client.storage()`)
- Buckets: `list_buckets`, `get_bucket`, `create_bucket`, `update_bucket`, `empty_bucket`, `delete_bucket`
- Files (`.from(bucket)`): `upload`, `update`, `download`, `exists`, `file_info`, `list`, `list_with(ListOptions)`, `remove`, `move_file`, `copy_file`
- URLs: `public_url`, `create_signed_url`, `create_signed_urls`, `create_signed_upload_url`, `upload_to_signed_url`

**Edge Functions** (`client.functions()`): `invoke(name, &json)` and `invoke_with(name, method, body, content_type, headers)`

## Layout

| File | What it does |
|---|---|
| `src/json.rs` | JSON value, parser (depth-limited), writer, and `ToJson` / `FromJson` |
| `src/url.rs` | URL parsing and percent-encoding |
| `src/http.rs` | HTTP/1.1 request encoder, response parser (Content-Length, chunked), TCP transport with limits |
| `src/client.rs` | `Client` and `ClientOptions` |
| `src/postgrest.rs` | Query builder |
| `src/auth.rs` | Supabase Auth and its admin API |
| `src/pkce.rs` | SHA-256 and base64url for PKCE |
| `src/storage.rs` | Supabase Storage |
| `src/functions.rs` | Edge Functions |
| `src/mock_tests.rs` | End-to-end tests against a fake server on 127.0.0.1 |
| `src/stress_tests.rs` | 65,000 random and mutated inputs into the parsers, which must never panic |

## Where proofs could go next

In the Rust dialect, a panic aborts the whole process. So the first thing worth proving is that the parsers never panic on any input. `stress_tests.rs` only samples that; a proof would cover every input. `json.rs`, `url.rs`, `pkce.rs`, and `http.rs`'s `encode_request`, `parse_response` and `decode_chunked` do no IO, so they're the place to start. To begin adding `ensures` clauses, move a file to `.rt` with `#![dialect(Rust)]`. See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

MIT
