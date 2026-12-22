# Changelog

## 0.5.0 — 2026-12-22

A hardening release: every module reviewed, and each bug below has a test
that failed before the fix.

### Changed behavior
- A request with a header that HTTP can't carry, such as a value with a line
  break, is `Error::InvalidInput`. Before, the header was silently left out.
- URLs with a space or a control character are `Error::InvalidUrl`.
- `SessionManager::sign_out` with `SignOutScope::Others` keeps this session.
- `RealtimeConnection::join` that fails leaves the channel unjoined. Before,
  it stayed on the list and was tried again on every reconnect.
- The `rattle` Cargo feature is gone; nothing needs it.

### Fixed
- **Realtime:** a channel that the server closed with an error was never
  joined again. Sending while disconnected put off the reconnect, for as long
  as you kept sending. An old error could fail a new `join`, and the end of an
  earlier join of the same topic ended the new one. `next_event` with a wait
  of zero never read the socket.
- **Sessions:** if the store failed after a refresh, the new token was lost
  and the used-up one kept, which signed the user out. Listeners that used the
  manager deadlocked. Signing out kept the session if the store failed.
  `update_user` could overwrite a user who had signed in meanwhile.
  `FileStore` would have lost mode 0600 when built by Rattle.
- **Storage:** a resumable upload that the server had partly accepted went on
  with a chunk of the wrong size, which Storage refuses. One that made no
  progress looped forever.
- **HTTP:** `http://host?x=/y` was sent to the wrong host. An API key with a
  trailing line break made every request fail. Cancelling now also interrupts
  the wait before a retry.
- **Type generation:** tables or columns with colliding names gave code that
  didn't compile.
- **tls-bridge:** uploads over 64 KB could stall during the TLS handshake,
  and connections that the server had closed were kept, with two threads each,
  until the client went away. If the target can't be reached or trusted, the
  client now gets a 502 with the reason.

### Added
- **Auth:** phone sign-up and sign-in, one-time codes by SMS or WhatsApp,
  `sign_in_with_id_token`, `sign_in_with_sso`, `sign_in_with_web3`,
  `verify_token_hash`, `resend`, `reauthenticate`, and `AuthOptions`
  (redirect, metadata, CAPTCHA, PKCE) for the calls that send an email.
- **Database:** `rpc_get`, `ignore_duplicates`, `max_affected`,
  `strip_nulls`, `or_foreign`, `ilike_all_of`, `matches_regex`,
  `matches_regex_any_case`; `select` may span several lines;
  `returning_minimal` works before or after the verb. `TypedQuery`: `is`,
  `in_list`, `ilike`.
- **Storage:** `BucketOptions` (size and type limits), `copy_to_bucket`,
  `move_to_bucket`, and signed upload URLs that may replace a file.
- `SessionManager::is_saved`.

### Known limits
- Still not compiled by the Rattle toolchain, so no proofs have run.
  `docs/RATTLE.md` now has the actual steps and requirements.

## 0.4.0 — 2026-12-21

The v0.2 (connectivity), v0.3 (feature parity) and v0.4 (verification
groundwork) milestones, released together. See [ROADMAP.md](ROADMAP.md) for
what remains before 1.0: a native Rattle build, and the proofs.

### Breaking changes
- `Error::Api` is now `Error::Api(Box<ApiError>)`, with `status`, `code`,
  `message`, `details`, `hint` and `body`. Use `error.status()` and
  `error.code()` for the common cases.
- A request that runs out of time is `Error::Timeout`, not `Error::Io`.
- `Client`, `Auth`, `Storage`, `QueryBuilder` and the other handles no
  longer implement `PartialEq` (they hold a shared transport).
- `Session` has a new `expires_at` field, and its `Debug` output hides the
  tokens.

### Connectivity (v0.2)
- HTTPS and hosted projects through `tools/tls-bridge`, a rustls proxy on
  127.0.0.1 (`ClientOptions::tls_bridge`, `SUPABASE_TLS_BRIDGE`). See
  `docs/TLS.md`.
- New API keys: `sb_publishable_` and `sb_secret_` go only in `apikey`;
  legacy JWT keys still go as Bearer too. `Client::key_kind`.
- `Transport` trait and `HttpTransport` with a keep-alive pool, streaming
  bodies (`Client::execute_to`), cancellation (`CancelToken`) and
  per-request timeouts.
- `Client::execute` retries idempotent requests with exponential backoff
  (`RetryPolicy`), honoring `Retry-After`.
- `Client::from_env`, and `Debug` output that never prints keys or tokens.
- A `supabase/` project and integration tests against a real local stack
  in CI, including row level security.

### Feature parity (v0.3)
- Database: `like_any_of`/`like_all_of`/`ilike_any_of`, `is_distinct`, range
  operators, `text_search_with`, `order_nulls`, `order_foreign`,
  `limit_foreign`, planned and estimated counts, `default_to_null`,
  `rollback`, `explain`, `cancel_with`; bulk inserts with differing keys.
- Typed queries (`Table`, `client.table::<T>()`) and type generation from
  the schema (`codegen`, `examples/gen_types`).
- Auth: anonymous sign-in, TOTP MFA (`mfa()`), identity linking, sign-out
  scopes, admin `generate_link`, soft delete and factor removal,
  `jwt_claims`.
- `SessionManager`: auto refresh, `MemoryStore` / `FileStore`, change
  listeners, background refresh, and a checked state machine.
- Storage: resumable (TUS) uploads, image transformations, metadata,
  streaming downloads, signed URLs with transforms.
- Edge Functions: `invoke_with_options` with regions, headers, per-call
  timeouts, binary bodies and relay errors.
- Realtime: a WebSocket client and Phoenix channels with Broadcast
  (also over HTTP), Presence and Postgres Changes, heartbeats and
  reconnection.
- Management API client (`ManagementClient`).

### Verification groundwork and tooling (v0.4)
- cargo-fuzz targets for every parser, run in CI; more no-panic stress
  tests.
- `VERIFICATION.md` (scope and trusted assumptions), `SECURITY.md`,
  `ARCHITECTURE.md`, `ROADMAP.md`, `COMPATIBILITY.md`, `docs/RATTLE.md`.
- CI: coverage, integration tests, examples run against the stack;
  workflows for releases, benchmarks against other Supabase SDKs,
  API docs on GitHub Pages, and native Rattle builds on a self-hosted
  runner.

### Known limits
- Not yet compiled by the Rattle toolchain, so no proofs have run.
- Hosted projects work through the bridge but aren't exercised in CI.

## 0.1.0 — 2026-12-21

First release.

### Database (PostgREST)
- Query builder: `select`, `insert`, `upsert`, `upsert_on_conflict`, `update`, `delete` and `rpc`.
- Filters: `eq`, `neq`, `gt`, `gte`, `lt`, `lte`, `like`, `ilike`, `is`, `in_list`, `match_columns`, `not`, `or`, `contains`, `contained_by`, `overlaps`, `text_search` and `filter`.
- Modifiers: `order`, `limit`, `offset`, `range`, `single`, `maybe_single`, `count_exact`, `head`, `returning_minimal`, `csv` and `schema`.
- `execute`, `execute_as::<T>`, `execute_with_count` and `execute_text`.

### Auth
- Sign-up, password sign-in, refresh, get and update the user, sign-out, password reset, magic links and `verify_otp`.
- OAuth sign-in URLs, with PKCE (`S256`) and `exchange_code_for_session`.
- The admin API: invite, create, list, get, update and delete users.

### Storage
- Buckets: list, get, create, update, empty and delete.
- Files: upload, update, download, exists, info, list with search and sort, remove, move and copy.
- Public URLs, signed download URLs (one or many), and signed upload URLs.

### Edge Functions
- `functions().invoke` and `invoke_with`.

### Foundations
- HTTP/1.1 over `std::net::TcpStream`, with Content-Length and chunked bodies, timeouts and a response-size cap.
- A JSON value that keeps numbers exact and keys in order, a depth-limited parser, and `ToJson` / `FromJson`.
- SHA-256 and base64url for PKCE.
- `ClientOptions`: timeout, response-size cap, extra headers and default schema.

### Known limits
- `http://` only, since Rattle's `std` has no TLS. No Realtime.
- Built and tested with stock Rust; not yet compiled by the Rattle toolchain.
