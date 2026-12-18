
# Overview

This crate provides functionality for working with (variability) parity games.
This includes reading and writing for parity games in the
[PGSolver](https://github.com/tcsprojects/pgsolver) `.pg` format. For
variability parity games this format is extended with feature configurations
encoded as BDDs on the edges, with a corresponding `.vpg` format. These games
can be solved using Zielonka's recursive algorithm, displayed in
[Graphviz](https://graphviz.org/) `DOT` format and generated from modal
mu-calculus formulas.

A central `PG` or parity game trait is used to allow writing generic algorithms
for (variability) parity games. Various helpers are introduced for working with
`strong` types for priorities, explicitly representing the even and odd players
etc. This crate uses [OxiDD](https://oxidd.net/) for the binary decision
diagrams, which are used to represent feature configurations in variability
parity games, and for the state and edge sets of `SymbolicParityGame`, a
purely symbolic (LDD-based) game representation and solver.

## Usage

Reading a `.pg` from disk and subsequently solving it can simply be done as
follows.

```rust
use merc_vpg::read_pg;
use merc_vpg::solve_zielonka;

let parity_game = read_pg(b"parity 3;
0 0 0 1;
1 0 0 2;
2 1 0 2;
" as &[u8]).unwrap();

// Solve the game, produces a full solution for all vertices.
let (_solution, _strategy) = solve_zielonka(&parity_game, false);
```

### Variability parity game (`.vpg`)

The game can be written with `write_vpg` and read with `read_vpg`. The format
extends PGSolver's `.pg` with headers for the features and the valid
configurations, and with the configurations of every edge:

```text
game   ::= ('features' <name> (',' <name>)* ';')?
           'confs' set ';'
           'parity' <number of vertices> ';' vertex*
vertex ::= <index> <priority> <owner> edge (',' edge)* ';'
edge   ::= <index> | <index> '|' set
set    ::= (cube ('+' cube)*)?
cube   ::= ('0' | '1' | '-')+
```

Each header and each vertex is on a line of its own. The owner is `0` for even
and `1` for odd, the highest priority that occurs infinitely often determines
the winner, and vertex 0 is the initial vertex. Vertex names, which `.pg`
allows, are not supported.

A set is a union of cubes, and a cube has one character per feature, in the order
of the `features` header: selected (`1`), not selected (`0`) or either (`-`). The
union of no cubes is the empty set, so `confs ;` means that there are no valid
configurations, and the edge `3|` is never enabled. An edge without `|` is
enabled for all configurations. If the `features` header is missing then the
number of features is the length of the first cube of `confs`, and they are named
`f0`, `f1`, and so on.

The following game has the two features and the valid products of the feature
diagram above:

```text
features Dollar,Euro;
confs 1-+01;
parity 2;
0 0 0 0|-0,1|-1;
1 1 1 1|--;
```

## Changelog

### Unreleased

Edges of a `.vpg` file with the empty configuration set are now read as never
enabled, instead of enabled for all configurations.

The `.vpg` format has a `features` header with the names of the features, so that
games without valid configurations can be read as well. Files without this header
can still be read, but earlier versions cannot read files that have it. Cubes that
are shorter than the number of features are now rejected.

### 3.0.0

Added a symbolic (LDD-based) parity game representation and solver, alongside
the existing explicit one: `SymbolicParityGame`. This includes winning strategy
computation, `verify_symbolic_strategy` to check the resulting strategy, and the
partial solvers of `partial_solve` for incomplete parity games.

Parity games now store their vertices, edges, owners and priorities in
compressed vectors to reduce memory usage. The `PGBuilder` trait abstracts over
`ParityGameBuilder`, so that the exploration of a parity game can also discard
the result.

Fixed the `alternative_solving` flag of `solve_variability_zielonka`, which was
inverted. The optional vertex names of the PGSolver format are now ignored, and
invalid vertex owners result in an error instead of a panic.

### 2.0

Added strategy computations to the regular Zielonka solver, which can also be
checked for correctness using the `verify_solution` function.

Extended the translation of modal equation systems to deal with regular formulas
and various edge cases.

Added translation for modal mu-calculus formulas and labelled transition systems
to regular parity games, was only implemented for feature transition systems and
variability parity games.

Added the `clap` feature to conditionally enable the `clap` dependency to derive
some convenience traits.

Optimised the implementation to avoid unnecessary `with_manager_shared` calls
when operating on BDDs. This is important since `oxidd` is otherwise not
efficient when doing many individual operations.

## Authors

The implementation of this crate was developed by Sjef van Loo and Maurice
Laveaux. The theoretical foundations were laid by Maurice Ter Beek, Erik de Vink
and Tim A.C. Willemse, in the following publication:

  > Maurice Ter Beek, Maurice Laveaux, Sjef van Loo, Erik de Vink and Tim A.C. Willemse. "Family-Based Model Checking Using Variability Parity Games". XXX.

The symbolic (partial) solvers for incomplete parity games are based on the
following publication:

  > Maurice Laveaux, Wieger Wesselink, Tim A.C. Willemse, *On-The-Fly Solving
  > for Symbolic Parity Games*, TACAS 2022, LNCS 13244, pp. 137-155.
  > [DOI](https://doi.org/10.1007/978-3-030-99527-0_8)

## Safety

This crate contains no unsafe code.

## Minimum Supported Rust Version

We do not maintain an official minimum supported rust version (MSRV), and it may be upgraded at any time when necessary.

## License

All MERC crates are licensed under the `BSL-1.0` license. See the [LICENSE](https://raw.githubusercontent.com/MERCorg/merc/refs/heads/main/LICENSE) file in the repository root for more information.