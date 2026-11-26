# Overview

The `merc_linearisation` crate linearises a type checked mCRL2 process
specification, as produced by `merc_process`, into a linear process
specification (LPS) of `merc_lps`. The design is described in
`docs/linearisation_plan.md` in the repository.

The linearisation itself is not implemented yet: [linearise] currently rejects
every specification with `LinearisationError::NotImplemented`. The crate does
contain the test harnesses that the implementation is developed against: a
comparison with the mCRL2 toolset up to strong bisimilarity, and a port of the
linearisation tests of mCRL2.

## Testing against the mCRL2 toolset

The test files `tests/mcrl2_*.rs` compare with the mCRL2 toolset. They run
the `mcrl22lps` and `lps2lts` binaries from the directory in the `MCRL2_PATH`
environment variable, for example `mCRL2/build/stage/bin`, and skip that
comparison when it is not set. Most of them are generated from mCRL2's own
linearisation tests by `scripts/port_mcrl2_tests.py`.

## Usage

```rust
use merc_linearisation::LineariseOptions;
use merc_linearisation::linearise;
use merc_process::ProcessSpecification;
use merc_syntax::UntypedProcessSpecification;

let spec = UntypedProcessSpecification::parse("act a; proc P = a . P; init P;").unwrap();
let spec = ProcessSpecification::from_untyped(spec).unwrap();
assert!(linearise(&spec, &LineariseOptions::default()).is_err());
```

## Safety

This crate contains no unsafe code.

## Minimum Supported Rust Version

We do not maintain an official minimum supported rust version (MSRV), and it
may be upgraded at any time when necessary.

## License

All MERC crates are licensed under the `BSL-1.0` license. See the
[LICENSE](https://raw.githubusercontent.com/MERCorg/merc/refs/heads/main/LICENSE)
file in the repository root for more information.
