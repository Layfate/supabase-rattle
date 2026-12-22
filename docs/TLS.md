# HTTPS and hosted projects

Rattle's `std` has TCP sockets but no TLS, and TLS is not something to write
by hand. So supabase-rattle speaks plain HTTP to a **local TLS bridge**,
which speaks HTTPS to Supabase using a vetted TLS library.

```
your Rattle program ──HTTP──▶ 127.0.0.1:8443 (tls-bridge) ──HTTPS──▶ abc.supabase.co
```

The same applies to `wss://` for Realtime: the bridge forwards the
WebSocket's bytes like any others.

## With the bundled bridge

`tools/tls-bridge` is a 400-line program on top of
[rustls](https://github.com/rustls/rustls) (with aws-lc-rs and post-quantum
key exchange) and the Mozilla root certificates from webpki-roots. Release
builds for Linux, macOS and Windows are attached to each
[GitHub release](https://github.com/Layfate/supabase-rattle/releases).

```sh
cargo run --release -p tls-bridge -- --target abc.supabase.co --listen 127.0.0.1:8443
```

```rust
let options = ClientOptions::default().tls_bridge("127.0.0.1:8443");
let client = Client::with_options("https://abc.supabase.co", "sb_publishable_...", options)?;
```

or, with `Client::from_env()`, set `SUPABASE_TLS_BRIDGE=127.0.0.1:8443`.

The client keeps `https://abc.supabase.co` as the URL: the `Host` header,
signed URLs and redirects all use the real name. Only the TCP connection goes
to the bridge.

What the bridge guarantees:

- **It connects only to `--target`.** Whatever a client sends, it cannot
  reach another host through it.
- **It checks the certificate** against the Mozilla roots and the host name
  against `--target`. There is no option to turn that off.
- **It doesn't look at the traffic.** It forwards bytes in both directions
  and never parses, logs or stores them, so keys and tokens pass through
  unrecorded.
- **It says why it failed.** If the target can't be reached, or its
  certificate doesn't check out, the client gets an HTTP 502 with
  `"code":"tls_bridge"` and the reason, and nothing was sent.
- **It listens on loopback by default**, and warns if you bind it to
  anything else. Anyone who can reach its port can use it to talk to your
  project (with their own key), so keep it on 127.0.0.1 or a private
  network namespace.

One bridge serves one host. To use the Management API as well, run a second
one with `--target api.supabase.com`.

## With stunnel or another proxy

Anything that accepts plain TCP and opens verified TLS to one host works.
For example, stunnel:

```ini
; stunnel.conf
[supabase]
client = yes
accept = 127.0.0.1:8443
connect = abc.supabase.co:443
verifyChain = yes
CAfile = /etc/ssl/certs/ca-certificates.crt
checkHost = abc.supabase.co
sni = abc.supabase.co
```

Make sure the proxy verifies the certificate chain *and* the host name; some
proxies don't by default.

## What is trusted

The bridge (or proxy), its TLS library, the root certificates and the
loopback interface are outside what Rattle can prove. See
[VERIFICATION.md](../VERIFICATION.md#trusted-assumptions).
