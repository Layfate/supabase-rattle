# supabase-rattle

A [Supabase](https://supabase.com) client for [Rattle](https://github.com/anthropics/rattle), in the spirit of [nedpals/supabase-go](https://github.com/nedpals/supabase-go).

It covers the database (PostgREST), Auth and Storage, and has **no dependencies**. Rattle has no package registry yet, so HTTP/1.1, JSON and URL encoding are written here on top of Rattle's `std::net::TcpStream`.

```rust
use supabase::{Client, Json};

let client = Client::new("http://localhost:54321", "your-anon-key")?;

let todos = client
    .from("todos")
    .select("id,title")
    .eq("done", "false")
    .order("id", true)
    .execute()?;

client.from("todos").insert(Json::object().set("title", "Buy milk")).execute()?;
```

## Status

- **Local Supabase only, for now.** Rattle's `std` has no TLS, so only `http://` URLs work. That covers a local stack from `supabase start` (`http://localhost:54321`). Hosted projects (`https://*.supabase.co`) return `Error::TlsNotSupported`.
- **Linux only.** Rattle runs only on x86-64 Linux. On Windows, use WSL.
- **Not yet built with the Rattle compiler.** The code is in Rattle's Rust dialect (`.rs` files) and only uses APIs that Rattle's `std` has. It builds and passes all of its tests with stock Rust (`cargo test`), but it hasn't yet been through `rattle` itself. Expect a few small fixes the first time.
- Rattle is a research preview from Anthropic. Don't use it, or this, in production.

## Build

You need a built Rattle toolchain: see Rattle's README. Bootstrapping it takes a few hours.

```sh
# Next to this folder: ../rattle/rattle (or change the path in MODULE.bazel,
# or put an override in user.bazelrc).
git clone https://github.com/anthropics/rattle ../rattle

bazel build //:supabase          # builds the crate and proves it free of undefined behavior
bazel test //:supabase_test      # runs the #[test]s, including the mock-server ones
bazel run //examples/todos       # needs SUPABASE_URL and SUPABASE_KEY
```

If proof generation chokes on something, `rattle build --unproved` or `proved = False` in `BUILD.bazel` gets you a working build without proofs.

To check the code without Rattle (on any OS), run `cargo test`. The `Cargo.toml` is only there for that.

## Coming from supabase-go

| supabase-go | supabase-rattle |
|---|---|
| `supabase.CreateClient(url, key)` | `Client::new(url, key)?` |
| `client.DB.From("t").Select("*", "", false).Eq("id", "1").Execute(&out)` | `client.from("t").select("*").eq("id", "1").execute()?` |
| `.Insert(row, false, "", "", "")` | `.insert(row)` |
| `.Upsert(row, "email", "", "")` | `.upsert_on_conflict(row, "email")` |
| `.Update(values, "", "").Eq(...)` | `.update(values).eq(...)` |
| `.Delete("", "").Eq(...)` | `.delete().eq(...)` |
| `client.DB.Rpc("fn", "", params)` | `client.rpc("fn", params).execute()?` |
| `client.Auth.SignUp(ctx, creds)` | `client.auth().sign_up(email, password)?` |
| `client.Auth.SignIn(ctx, creds)` | `client.auth().sign_in(email, password)?` |
| `client.Auth.User(ctx, token)` | `client.auth().user(token)?` |
| `client.Auth.SignOut(ctx, token)` | `client.auth().sign_out(token)?` |
| `client.Auth.SendMagicLink(ctx, email)` | `client.auth().send_magic_link(email)?` |
| `client.Auth.ResetPasswordForEmail(ctx, email)` | `client.auth().reset_password_for_email(email)?` |
| `client.Storage.CreateBucket(...)` | `client.storage().create_bucket(id, public)?` |
| `client.Storage.From("b").Upload(path, file)` | `client.storage().from("b").upload(path, &bytes, &FileOptions::new("image/png"))?` |
| `client.Storage.From("b").GetPublicUrl(path)` | `client.storage().from("b").public_url(path)` |

The other differences:

- **JSON is a value, not reflection.** Rattle has no procedural macros, so there is no serde. Build bodies with `Json::object().set(..)` and read results with `.get("field")`, `.at(i)` and `.as_str()`, `.as_i64()` and the like. Numbers keep their exact text, so a `bigint` never loses precision.
- **Errors are values.** Every call returns `supabase::Result<T>`. `Error::Api { status, message, body }` carries PostgREST's, Auth's or Storage's message.
- **Acting as a user:** `client.with_auth(session.access_token.as_str())` gives a client whose queries run under row level security as that user.

## API

**Database** (`client.from(table)` / `client.rpc(function, params)`)
- Verbs: `select`, `insert`, `upsert`, `upsert_on_conflict`, `update`, `delete`
- Filters: `eq`, `neq`, `gt`, `gte`, `lt`, `lte`, `like`, `ilike`, `is`, `in_list`, `not`, `or`, `contains`, `text_search`, and `filter(column, operator, value)` for any other
- Modifiers: `order`, `limit`, `offset`, `range`, `single`, `count_exact`, `schema`
- Running: `execute()`, `execute_with_count()`, and `build()` for the `Request` without sending it

**Auth** (`client.auth()`): `sign_up`, `sign_up_with_data`, `sign_in`, `refresh`, `user`, `update_user`, `sign_out`, `reset_password_for_email`, `send_magic_link`

**Storage** (`client.storage()`): `list_buckets`, `get_bucket`, `create_bucket`, `update_bucket`, `empty_bucket`, `delete_bucket`, and per bucket (`.from(bucket)`) `upload`, `update`, `download`, `list`, `remove`, `move_file`, `create_signed_url`, `public_url`

## Layout

| File | What it does |
|---|---|
| `src/json.rs` | JSON value, parser (depth-limited) and writer |
| `src/url.rs` | URL parsing and percent-encoding |
| `src/http.rs` | HTTP/1.1 request encoder, response parser (Content-Length, chunked), TCP transport |
| `src/postgrest.rs` | Query builder |
| `src/auth.rs` | Supabase Auth |
| `src/storage.rs` | Supabase Storage |
| `src/mock_tests.rs` | End-to-end tests against a fake server on 127.0.0.1 |

## Where proofs could go next

`json.rs`, `url.rs`, and `http.rs`'s `encode_request`, `parse_response` and `decode_chunked` do no IO, so they're the place to start using Rattle's contracts. For example, you could prove that `parse_response` never panics on any input, or that `Json::parse` of `to_json_string` gives back the same value. Move a file to `.rt` with `#![dialect(Rust)]` to start adding `ensures` clauses.

## License

MIT
