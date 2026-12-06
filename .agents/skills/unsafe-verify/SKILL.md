---
name: unsafe-verify
description: Verify unsafe or concurrent code with miri, loom, kani, and the address/thread sanitizers, matching what merc CI runs. Use when a change touches unsafe blocks, atomics, locks, allocators, or the aterm, sharedmutex, unsafety, or collections crates.
---

# Verify unsafe and concurrent code

Plain tests are not sufficient evidence for `unsafe` or lock-free code in this repository — CI additionally runs miri, loom, kani, and both sanitizers. Run the relevant subset locally before committing; scope to the affected crate with `-p <crate>` because these runs are slow.

Which verifier applies:

- **miri** — any `unsafe` code (undefined behaviour, aliasing, leaks).
- **loom** — concurrency permutations; find the loom-gated tests with `grep -rl loom crates --include=*.rs`.
- **sanitizers** — ASan for memory errors, TSan for data races, on the real (non-interpreted) build, and UBSan for undefined behaviour in the C and C++ code (Sylvan, mCRL2), which miri cannot call into.
- **kani** — proof harnesses; find them with `grep -rl kani::proof crates --include=*.rs`.

## Instructions

### Miri

Needs nightly with the `miri` and `rust-src` components (`rustup +nightly component add miri rust-src`):

```bash
cargo +nightly xtask miri nextest run --no-fail-fast -p <crate>
```

The xtask sets the `MIRIFLAGS` that CI uses. (`cargo +nightly xtask miri test -p <crate>` works without nextest.) Note that CI deliberately does **not** pass `--include-ignored` to miri — long-running ignored tests stay excluded — so do not add it here either. Miri is very slow; do not run it workspace-wide unless asked.

When writing tests for unsafe code, state the postcondition as an assertion instead of comparing against one memorized output, and give miri its own small deterministic test (see "Tests" in `AGENTS.md`; `crates/core/aterm/tests/miri_aterm.rs` shows the pattern).

### Loom

Loom tests are behind `--cfg loom` and named with `loom`; CI runs them in release mode:

```bash
cargo xtask loom nextest run --no-fail-fast --release -- --include-ignored loom
```

### Sanitizers (via xtask)

The `xtask` crate wraps the RUSTFLAGS/target setup. Needs nightly with `rust-src`:

```bash
cargo +nightly xtask address-sanitizer test --no-fail-fast   # ASan; also run in tools/mcrl2 if affected
cargo +nightly xtask thread-sanitizer test --no-fail-fast    # TSan
```

```bash
cargo xtask undefined-sanitizer test --no-fail-fast            # UBSan; C and C++ only, needs clang and its runtime (libclang-rt-dev), not nightly
```

Everything after `address-sanitizer`/`thread-sanitizer`/`undefined-sanitizer` is passed through to cargo, so `-p <crate>` works. The xtask compiles the C and C++ code with clang unless `CC`/`CXX` are set, to match rustc's LLVM sanitizer runtimes.

The Sylvan backends are behind optional features, so a change to `merc_sylvan` or to code that uses it needs them to be tested at all: add `--features merc_symbolic/sylvan,merc_vpg/sylvan,merc-sym/sylvan` in the root workspace and `--features merc-lps/sylvan,merc-pbes/sylvan` in `tools/mcrl2`, as the ASan and UBSan workflows do.

### Kani

Only if [Kani](https://model-checking.github.io/kani/) is installed; run it in the directory of the crate with the harnesses. `.github/workflows/test_kani.yml` lists the crates that CI proves:

```bash
cd crates/core/unsafety && cargo kani
```

### Reporting

State explicitly which verifiers were run and which were skipped (and why, e.g. tool not installed) — a green `cargo test` alone does not validate an unsafe change here.
