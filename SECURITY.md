# Security

## Reporting a problem

Please report vulnerabilities privately, through GitHub's
[security advisories](https://github.com/Layfate/supabase-rattle/security/advisories/new),
not in a public issue. Say what you found, how to reproduce it, and what it
affects. Expect an answer within a week.

This is an experimental SDK for a research-preview language. It has not had
an independent security review. Don't rely on it to protect anything
valuable yet.

## How the SDK handles secrets

- **Keys go where Supabase expects them.** New `sb_publishable_` and
  `sb_secret_` keys are sent only in the `apikey` header, never as
  `Authorization: Bearer`. Legacy JWT keys are also sent as Bearer, as the
  legacy API requires. A user's access token is sent as Bearer only on
  requests made as that user.
- **Debug output is redacted.** `{:?}` on a `Client`, `Request`, `Session`,
  `TotpEnrollment` or `ManagementClient` shows the kind of key or `[redacted]`,
  never the value. Request headers named `apikey`, `authorization`, `cookie`
  and `x-signature` are redacted. The SDK itself logs nothing.
- **Sessions on disk.** `FileStore` writes the session (which holds a
  refresh token, as good as a password) with mode `0600` on Unix, through a
  temporary file and a rename. Put it in a directory only your app can read.
- **Refresh tokens are used once.** `SessionManager` refreshes under a lock,
  because Auth rotates refresh tokens and would reject a second use of the
  old one. A refresh token that Auth refuses signs the user out locally. If
  the store can't save a new one, the manager keeps it in memory and tries
  again on the next use (`SessionManager::is_saved`).
- **Signing out** forgets the session in memory even if the server or the
  store fails. If the store fails, `sign_out` returns its error: the old
  session may still be on disk.
- **Randomness.** PKCE verifiers come from `/dev/urandom`; on a system
  without it, generating one fails rather than falling back to anything
  weaker. WebSocket masks and handshake nonces, which needn't be secret,
  fall back to a clock-based hash there.
- **Secret keys bypass row level security.** Use a publishable key in
  anything that runs on a user's machine.

## TLS

The SDK contains no cryptography for transport security. HTTPS goes through
a separate bridge process built on rustls; see [docs/TLS.md](docs/TLS.md)
for what it does and doesn't guarantee.

## Hardening in the code

- Responses are capped (64 MiB by default, `ClientOptions::max_response_bytes`)
  and so are response heads (64 KiB), WebSocket messages (16 MiB) and JSON
  nesting (128 levels).
- A request whose headers have characters that HTTP doesn't allow is refused
  with `Error::InvalidInput`, and so is a URL with a space or a control
  character. Caller input can't split a request. The error names the header,
  but not its value.
- Every parser is fuzzed (`fuzz/`, on every push and longer each week) and
  stress-tested with fixed-seed random input in `cargo test`.
- Arithmetic on untrusted sizes is checked or saturating: in Rattle an
  overflow aborts the process.

See [VERIFICATION.md](VERIFICATION.md) for what is proved, what is only
tested, and what is assumed.
