# Building with the Rattle toolchain

CI checks the crate with stock Rust on every push, because a GitHub-hosted
runner can't bootstrap Rattle. The real build, and the proofs, need a machine
with the toolchain. **Nobody has done this for supabase-rattle yet**, so
expect to find problems, and please report them.

## What you need

- x86-64 Linux. On Windows, WSL 2 (`wsl --install -d Ubuntu` in an
  administrator PowerShell, then reboot). WSL gets half of the computer's
  memory by default; raise that with `memory=` in `%UserProfile%\.wslconfig`.
- 32 GB of memory for Rattle itself, and about 10 GB of disk.
- 4 to 6 hours on 12 cores, once, to build the compiler.
- `rustup`, a C toolchain and Git.

## Build the compiler

```sh
sudo apt install build-essential git
git clone https://github.com/anthropics/rattle
git clone https://github.com/Layfate/supabase-rattle

(cd rattle/antt && rustup target add x86_64-unknown-linux-musl)
(cd rattle/rattle && ./bootstrap.sh)     # writes build/rattle
```

Rattle's own README has the current steps; follow it where the two differ.

## Build the crate

```sh
# Bazelisk picks the Bazel version from .bazelversion.
mkdir -p ~/bin
curl -Lo ~/bin/bazel https://github.com/bazelbuild/bazelisk/releases/latest/download/bazelisk-linux-amd64
chmod +x ~/bin/bazel

# MODULE.bazel expects Rattle at ../rattle/rattle; put an override in
# user.bazelrc if yours is elsewhere.
cd supabase-rattle
bazel build --output_groups=code //:supabase   # 1. compiles, and proves nothing
bazel build //:supabase                        # 2. proves freedom from UB
bazel test //:supabase_test                    # 3. every #[test], mock servers included
bazel build //examples/...
```

Do them in that order: the first step shows dialect errors without waiting
for proofs. If it passes and the second doesn't, the tests can still run
with `proved = False` on both the library and the test in `BUILD.bazel`.
Such a build guarantees nothing, so don't commit that.

If something doesn't compile, it's most likely one of the dialect
differences listed in [CONTRIBUTING.md](../CONTRIBUTING.md#writing-code-that-rattle-accepts).
Please [open an issue](https://github.com/Layfate/supabase-rattle/issues/new/choose)
with the error.

## As a CI runner

`.github/workflows/rattle.yml` runs the build on a self-hosted runner:

1. On the Linux machine above, add a runner to the repository
   (Settings → Actions → Runners → New self-hosted runner) and give it the
   label `rattle`.
2. Keep the built Rattle checkout at `../rattle` relative to the runner's
   work folder, so Bazel's cache survives between runs.
3. Set the repository variable `RATTLE_RUNNER` to `true`. From then on every
   push to `main` builds with Rattle; before that, the workflow only runs
   when started by hand, so pushes don't wait for a runner that isn't there.
