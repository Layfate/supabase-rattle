# Changelog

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
