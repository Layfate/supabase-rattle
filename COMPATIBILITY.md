# Compatibility with other Supabase SDKs

What supabase-rattle covers next to the official JavaScript SDK and the
community Go SDK. "✅" here means implemented *and* exercised by the
integration tests against a real Supabase stack (`src/integration_tests.rs`),
unless marked "mock only" (tested against a mock server). The other columns
reflect those SDKs' documented features at the time of writing and may lag
their releases.

| Feature | supabase-js | supabase-go | supabase-rattle |
|---|---|---|---|
| **Connectivity** | | | |
| HTTPS / hosted projects | ✅ | ✅ | 🟡 via TLS bridge ([docs/TLS.md](docs/TLS.md)) |
| `sb_publishable_` / `sb_secret_` keys | ✅ | ? | ✅ |
| Legacy anon / service-role keys | ✅ | ✅ | ✅ |
| Connection reuse | ✅ (fetch) | ✅ (net/http) | ✅ keep-alive pool |
| Retries with backoff | ✅ (some calls) | – | ✅ idempotent requests |
| Request cancellation | ✅ AbortSignal | ✅ context | ✅ `CancelToken` |
| **Database** | | | |
| Select, insert, upsert, update, delete, RPC | ✅ | ✅ | ✅ |
| Filters, `or`, `not`, full-text, ranges, JSON paths | ✅ | ✅ | ✅ |
| Embedded resources (joins), foreign-table order/limit | ✅ | 🟡 | ✅ |
| Counts (exact / planned / estimated), `head` | ✅ | ✅ | ✅ |
| Schema selection | ✅ | ✅ | ✅ |
| Regex filters, `max_affected`, stripped nulls, `GET` RPC | ✅ | – | ✅ |
| CSV, `explain`, `rollback` | ✅ | – | ✅ (mock only for explain/rollback) |
| Typed rows | ✅ generated TS types | via structs | ✅ `Table` + `codegen` |
| **Auth** | | | |
| Email/password, magic link, OTP, recovery | ✅ | ✅ | ✅ |
| OAuth with PKCE | ✅ | ✅ | ✅ (mock only: needs a provider) |
| Anonymous sign-in | ✅ | ? | ✅ |
| MFA (TOTP) | ✅ | ? | ✅ |
| Identity linking | ✅ | ? | ✅ (mock only: needs a provider) |
| Auto refresh, session persistence | ✅ | – | ✅ `SessionManager`, `FileStore` |
| Phone sign-in (SMS, WhatsApp) | ✅ | 🟡 | ✅ (tested with a test number, no SMS sent) |
| SSO/SAML, Web3, ID-token sign-in | ✅ | 🟡 | ✅ (mock only: needs a provider) |
| Redirects, CAPTCHA and PKCE for emails, `resend`, `reauthenticate` | ✅ | 🟡 | ✅ (mock only) |
| Admin API | ✅ | ✅ | ✅ |
| **Storage** | | | |
| Buckets, upload, download, list, move, copy, remove | ✅ | ✅ | ✅ |
| Bucket size and type limits, copy and move across buckets | ✅ | 🟡 | ✅ |
| Signed URLs (download and upload) | ✅ | ✅ | ✅ |
| Resumable (TUS) uploads | via tus-js | – | ✅ |
| Image transformations | ✅ | ✅ | ✅ (mock only: needs the imgproxy service) |
| Streaming downloads | ✅ | – | ✅ |
| **Edge Functions** | | | |
| Invoke with JSON, text or bytes, headers | ✅ | ✅ | ✅ |
| Region selection, per-call timeout | ✅ | – | ✅ |
| **Realtime** | | | |
| Broadcast, Presence, Postgres Changes | ✅ | – | ✅ |
| Heartbeat and reconnection | ✅ | – | ✅ (mock reconnect test) |
| Broadcast over HTTP | ✅ | – | ✅ |
| **Other** | | | |
| Management API | separate package | – | ✅ optional module (mock only) |
| GraphQL | via fetch | – | – |

## Benchmarks

`.github/workflows/bench.yml` runs the same operations with each SDK, in
turn, against one local Supabase stack on one GitHub runner, 300 times each
after a warm-up. One run, for v0.4.0 (milliseconds, lower is better):

| Operation | supabase-rattle p50 / p95 | supabase-go p50 / p95 | supabase-js p50 / p95 |
|---|---|---|---|
| insert one row | **0.90** / 1.47 | 0.99 / 3.08 | 1.51 / 4.39 |
| select 10 rows | **0.77** / 1.01 | 0.89 / 1.01 | 1.24 / 1.51 |
| RPC | **0.73** / 0.87 | 0.81 / 1.13 | 1.20 / 1.41 |
| parse 1,000 JSON rows (no network) | 0.49 / 0.51 | 1.10 / 1.92 | **0.18** / 0.23 |

Read this with care:

- **It is not Rattle.** CI can't build with Rattle yet, so supabase-rattle
  here is the same source compiled by stock `rustc --release`. Rattle's own
  code generation may be faster or slower.
- Against a local stack, a request is dominated by Supabase's own work and
  the loopback round trip; over the internet, network latency swamps all of
  these differences.
- supabase-js parses JSON with V8's built-in parser, written in C++; the
  other two parse in their own language.
- One run on a shared VM is noisy. Run the workflow again to compare.
