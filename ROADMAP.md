# Roadmap

Status as of 2026-12-22. ✅ done · 🟡 partly done · ⛔ blocked.

## v0.1 Foundation ✅
- ✅ PostgREST query builder, Auth (password, OTP, OAuth + PKCE, admin), Storage, Edge Functions
- ✅ HTTP/1.1, JSON, URL encoding, SHA-256 with no dependencies
- ⛔ **Native compilation with Rattle.** Needs x86-64 Linux with the
  toolchain; see [docs/RATTLE.md](docs/RATTLE.md). The code follows the
  dialect rules but hasn't been through `rattle` yet.

## v0.2 Connectivity ✅
- ✅ HTTPS through an isolated TLS bridge on rustls ([docs/TLS.md](docs/TLS.md)), checked against a live HTTPS site
- 🟡 Hosted projects, through the bridge (`https://` URLs, `wss://` for Realtime). Works in principle and the bridge is tested against a live HTTPS site, but CI hasn't run against a hosted project yet: that needs a project URL and key as repository secrets.
- ✅ New `sb_publishable_` / `sb_secret_` keys, alongside legacy JWT keys
- ✅ Integration tests against a real Supabase stack in CI, including RLS
- ✅ Keep-alive connection pool, retries with backoff, cancellation, timeouts, streaming downloads
- ✅ `Client::from_env`, structured `ApiError`

## v0.3 Feature parity ✅
- ✅ Auth: anonymous sign-in, TOTP MFA, identity linking, sign-out scopes, auto-refreshing persisted sessions
- ✅ Storage: resumable (TUS) uploads, image transformations, metadata, streaming
- ✅ Edge Functions: regions, headers, per-call timeouts, binary bodies
- ✅ Realtime: WebSocket client, Broadcast, Presence, Postgres Changes, heartbeats, reconnects
- ✅ Management API (optional): projects, API keys, SQL, secrets, functions
- ✅ Typed queries and type generation from the database schema
- 🟡 Storage vector buckets, Realtime HTTP authorization helpers, passkeys: not yet

## v0.4 Verification groundwork 🟡
- ✅ Fuzzing of every parser in CI; no-panic stress tests
- ✅ Verification scope and trusted assumptions written down ([VERIFICATION.md](VERIFICATION.md))
- ✅ Pure modules separated from IO, ready for contracts
- ✅ Coverage, release automation, benchmarks against supabase-js and supabase-go
- ⛔ **Formal proofs** (no-panic, round-trip, bounds, session transitions): need the Rattle toolchain

## v0.5 Hardening ✅
- ✅ A review of every module, with a failing test written first for each bug: Realtime rejoins, session storage failures, resumable uploads, URL and header checks, the TLS bridge
- ✅ Phone, ID-token, SSO/SAML and Web3 sign-in; bucket limits; the rest of PostgREST's common options
- ✅ Every `std` name in use checked against Rattle's library source, and Rattle-only branches removed
- ✅ The TLS bridge tested against its own TLS server, on Linux and Windows

## v1.0 Stable experimental SDK ⛔
Blocked on the two ⛔ items above. What's left once a Rattle machine exists:
1. `bazel build //:supabase //examples/...` and `bazel test //...` green on Rattle, with the
   self-hosted workflow on every push.
2. The planned contracts in VERIFICATION.md proved.
3. A published benchmark run and the compatibility matrix rechecked.
4. API freeze: anything renamed before then gets a deprecation alias.
