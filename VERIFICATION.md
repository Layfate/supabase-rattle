# Verification: scope and trusted assumptions

Rattle can prove a program free of undefined behavior, and can check
functional contracts (`requires` / `ensures`) down to machine code. This file
says how much of that supabase-rattle has today, and what it rests on.

## Status

**No proof has been run yet.** The crate has not been compiled by the Rattle
toolchain: it needs x86-64 Linux, hours of bootstrap and 32 GB of memory,
which the hosted CI runners don't have (see [docs/RATTLE.md](docs/RATTLE.md)).
Everything below marked *planned* waits on that. What has been checked is that
every `std` name that the crate uses exists in Rattle's library source. That
says nothing about types, or about what the prover accepts.

| Property | How it's checked today | Planned |
|---|---|---|
| No undefined behavior anywhere | Safe Rust only (no `unsafe`) | Rattle's automatic UB-freedom proof on `bazel build` |
| Parsers never panic (JSON, HTTP head, chunked bodies, URL, WebSocket frames, base64, JWT claims) | libFuzzer on every push (`fuzz/`), 128,000 fixed-seed stress inputs in `cargo test` | `ensures` "returns" (no abort) contracts for every input |
| JSON round-trips (`parse(write(v)) == v`) | Fuzz and stress assertions | Contract on `write_string` / `parse` |
| URL and query encoding output only unreserved bytes and `%XX` | Fuzz assertion | Contract on `encode_component` |
| Chunked decoding gives the same body whole or in pieces | Fuzz assertion | Contract on `ChunkedDecoder::feed` |
| Bounds: response, head, frame and nesting caps | Unit and mock tests | Contracts on the readers |
| No overflow on untrusted sizes | Checked / saturating arithmetic, reviewed | Rattle proves overflow is impossible or aborts |
| Session state machine allows only listed transitions | Exhaustive unit test over all phase × event pairs (`session::transition`) | Contract on `transition`; invariant that `SignedOut` holds no session |
| SHA-256, SHA-1, HMAC, base64 match their specs | Standard test vectors (FIPS 180-4, RFC 2202, RFC 4648, RFC 7636) | Functional spec proofs are possible but not planned for v1.0 |
| Behaves like Supabase expects | Integration tests against a real local stack in CI, including RLS | — |

The pure modules were kept free of IO so they can be proved on their own:
`json`, `url`, `base64`, `sha1`, `pkce`, `http` (encoding and parsing),
`websocket` (`encode_frame`, `parse_frame`), `session::transition`,
`realtime::apply_presence_diff`, `codegen`.

## Trusted assumptions

Even with every planned proof done, these are assumed, not proved:

1. **The Rattle toolchain** (compiler, proof checker, `std`) is correct.
2. **The operating system**: sockets, `/dev/urandom`, the file system and the
   clock behave as documented.
3. **The TLS bridge** and its dependencies (rustls, aws-lc-rs, webpki-roots)
   verify certificates correctly, and the loopback link between your program
   and the bridge is private. These are ordinary Rust, not Rattle.
4. **Supabase** implements its documented APIs. The SDK checks the shape of
   what comes back, not that it is true.
5. **Decoded JWT claims are not verified.** `jwt_claims`, `Session::claims`
   and `Mfa::assurance_level` read the token without checking its signature.
   That is fine for display and for choosing what to do next, never for
   access control; the server checks the signature on every request.
6. **SHA-1** is used only where a protocol requires it (WebSocket handshake,
   TOTP in tests), not for security.
