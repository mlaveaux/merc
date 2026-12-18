
# Overview

This crate provides functionality for working with (variability) parity games.
This includes reading and writing for parity games in the
[PGSolver](https://github.com/tcsprojects/pgsolver) `.pg` format. For
variability parity games this format is extended with the set of feature
configurations for which each edge is enabled, in a corresponding `.vpg` format. These games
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

## Family-based model checking

A *feature transition system* (FTS) describes a family of products in a single
transition system: every transition carries a *feature expression*, a boolean
function over the features, and a product has exactly the transitions whose
expression it satisfies. Given a feature diagram, an FTS and a modal
mu-calculus formula, `translate_vpg` generates one variability parity game for
all products. A product satisfies the formula iff player even wins the initial
vertex, vertex 0, for the configuration of that product.

### Feature expressions

Feature expressions are written as binary decision diagrams, in both the feature
diagram and the FTS:

```text
expr ::= 'tt' | 'ff' | 'node' '(' feature ',' expr ',' expr ')'
```

Here `tt` and `ff` are true and false, and `node(f, x, y)` means "if feature `f`
is selected then `x`, else `y`". So `node(f, tt, ff)` requires `f`, `node(f, ff,
tt)` excludes it, and `node(f, node(g, tt, ff), ff)` requires both `f` and `g`.
Every feature must be declared in the feature diagram. The expression need not
be ordered or reduced. There are no other operators: a conjunction or negation
must be expanded into nodes first. In an mCRL2 specification this corresponds to
the following sort, where `Feature` enumerates the features:

```text
sort Feature = struct Dollar | Euro;
     FExpr = struct tt | ff | node(Feature, FExpr, FExpr);
```

### Feature diagram (`.fd`)

A feature diagram is a text file of two lines. The first declares the features,
separated by commas. The second is a feature expression that describes the valid
products. Further lines are ignored. This example has two features, of which at
least one must be selected:

```text
Dollar,Euro
node(Dollar, tt, node(Euro, tt, ff))
```

### Feature transition system (`.aut`)

An FTS is a labelled transition system in the
[Aldebaran](https://cadp.inria.fr/man/aut.html) `.aut` format, where the
argument of the action is the feature expression of the transition:

```text
des (0, 3, 2)
(0, "insert(tt)", 1)
(1, "coffee(node(Dollar, tt, ff))", 0)
(1, "tea(node(Euro, tt, ff))", 0)
```

 - A label is a single action. Multi-actions such as `a|b` are rejected.
 - An action without arguments, and the internal action `i`, is enabled for all
   products.
 - Only the first argument is read. Actions cannot carry other data, since all
   arguments are removed before labels are matched against the formula. Encode
   data in the action name instead, such as `insert_5(tt)`.

### Modal formulas

Formulas use the mCRL2 syntax, without quantifiers. Write actions without their
feature expression: `<tea>true` matches the label `tea(node(Euro, tt, ff))`,
whereas `<tea(tt)>true` is rejected. A warning is logged for an action that does
not occur in the FTS. Declaring the actions with `act` is
optional. If any action is declared then all actions of the formula must be,
without arguments.

### Translating and solving

The `merc-vpg` tool translates and solves from the command line:

```bash
merc-vpg translate-vpg machine.fd machine.aut formula.mcf machine.vpg
merc-vpg solve machine.vpg
```

The same from Rust, for the files above:

```rust
use merc_symbolic::BddOps;
use merc_syntax::UntypedStateFrmSpec;
use merc_vpg::FeatureDiagram;
use merc_vpg::VertexIndex;
use merc_vpg::VpgSolver;
use merc_vpg::read_fts;
use merc_vpg::solve_variability_zielonka;
use merc_vpg::translate_vpg;

let diagram = b"Dollar,Euro
node(Dollar, tt, node(Euro, tt, ff))
";
let machine = br#"des (0, 3, 2)
(0, "insert(tt)", 1)
(1, "coffee(node(Dollar, tt, ff))", 0)
(1, "tea(node(Euro, tt, ff))", 0)
"#;

let backend = oxidd::bdd::new_manager(1024, 1024, 1);
let diagram = FeatureDiagram::from_reader(&backend, diagram as &[u8]).unwrap();
let fts = read_fts(&backend, machine as &[u8], diagram.features().clone()).unwrap();
let formula = UntypedStateFrmSpec::parse("[insert]<tea>true").unwrap();

let game = translate_vpg(&backend, &fts, &diagram, formula).unwrap();
let [even, _odd] = solve_variability_zielonka(&game, VpgSolver::Family, false).unwrap();

// The formula holds for exactly the valid products that have the feature Euro.
let euro = &diagram.features()["Euro"];
let expected = backend.and(diagram.configuration(), euro).unwrap();
assert!(even[VertexIndex::new(0)] == expected);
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

`translate_vpg` now supports all regular formulas in modalities, as `translate`
already did. It rejects formulas in which an action has arguments, which never
matched a transition.

Fixed the translation of a choice in a box modality, which was translated to a
disjunction, and of `R+` where `R` contains a sequence or iteration, which
resulted in a panic. Edges of a `.vpg` file with the empty configuration set are
now read as never enabled, instead of enabled for all configurations.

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