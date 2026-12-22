# Architecture

supabase-rattle has no dependencies: Rattle has no package registry, so
everything from HTTP to JSON to WebSockets is in `src/`. The code is in
Rattle's Rust dialect and also builds with stock Rust, which is how CI checks
it today.

```
                       Client (url, key, options, Arc<dyn Transport>)
        ┌──────────┬──────────┬───────┴────┬───────────┬────────────┐
   QueryBuilder   Auth      Storage     Functions    Realtime    ManagementClient
   TypedQuery     Mfa       BucketApi                RealtimeConnection
                  AuthAdmin                            │
                  SessionManager                    WebSocket
        └──────────┴──────────┴──────┬─────┴───────────┘
                         Client::execute (retries)
                                     │
                       Transport ── HttpTransport (pool, cancel, bridge)
                                     │
                       http: encode_request, parse_head, ChunkedDecoder
                                     │
                       std::net::TcpStream ──▶ Supabase, or the TLS bridge
```

## Layers

**Pure protocol code** (no IO, so it can be proved on its own):

| Module | Contents |
|---|---|
| `json` | `Json` value (numbers kept as exact text, keys in order), depth-limited parser, writer, `ToJson` / `FromJson` |
| `url` | URL parsing, percent-encoding, query strings |
| `http` | `Request`/`Response`, request encoding (header injection refused), incremental head parsing, `ChunkedDecoder`, framing rules |
| `websocket` | RFC 6455 frames: `encode_frame`, `parse_frame`, accept key |
| `base64`, `sha1`, `pkce` | Encodings and hashes, with spec test vectors |
| `session::transition` | The session state machine |
| `realtime::apply_presence_diff` | Presence bookkeeping |
| `codegen` | OpenAPI → Rattle source |

**Transport** (`transport`): `Transport` is a trait, so tests or apps can put
their own in `ClientOptions::transport`. `HttpTransport`:

- pools idle keep-alive connections (8 at most, dropped after 30 s, checked
  with a non-blocking peek before reuse), and retries a reused connection
  once if the server had closed it;
- streams successful bodies into a `Write` sink (`execute_to`, Storage's
  `download_to`) and caps buffered ones;
- polls a `CancelToken` every 100 ms during reads, which works on every
  platform, and shuts the socket on cancel;
- sends `https://` URLs to the TLS bridge, keeping the real `Host`.

**Client** (`client`): holds the key, options and transport, and decides
headers: `apikey` always; `Authorization: Bearer` with the user's token, or
with the key only if it is a legacy JWT. `Client::execute` retries
idempotent requests (GET, HEAD, PUT, DELETE) on connection errors, timeouts,
408, 429, 502–504 and 520–530, with exponential backoff (200 ms, 400 ms, …,
honoring `Retry-After` up to the cap). POST and PATCH are never retried
automatically, so inserts and token refreshes don't run twice.

**Services**: one module each, all thin over `Client::request` /
`Client::execute`. Errors from every service become `Error::Api(ApiError)`
with status, code, message, details and hint, whichever the service sent.

**Realtime** is synchronous: `next_event(wait)` reads the socket, sends a
heartbeat every 25 s, treats a missed heartbeat reply as a dead link,
reconnects with backoff (1, 2, 5, 10 s) and rejoins every channel. A channel
that the server refuses or drops while the link is up is joined again with
the same backoff. Messages about an earlier join, told apart by its ref, are
ignored. Events are queued, so `join` can wait for its reply without losing broadcasts.

## Concurrency

`Client` is `Clone + Send + Sync`; clones share the pool. Rattle has
threads, `Mutex` and atomics, so requests from several threads run in
parallel on separate pooled connections. There is no async runtime.

`SessionManager` calls its listeners with no lock held, one change at a
time and in order, so a listener may use the manager.

## Tests

| Kind | Where | Runs |
|---|---|---|
| Unit | beside the code | `cargo test`, `bazel test` |
| Mock server (HTTP, WebSocket, Phoenix) | `src/mock_tests.rs` | same |
| Regressions, one per fixed bug | `src/regression_tests.rs` | same |
| TLS bridge, against its own TLS server | `tools/tls-bridge/src/main.rs` | `cargo test --workspace` |
| No-panic stress (fixed seeds) | `src/stress_tests.rs` | same |
| Integration against real Supabase | `src/integration_tests.rs`, `supabase/` | CI (`supabase start`), or `SUPABASE_INTEGRATION=1` |
| Fuzzing | `fuzz/` | CI, nightly Rust |
| Benchmarks | `examples/bench`, `bench/js`, `bench/go` | `.github/workflows/bench.yml` |
