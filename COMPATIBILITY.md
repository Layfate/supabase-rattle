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
| CSV, `explain`, `rollback` | ✅ | – | ✅ (mock only for explain/rollback) |
| Typed rows | ✅ generated TS types | via structs | ✅ `Table` + `codegen` |
| **Auth** | | | |
| Email/password, magic link, OTP, recovery | ✅ | ✅ | ✅ |
| OAuth with PKCE | ✅ | ✅ | ✅ (mock only: needs a provider) |
| Anonymous sign-in | ✅ | ? | ✅ |
| MFA (TOTP) | ✅ | ? | ✅ |
| Identity linking | ✅ | ? | ✅ (mock only: needs a provider) |
| Auto refresh, session persistence | ✅ | – | ✅ `SessionManager`, `FileStore` |
| Phone, SSO/SAML, Web3, ID-token sign-in | ✅ | 🟡 | – |
| Admin API | ✅ | ✅ | ✅ |
| **Storage** | | | |
| Buckets, upload, download, list, move, copy, remove | ✅ | ✅ | ✅ |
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

Benchmarks against supabase-js and supabase-go run in
`.github/workflows/bench.yml`; results appear in that run's summary.
