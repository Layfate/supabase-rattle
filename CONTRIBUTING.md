# Contributing

Thanks for helping. The most useful contributions right now:

1. **Building it with Rattle.** If you have a Rattle toolchain, run `bazel build --output_groups=code //:supabase` (compile only), then `bazel build //:supabase` (compile and prove) and `bazel test //:supabase_test`, and open an issue or a pull request with whatever breaks.
2. **Trying it against a local Supabase** (`supabase start`) and reporting any endpoint that behaves differently from the mock tests.
3. **Proofs.** Contracts for the pure parsers, starting with "never panics".

## Checking a change

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

CI runs the same checks on Ubuntu, the tests on Windows too, then the integration tests against a real local Supabase. To run those yourself, with Docker and the Supabase CLI:

```sh
supabase start
supabase status -o env   # then export SUPABASE_URL, and the keys as
                         # SUPABASE_PUBLISHABLE_KEY / SUPABASE_SECRET_KEY
SUPABASE_INTEGRATION=1 cargo test integration_tests
```

Fuzzing needs nightly Rust and cargo-fuzz: `cd fuzz && cargo +nightly fuzz run json`.

Add a test for every change: a unit test beside the code for pure logic, a test in `src/mock_tests.rs` for anything that goes over the network, and one in `src/integration_tests.rs` if it depends on how Supabase behaves.

## Writing code that Rattle accepts

The crate has to build both as stock Rust and as Rattle's [Rust dialect](https://github.com/anthropics/rattle/blob/main/rattle/tests/dialect/README.md). The dialect is close to Rust 2024, but it is stricter in a few places that rustc won't catch:

- **`String` doesn't deref to `str`.** Write `text.as_str()` when passing a `String` where a `&str` is wanted, and don't index a `String` with `&s[..]`.
- **Spell out derefs of `&&str`** (`*value`) instead of relying on auto-deref. Clippy's `explicit_auto_deref` is allowed in `lib.rs` for this reason.
- **Arithmetic panics on overflow, and a panic aborts the process.** Use `wrapping_*`, `checked_*` or `saturating_*` wherever input could overflow, as `pkce.rs` and `http.rs` do.
- **Don't destructure arrays** with patterns like `let [a, b] = array;`. Index them instead.
- **No procedural macros, no build scripts and no crates.** Everything lives in `src/`. (`tools/tls-bridge` and `fuzz/` are ordinary Rust and may use crates; the library may not.)
- **`env!` reads only Bazel's `crate_env`.** Keep `BUILD.bazel`'s `CARGO_PKG_VERSION` equal to `Cargo.toml`'s version; the release workflow checks it.
- **Locks:** call `crate::sync::lock(&mutex)`, not `mutex.lock()`, so that a poisoned lock is handled in one place.
- **`std` in a `.rs` file is Rust's.** There, `std::sync` and `std::thread` have the signatures that Rust's do (`std::lang::rust` in Rattle's library), and `cfg(unix)` holds. No Rattle-only branches are needed.
- **Avoid `let ... else`** as well as let chains, for the same reason.
- **Avoid newer syntax** such as `let` chains, since the dialect may not have it. Clippy's `collapsible_if` is allowed for this reason.
- **Only an unconfined function can use a socket.** The crate root is a `.rs` file, which makes the whole crate unconfined, so this holds as long as the root stays `lib.rs`.

## Commits

Keep commits focused, with a message that says what changed and why.
