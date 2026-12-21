# Contributing

Thanks for helping. The most useful contributions right now:

1. **Building it with Rattle.** If you have a Rattle toolchain, run `bazel build //:supabase` and `bazel test //:supabase_test`, and open an issue or a pull request with whatever breaks.
2. **Trying it against a local Supabase** (`supabase start`) and reporting any endpoint that behaves differently from the mock tests.
3. **Proofs.** Contracts for the pure parsers, starting with "never panics".

## Checking a change

```sh
cargo fmt
cargo clippy --all-targets -- -D warnings
cargo test
```

CI runs the same checks on Ubuntu. Add a test for every change: a unit test beside the code for pure logic, or a test in `src/mock_tests.rs` for anything that goes over the network.

## Writing code that Rattle accepts

The crate has to build both as stock Rust and as Rattle's [Rust dialect](https://github.com/anthropics/rattle/blob/main/rattle/tests/dialect/README.md). The dialect is close to Rust 2024, but it is stricter in a few places that rustc won't catch:

- **`String` doesn't deref to `str`.** Write `text.as_str()` when passing a `String` where a `&str` is wanted, and don't index a `String` with `&s[..]`.
- **Spell out derefs of `&&str`** (`*value`) instead of relying on auto-deref. Clippy's `explicit_auto_deref` is allowed in `lib.rs` for this reason.
- **Arithmetic panics on overflow, and a panic aborts the process.** Use `wrapping_*`, `checked_*` or `saturating_*` wherever input could overflow, as `pkce.rs` and `http.rs` do.
- **Don't destructure arrays** with patterns like `let [a, b] = array;`. Index them instead.
- **No procedural macros, no build scripts and no crates.** Everything lives in `src/`.
- **Avoid newer syntax** such as `let` chains, since the dialect may not have it. Clippy's `collapsible_if` is allowed for this reason.
- **Only an unconfined function can use a socket.** The crate root is a `.rs` file, which makes the whole crate unconfined, so this holds as long as the root stays `lib.rs`.

## Commits

Keep commits focused, with a message that says what changed and why.
