use std::panic::AssertUnwindSafe;
use std::panic::catch_unwind;

use merc_data::BasicSort;
use merc_data::ContainerSortKind;
use merc_data::DataApplication;
use merc_data::DataEquation;
use merc_data::DataExpression;
use merc_data::DataFunctionSymbol;
use merc_data::DataVariable;
use merc_data::Mcrl2DataSpecification;
use merc_data::SortAlias;
use merc_data::SortArrow;
use merc_data::SortCons;
use merc_data::SortExpression;
use merc_explore::ExplorationStrategy;
use merc_lowering::lower_data_specification;
use merc_pbes::AppliedPbesTransformation;
use merc_pbes::EXPLICIT_PBES_PREPROCESSING;
use merc_pbes::FixpointSymbol;
use merc_pbes::Pbes;
use merc_pbes::PbesEquation;
use merc_pbes::PbesExpression;
use merc_pbes::PbesGame;
use merc_pbes::PbesTransformation;
use merc_pbes::PbesVertexLabel;
use merc_pbes::PropositionalVariable;
use merc_pbes::PropositionalVariableInstantiation;
use merc_pbes::RhsTransform;
use merc_pbes::SYMBOLIC_PBES_PREPROCESSING;
use merc_pbes::SrfExplorer;
use merc_pbes::TransformedPbes;
use merc_pbes::explore_pbes;
use merc_pbes::explore_pbes_parallel;
use merc_pbes::explore_pbes_symbolic_game;
use merc_pbes::pbes_to_srf;
use merc_pbes::quantifiers_inside;
use merc_pbes::read_pbes;
use merc_pbes::simplify_pbes;
use merc_pbes::write_pbes;
use merc_rewriter::InnerDataRewriter;
use merc_rewriter::RewriterKind;
use merc_symbolic::LddBackend;
use merc_symbolic::ReachabilityOptions;
use merc_symbolic::SymbolicLpsOptions;
use merc_syntax::Quantifier;
use merc_syntax::SourceMap;
use merc_syntax::UntypedDataSpecification;
use merc_typecheck::DataSpecification;
use merc_typecheck::NumberEncoding;
use merc_utilities::Boolean;
use merc_utilities::MercError;
use merc_utilities::Timing;
use merc_utilities::optimized_conjunction;
use merc_vpg::ExtendedParityGame;
use merc_vpg::PG;
use merc_vpg::Player;
use merc_vpg::solve_symbolic_zielonka;
use merc_vpg::solve_zielonka;
use test_case::test_case;

/// Explores `pbes` after merging its nested quantifiers and moving them inwards.
fn explore(pbes: &Pbes) -> Result<PbesGame, MercError> {
    explore_with(&quantifiers_inside(pbes), true)
}

/// Explores `pbes`, which the explorer prepares with the usual transformations when `prepare` is
/// true, and with none otherwise.
fn explore_with(pbes: &Pbes, prepare: bool) -> Result<PbesGame, MercError> {
    explore_pbes(
        pbes,
        &rewriter(pbes),
        if prepare { EXPLICIT_PBES_PREPROCESSING } else { &[] },
        None,
        ExplorationStrategy::Bfs,
        &Timing::new(),
    )
}

/// A rewriter for the data expressions of `pbes`.
fn rewriter(pbes: &Pbes) -> InnerDataRewriter {
    InnerDataRewriter::new(RewriterKind::default(), &pbes.data_specification).unwrap()
}

/// As [Pbes::new], with the data specification completed as a reader does.
fn complete_pbes(
    data_specification: Mcrl2DataSpecification,
    global_variables: Vec<DataVariable>,
    equations: Vec<PbesEquation>,
    initial_state: PropositionalVariableInstantiation,
) -> Pbes {
    let mut pbes = Pbes::new(data_specification, global_variables, equations, initial_state);
    pbes.data_specification = pbes.complete_data_specification().unwrap();
    pbes
}

/// The winner of the initial vertex of `game`.
fn solve(game: &PbesGame) -> Player {
    let (solution, _) = solve_zielonka(game, false);
    if solution[Player::Even.to_index()][*game.initial_vertex()] {
        Player::Even
    } else {
        Player::Odd
    }
}

/// The user defined part of the data specification `source`, which has no constructors: this is what
/// a `.pbes` file stores.
fn data_specification(source: &str) -> Mcrl2DataSpecification {
    let untyped = UntypedDataSpecification::parse(source).unwrap();
    let maps = untyped.map_declarations.len();
    let equations = untyped
        .equation_declarations
        .iter()
        .map(|group| group.equations.len())
        .sum();
    let typed =
        DataSpecification::from_untyped_with(untyped, NumberEncoding::MachineWord, &mut SourceMap::new()).unwrap();

    // Lowering places the declarations of the user before the system defined ones.
    let complete = lower_data_specification(&typed);
    Mcrl2DataSpecification::new(
        complete.sorts().to_vec(),
        complete.aliases().to_vec(),
        Vec::new(),
        complete.mappings()[..maps].to_vec(),
        complete.equations()[..equations].to_vec(),
    )
}

/// A data specification that defines the data parts of [example] as maps.
fn example_data_specification() -> Mcrl2DataSpecification {
    data_specification(
        "
        map guard: Nat # Nat -> Bool;
            next: Nat # Nat -> Nat;
            is_three: Nat -> Bool;
            one: Nat;
        var s, n: Nat;
        eqn guard(s, n) = s == 1 && 0 < n && n < 3;
            next(s, n) = s + n;
            is_three(s) = s == 3;
            one = 1;
    ",
    )
}

/// The map of `data` with the given name.
fn mapping(data: &Mcrl2DataSpecification, name: &str) -> DataFunctionSymbol {
    data.mappings()
        .iter()
        .find(|symbol| symbol.name().value() == name)
        .unwrap_or_else(|| panic!("no map {name}"))
        .clone()
}

/// The application of the map `name` of `data` to `arguments`.
fn apply(data: &Mcrl2DataSpecification, name: &str, arguments: &[DataExpression]) -> DataExpression {
    DataApplication::with_args(&mapping(data, name), arguments).into()
}

fn nat(name: &str) -> DataVariable {
    DataVariable::with_sort(name, SortExpression::nat().copy())
}

fn instantiation(name: &str, arguments: &[DataExpression]) -> PbesExpression {
    PropositionalVariableInstantiation::new(name, arguments).into()
}

/// `init X(one)` for
///
/// ```text
/// mu X(s: Nat) = (exists n: Nat . guard(s, n) && X(next(s, n))) || Y(s);
/// sigma Y(s: Nat) = is_three(s) && Y(s);
/// ```
///
/// From 1 the guard allows the steps to 2 and 3; from 3 the loop on `Y` decides the solution.
fn example(sigma: FixpointSymbol) -> Pbes {
    let data = example_data_specification();
    let s = nat("s");
    let n = nat("n");
    let s_: DataExpression = s.clone().into();
    let n_: DataExpression = n.clone().into();

    let body = optimized_conjunction([
        apply(&data, "guard", &[s_.clone(), n_.clone()]).into(),
        instantiation("X", &[apply(&data, "next", &[s_.clone(), n_])]),
    ]);
    let x = PbesExpression::or(
        &PbesExpression::exists(std::slice::from_ref(&n), &body),
        &instantiation("Y", std::slice::from_ref(&s_)),
    );
    let y = PbesExpression::and(
        &apply(&data, "is_three", std::slice::from_ref(&s_)).into(),
        &instantiation("Y", std::slice::from_ref(&s_)),
    );

    let initial = PropositionalVariableInstantiation::new("X", &[mapping(&data, "one").into()]);
    complete_pbes(
        data,
        Vec::new(),
        vec![
            PbesEquation::new(
                FixpointSymbol::Mu,
                PropositionalVariable::new("X", std::slice::from_ref(&s)),
                x,
            ),
            PbesEquation::new(sigma, PropositionalVariable::new("Y", std::slice::from_ref(&s)), y),
        ],
        initial,
    )
}

/// The instantiations of `game`, as text and sorted.
fn instantiations(game: &PbesGame) -> Vec<String> {
    let mut result: Vec<String> = game
        .vertex_labels()
        .iter()
        .filter_map(|label| match label {
            PbesVertexLabel::Instantiation(instantiation) => Some(instantiation.to_string()),
            _ => None,
        })
        .collect();
    result.sort();
    result
}

/// With `nu` for `Y` the loop on 3 holds, so `X(1)` is true; with `mu` it is false.
#[test]
#[cfg_attr(miri, ignore)] // Rewriting is too slow under miri
fn test_example() {
    for (sigma, expected) in [(FixpointSymbol::Nu, Player::Even), (FixpointSymbol::Mu, Player::Odd)] {
        let game = explore(&example(sigma)).unwrap();
        assert_eq!(solve(&game), expected, "for {sigma:?}");
        assert_eq!(instantiations(&game).len(), 6, "X and Y for 1, 2 and 3");
    }
}

/// The winner of the initial vertex of the symbolic game of `pbes`, and its number of vertices.
fn solve_symbolic(pbes: &Pbes, reset: bool) -> (Player, String) {
    let rewriter = rewriter(pbes);
    let pbes = TransformedPbes::new(pbes, &rewriter, SYMBOLIC_PBES_PREPROCESSING)
        .unwrap()
        .to_pbes();
    let srf = pbes_to_srf(&pbes, true).unwrap();
    let storage = oxidd::ldd::new_manager(1 << 16, 1 << 14, 1);
    let result = explore_pbes_symbolic_game(
        &storage,
        SrfExplorer::new(&srf, &rewriter, reset).unwrap(),
        &SymbolicLpsOptions::default(),
        &ReachabilityOptions::default(),
        false,
        &Timing::new(),
    )
    .unwrap();
    let count = storage
        .len_cached(&result.vertices, &mut Default::default())
        .to_string();
    let game = ExtendedParityGame::new(result.game, result.initial_vertex, result.sinks);
    (solve_symbolic_zielonka(&game, true).unwrap().0, count)
}

/// As [test_example], explored symbolically.
#[test]
#[cfg_attr(miri, ignore)] // oxidd does not work with miri.
fn test_symbolic_example() {
    for (sigma, expected) in [(FixpointSymbol::Nu, Player::Even), (FixpointSymbol::Mu, Player::Odd)] {
        for reset in [false, true] {
            assert_eq!(
                solve_symbolic(&example(sigma), reset),
                (expected, "6".to_string()),
                "for {sigma:?} and reset = {reset}, X and Y for 1, 2 and 3"
            );
        }
    }
}

/// `nu X(n: Nat) = Y && (is_three(n) || X(next(n, one)))` and `nu Y = Y`: the value of `n` is irrelevant
/// for `Y`, so the vertices of `Y` are only equal when it is reset.
#[test]
#[cfg_attr(miri, ignore)] // oxidd does not work with miri.
fn test_symbolic_reset_of_irrelevant_parameters() {
    let data = example_data_specification();
    let n = nat("n");
    let next = apply(&data, "next", &[n.clone().into(), mapping(&data, "one").into()]);
    let stop = apply(&data, "is_three", &[n.clone().into()]);
    let x = optimized_conjunction([
        instantiation("Y", &[]),
        PbesExpression::or(&stop.into(), &instantiation("X", &[next])),
    ]);
    let pbes = complete_pbes(
        data.clone(),
        Vec::new(),
        vec![
            PbesEquation::new(FixpointSymbol::Nu, PropositionalVariable::new("X", &[n]), x),
            PbesEquation::new(
                FixpointSymbol::Nu,
                PropositionalVariable::new("Y", &[]),
                instantiation("Y", &[]),
            ),
        ],
        PropositionalVariableInstantiation::new("X", &[mapping(&data, "one").into()]),
    );

    // X(1), X(2) and X(3), each with a Y of its own, or a shared one.
    assert_eq!(solve_symbolic(&pbes, false), (Player::Even, "6".to_string()));
    assert_eq!(solve_symbolic(&pbes, true), (Player::Even, "4".to_string()));
}

/// `exists n, m: Nat . guard(one, n) && X`: `m` does not occur, so the explorer removes it instead of
/// enumerating all of `Nat`. The guard has the solutions 1 and 2, so `X` holds.
#[test]
#[cfg_attr(miri, ignore)] // Rewriting is too slow under miri
fn test_unused_quantified_variable_is_removed() {
    let data = example_data_specification();
    let n = nat("n");
    let m = nat("m");
    let guard = apply(&data, "guard", &[mapping(&data, "one").into(), n.clone().into()]);
    let pbes = complete_pbes(
        data,
        Vec::new(),
        vec![PbesEquation::new(
            FixpointSymbol::Nu,
            PropositionalVariable::new("X", &[]),
            PbesExpression::exists(&[n, m], &PbesExpression::and(&guard.into(), &instantiation("X", &[]))),
        )],
        PropositionalVariableInstantiation::new("X", &[]),
    );

    assert_eq!(solve(&explore_with(&pbes, true).unwrap()), Player::Even);
}

/// Alternation: `nu X = Y; mu Y = X` is true and `mu X = Y; nu Y = X` false.
#[test]
#[cfg_attr(miri, ignore)] // Building the rewriter is too slow under miri
fn test_alternation() {
    for (outer, inner, expected) in [
        (FixpointSymbol::Nu, FixpointSymbol::Mu, Player::Even),
        (FixpointSymbol::Mu, FixpointSymbol::Nu, Player::Odd),
    ] {
        let pbes = complete_pbes(
            Mcrl2DataSpecification::default(),
            Vec::new(),
            vec![
                PbesEquation::new(outer, PropositionalVariable::new("X", &[]), instantiation("Y", &[])),
                PbesEquation::new(inner, PropositionalVariable::new("Y", &[]), instantiation("X", &[])),
            ],
            PropositionalVariableInstantiation::new("X", &[]),
        );
        assert_eq!(solve(&explore(&pbes).unwrap()), expected);
    }
}

/// `nu X = exists e: D . e == d && Y(e)` and `mu Y(e: D) = (e == d)`, where the sort `D`
/// has no constructors, so its values cannot be enumerated: the one-point rule eliminates `e`
/// instead, since the guard fixes it to `d`. The explorer does that when it prepares the PBES, and
/// without it the exploration fails.
#[test]
#[cfg_attr(miri, ignore)] // Rewriting is too slow under miri
fn test_one_point_rule() {
    let data = data_specification(
        "
        sort D;
        map d: D;
    ",
    );
    let sort = mapping(&data, "d").sort().protect();
    let e = DataVariable::with_sort("e", sort.copy());
    let is_d = DataExpression::equal(&sort, &e.clone().into(), &mapping(&data, "d").into());
    let x = PbesExpression::exists(
        std::slice::from_ref(&e),
        &PbesExpression::and(&is_d.clone().into(), &instantiation("Y", &[e.clone().into()])),
    );
    let pbes = complete_pbes(
        data,
        Vec::new(),
        vec![
            PbesEquation::new(FixpointSymbol::Nu, PropositionalVariable::new("X", &[]), x),
            PbesEquation::new(
                FixpointSymbol::Mu,
                PropositionalVariable::new("Y", std::slice::from_ref(&e)),
                is_d.into(),
            ),
        ],
        PropositionalVariableInstantiation::new("X", &[]),
    );

    let game = explore(&pbes).unwrap();
    assert_eq!(solve(&game), Player::Even);
    assert_eq!(instantiations(&game), ["X", "Y(d)"]);

    let error = explore_with(&pbes, false).expect_err("e cannot be enumerated");
    assert!(
        error.to_string().contains("Cannot enumerate the values of e"),
        "{error}"
    );

    // The error of a worker thread is returned as well.
    let error = explore_pbes_parallel(&pbes, &rewriter(&pbes), &[], None, 4, false, &Timing::new())
        .expect_err("e cannot be enumerated");
    assert!(
        error.to_string().contains("Cannot enumerate the values of e"),
        "{error}"
    );
}

/// `mu X(s: Nat) = is_three(s) || exists n: Nat . guard(one, n) && X(next(next(one, one), n))` with
/// `init X(one)`: the constant `next(one, one)` is replaced by a variable with the value 2, and the
/// guard has the solutions 1 and 2, so `X` is instantiated for 1, 3 and 4.
#[test]
#[cfg_attr(miri, ignore)] // Rewriting is too slow under miri
fn test_constants_are_replaced_and_put_back() {
    let data = example_data_specification();
    let (s, n) = (nat("s"), nat("n"));
    let one = DataExpression::from(mapping(&data, "one"));
    let two = apply(&data, "next", &[one.clone(), one.clone()]);
    let body = PbesExpression::and(
        &apply(&data, "guard", &[one.clone(), n.clone().into()]).into(),
        &instantiation("X", &[apply(&data, "next", &[two, n.clone().into()])]),
    );
    let formula = PbesExpression::or(
        &apply(&data, "is_three", &[s.clone().into()]).into(),
        &PbesExpression::exists(&[n], &body),
    );
    let pbes = complete_pbes(
        data,
        Vec::new(),
        vec![PbesEquation::new(
            FixpointSymbol::Mu,
            PropositionalVariable::new("X", &[s]),
            formula,
        )],
        PropositionalVariableInstantiation::new("X", &[one]),
    );

    let transformed = TransformedPbes::new(&pbes, &rewriter(&pbes), EXPLICIT_PBES_PREPROCESSING).unwrap();
    assert_eq!(transformed.sigma().len(), 1);
    transformed
        .pbes()
        .check_well_typed()
        .expect_err("the variable of the constant is free");
    let plain = transformed.to_pbes();
    plain.check_well_typed().unwrap();

    let expected = explore_with(&pbes, false).unwrap();
    assert_eq!(solve(&expected), Player::Even);
    assert_eq!(instantiations(&expected).len(), 3, "X for 1, 3 and 4");
    for (pbes, prepare) in [(&pbes, true), (&plain, false), (&plain, true)] {
        let game = explore_with(pbes, prepare).unwrap();
        assert_eq!(solve(&game), Player::Even);
        assert_eq!(instantiations(&game), instantiations(&expected));
    }
}

/// `glob g: Bool; nu X(b: Bool) = val(b == g) && X(!true)` with `init X(g)`: the transformations are
/// recorded in the order in which they are applied, with the value of `g`, and replacing the
/// constants must come last.
#[test]
#[cfg_attr(miri, ignore)] // Rewriting is too slow under miri
fn test_transformations_are_recorded() {
    let boolean = SortExpression::bool();
    let [g, b] = ["g", "b"].map(|name| DataVariable::with_sort(name, boolean.copy()));
    let constant = DataExpression::negation(&DataExpression::bool_literal(true));
    let formula = PbesExpression::and(
        &DataExpression::equal(&boolean, &b.clone().into(), &g.clone().into()).into(),
        &instantiation("X", &[constant]),
    );
    let pbes = complete_pbes(
        Mcrl2DataSpecification::default(),
        vec![g.clone()],
        vec![PbesEquation::new(
            FixpointSymbol::Nu,
            PropositionalVariable::new("X", &[b]),
            formula,
        )],
        PropositionalVariableInstantiation::new("X", &[g.clone().into()]),
    );

    let mut list = vec![
        PbesTransformation::InstantiateGlobalVariables,
        PbesTransformation::Simplify,
        PbesTransformation::QuantifiersInside,
        PbesTransformation::OnePointRuleRewrite,
        PbesTransformation::OrderQuantifiedVariables,
        PbesTransformation::ReplaceConstantsByVariables,
    ];
    let rewriter = rewriter(&pbes);
    let transformed = TransformedPbes::new(&pbes, &rewriter, &list).unwrap();
    let applied = transformed.transformations();
    assert_eq!(applied.iter().map(|applied| applied.kind()).collect::<Vec<_>>(), list);
    let AppliedPbesTransformation::InstantiateGlobalVariables { assignments } = &applied[0] else {
        panic!("the global variables are instantiated first");
    };
    assert_eq!(assignments.variables(), [g]);
    assert!(!transformed.sigma().is_empty());

    list.push(PbesTransformation::Simplify);
    let error = TransformedPbes::new(&pbes, &rewriter, &list)
        .err()
        .expect("the order is wrong");
    assert!(
        error.to_string().contains("after the constants are replaced"),
        "{error}"
    );
}

/// Debug builds assert that the input of the explorer and of the transformations is well typed.
#[test]
#[cfg_attr(miri, ignore)] // Building the rewriter is too slow under miri
#[cfg_attr(not(debug_assertions), ignore)] // This is only checked in debug builds.
fn test_ill_typed_pbes_is_rejected() {
    let undeclared = DataExpression::from(DataVariable::with_sort("b", SortExpression::bool().copy()));
    let pbes = complete_pbes(
        Mcrl2DataSpecification::default(),
        Vec::new(),
        vec![PbesEquation::new(
            FixpointSymbol::Nu,
            PropositionalVariable::new("X", &[]),
            undeclared.into(),
        )],
        PropositionalVariableInstantiation::new("X", &[]),
    );

    for result in [
        catch_unwind(AssertUnwindSafe(|| explore_with(&pbes, false).is_ok())),
        catch_unwind(AssertUnwindSafe(|| simplify_pbes(&pbes).equations.is_empty())),
    ] {
        let payload = result.expect_err("the PBES is rejected");
        let message = payload
            .downcast_ref::<String>()
            .expect("the message contains the error");
        assert!(message.contains("not well typed"), "{message}");
    }
}

/// `nu X(e: E) = exists g: E . val(g == e) && Y(g)` with `nu Y(l: List(Bool)) = val(is_empty(l))` and
/// `init X(none)`, where `E` is an alias of `List(Bool)`, `none: E` is the empty list, and
/// `is_empty` takes an `E`. The PBES mixes the alias with its definition, also between an
/// instantiation and its declaration. Once its sorts are normalised, which the reader does, it is well
/// typed and can be explored.
#[test]
#[cfg_attr(miri, ignore)] // Rewriting is too slow under miri
fn test_sort_alias_is_normalised() {
    let alias: SortExpression = BasicSort::new("E").into();
    let list: SortExpression = SortCons::new(ContainerSortKind::List, SortExpression::bool()).into();
    let none = DataFunctionSymbol::with_sort("none", alias.copy());
    let is_empty = DataFunctionSymbol::with_sort(
        "is_empty",
        SortExpression::from(SortArrow::new(std::slice::from_ref(&alias), &SortExpression::bool())).copy(),
    );
    let empty = DataFunctionSymbol::with_sort("[]", list.copy());
    let variable = DataVariable::with_sort("v", alias.copy());
    let data = Mcrl2DataSpecification::new(
        Vec::new(),
        vec![SortAlias::new(BasicSort::new("E"), list.clone())],
        Vec::new(),
        vec![none.clone(), is_empty.clone()],
        vec![
            DataEquation::new(&[], None, none.clone().into(), empty.clone().into()),
            DataEquation::new(
                std::slice::from_ref(&variable),
                None,
                DataApplication::with_args(&is_empty, &[DataExpression::from(variable.clone())]).into(),
                DataExpression::equal(&alias, &variable.clone().into(), &empty.into()),
            ),
        ],
    );

    let [e, g] = ["e", "g"].map(|name| DataVariable::with_sort(name, alias.copy()));
    let l = DataVariable::with_sort("l", list.copy());
    let body = PbesExpression::and(
        &DataExpression::equal(&alias, &g.clone().into(), &e.clone().into()).into(),
        &instantiation("Y", &[g.clone().into()]),
    );
    let pbes = Pbes::new(
        data,
        Vec::new(),
        vec![
            PbesEquation::new(
                FixpointSymbol::Nu,
                PropositionalVariable::new("X", &[e]),
                PbesExpression::exists(&[g], &body),
            ),
            PbesEquation::new(
                FixpointSymbol::Nu,
                PropositionalVariable::new("Y", std::slice::from_ref(&l)),
                DataExpression::from(DataApplication::with_args(
                    &is_empty,
                    &[DataExpression::from(l.clone())],
                ))
                .into(),
            ),
        ],
        PropositionalVariableInstantiation::new("X", &[none.into()]),
    );
    pbes.check_well_typed()
        .expect_err("the argument of Y has sort E as a term");

    let mut bytes = Vec::new();
    write_pbes(&pbes, &mut bytes).unwrap();
    let read = read_pbes(&bytes[..]).expect("the PBES is well typed modulo aliases");
    for equation in &read.equations {
        for parameter in equation.variable.parameters().iter() {
            assert_eq!(parameter.sort().protect(), list);
        }
    }

    // Without the one-point rule, the lists that are equal to `e` would have to be enumerated.
    let game = explore_with(&read, true).unwrap();
    assert_eq!(solve(&game), Player::Even);
    assert_eq!(instantiations(&game).len(), 2, "X([]) and Y([])");

    // A reader completes the data specification again, so only the user defined part is written.
    let stored = read.data_specification.user_defined();
    assert_eq!(stored.mappings().len(), pbes.data_specification.mappings().len());
    assert_eq!(stored.equations().len(), pbes.data_specification.equations().len());
    assert!(read.data_specification.equations().len() > stored.equations().len());
    let mut again = Vec::new();
    write_pbes(&read, &mut again).unwrap();
    let again = read_pbes(&again[..]).unwrap();
    assert_eq!(again.to_string(), read.to_string());
    assert_eq!(
        again.data_specification.equations(),
        read.data_specification.equations()
    );
}

/// `mu X(b: Bool) = exists b: Bool . b && Y(b)` with `nu Y(b: Bool) = b` and `init X(false)`: the
/// quantifier shadows the parameter, which is well typed, so the PBES can be written to a file, read
/// back and explored.
#[test]
#[cfg_attr(miri, ignore)] // Rewriting is too slow under miri
fn test_shadowing_pbes_is_read_and_explored() {
    let b = DataVariable::with_sort("b", SortExpression::bool().copy());
    let value = DataExpression::from(b.clone());
    let body = PbesExpression::and(&value.clone().into(), &instantiation("Y", std::slice::from_ref(&value)));
    let variables = [b];
    let pbes = complete_pbes(
        Mcrl2DataSpecification::default(),
        Vec::new(),
        vec![
            PbesEquation::new(
                FixpointSymbol::Mu,
                PropositionalVariable::new("X", &variables),
                PbesExpression::exists(&variables, &body),
            ),
            PbesEquation::new(
                FixpointSymbol::Nu,
                PropositionalVariable::new("Y", &variables),
                value.into(),
            ),
        ],
        PropositionalVariableInstantiation::new("X", &[DataExpression::bool_literal(false)]),
    );
    pbes.check_no_shadowing()
        .expect_err("the quantifier shadows the parameter");

    let mut bytes = Vec::new();
    write_pbes(&pbes, &mut bytes).unwrap();
    let read = read_pbes(&bytes[..]).expect("shadowing is well typed");
    for prepare in [false, true] {
        assert_eq!(solve(&explore_with(&read, prepare).unwrap()), Player::Even);
    }
}

/// `nu X = exists x: D, b: Bool . Y(x, b)` and `nu Y(x: D, b: Bool) = true`, where `D` has three
/// elements: the order in which the quantifier lists its variables does not influence the order in
/// which they are enumerated, and so neither the order of the vertices.
#[test]
#[cfg_attr(miri, ignore)] // Rewriting is too slow under miri
fn test_order_of_quantified_variables_does_not_matter() {
    let basic = BasicSort::new("D");
    let sort: SortExpression = basic.clone().into();
    let data = Mcrl2DataSpecification::new(
        vec![basic],
        Vec::new(),
        ["d1", "d2", "d3"]
            .map(|name| DataFunctionSymbol::with_sort(name, sort.copy()))
            .to_vec(),
        Vec::new(),
        Vec::new(),
    );
    let parameters = [
        DataVariable::with_sort("x", sort.copy()),
        DataVariable::with_sort("b", SortExpression::bool().copy()),
    ];
    let [x, b] = parameters.clone();

    let labels = |variables: [DataVariable; 2]| {
        let body = instantiation("Y", &parameters.clone().map(DataExpression::from));
        let pbes = complete_pbes(
            data.clone(),
            Vec::new(),
            vec![
                PbesEquation::new(
                    FixpointSymbol::Nu,
                    PropositionalVariable::new("X", &[]),
                    PbesExpression::exists(&variables, &body),
                ),
                PbesEquation::new(
                    FixpointSymbol::Nu,
                    PropositionalVariable::new("Y", &parameters),
                    DataExpression::bool_literal(true).into(),
                ),
            ],
            PropositionalVariableInstantiation::new("X", &[]),
        );
        explore_with(&pbes, true).unwrap().vertex_labels().to_vec()
    };

    let listed = labels([x.clone(), b.clone()]);
    assert!(listed.len() > 6, "X, and Y for three elements and two Booleans");
    assert_eq!(listed, labels([b, x]));
}

/// `mu X = exists n, m: Nat . equal(n, m) && Y(m)` and the dual
/// `mu X = forall n, m: Nat . !equal(n, m) || Y(m)`, with `nu Y(m: Nat) = is_two(m) && Y(m)`.
///
/// The guard fixes one of the variables to the other, so the value of the variable that the
/// one-point rule eliminates mentions the one that is enumerated. Which one is eliminated depends
/// on the order of the equation, and must not influence the result: `Y(m)` is instantiated for 0, 1
/// and 2, and only holds for 2.
#[test]
#[cfg_attr(miri, ignore)] // Rewriting is too slow under miri
fn test_one_point_rule_with_dependent_value() {
    let explore_equation = |equation: &str, quantifier: Quantifier| {
        let data = data_specification(&format!(
            "
            map equal: Nat # Nat -> Bool;
                is_two: Nat -> Bool;
            var n, m: Nat;
            eqn equal(n, m) = {equation};
                is_two(m) = m == 2;
        "
        ));
        let (n, m) = (nat("n"), nat("m"));
        let y = instantiation("Y", &[m.clone().into()]);
        let guard = apply(&data, "equal", &[n.clone().into(), m.clone().into()]);
        let variables = [n, m.clone()];
        let x = match quantifier {
            Quantifier::Exists => PbesExpression::exists(&variables, &PbesExpression::and(&guard.into(), &y)),
            Quantifier::Forall => PbesExpression::forall(
                &variables,
                &PbesExpression::or(&DataExpression::negation(&guard).into(), &y),
            ),
        };
        let is_two = apply(&data, "is_two", &[m.clone().into()]);
        let pbes = complete_pbes(
            data,
            Vec::new(),
            vec![
                PbesEquation::new(FixpointSymbol::Mu, PropositionalVariable::new("X", &[]), x),
                PbesEquation::new(
                    FixpointSymbol::Nu,
                    PropositionalVariable::new("Y", &[m]),
                    PbesExpression::and(&is_two.into(), &y),
                ),
            ],
            PropositionalVariableInstantiation::new("X", &[]),
        );
        explore(&pbes).unwrap_or_else(|error| panic!("for {equation} and {quantifier:?}: {error}"))
    };

    for (quantifier, expected) in [(Quantifier::Exists, Player::Even), (Quantifier::Forall, Player::Odd)] {
        let left = explore_equation("n == m && m < 3", quantifier);
        let right = explore_equation("m == n && n < 3", quantifier);
        assert_eq!(solve(&left), expected, "for {quantifier:?}");
        assert_eq!(solve(&right), expected, "for {quantifier:?}");
        assert_eq!(instantiations(&left).len(), 4, "X, and Y for 0, 1 and 2");
        assert_eq!(instantiations(&left), instantiations(&right), "for {quantifier:?}");
    }
}

/// `mu X = exists n: Nat . exists m: Nat . bounded(n, m) && Y(n, m)`, with `bounded(n, m) = n + m < 3`:
/// only the combination of both variables is bounded, so the quantifiers have to be merged to
/// enumerate them. `Y(n, m) = is_two(n)` holds for `n = 2` and `m = 0`.
#[test]
#[cfg_attr(miri, ignore)] // Rewriting is too slow under miri
fn test_nested_quantifiers_are_enumerated_together() {
    let data = data_specification(
        "
        map bounded: Nat # Nat -> Bool;
            is_two: Nat -> Bool;
        var n, m: Nat;
        eqn bounded(n, m) = n + m < 3;
            is_two(n) = n == 2;
    ",
    );
    let variables = [nat("n"), nat("m")];
    let values = variables.clone().map(DataExpression::from);
    let body = PbesExpression::and(&apply(&data, "bounded", &values).into(), &instantiation("Y", &values));
    let x = PbesExpression::exists(&variables[..1], &PbesExpression::exists(&variables[1..], &body));
    let is_two = apply(&data, "is_two", &values[..1]);
    let pbes = complete_pbes(
        data,
        Vec::new(),
        vec![
            PbesEquation::new(FixpointSymbol::Mu, PropositionalVariable::new("X", &[]), x),
            PbesEquation::new(
                FixpointSymbol::Nu,
                PropositionalVariable::new("Y", &variables),
                is_two.into(),
            ),
        ],
        PropositionalVariableInstantiation::new("X", &[]),
    );

    let game = explore(&pbes).unwrap();
    assert_eq!(solve(&game), Player::Even);
    assert_eq!(
        instantiations(&game).len(),
        7,
        "X, and Y for the six pairs with a sum below 3"
    );
}

/// `nu X = forall n: Nat . large(n) || (exists m: Nat . below(m, n) && Y(n, m)) || Y(n, n)`, explored
/// without merging the quantifiers: the solutions of the inner guard are enumerated for every
/// solution of the outer one, and `n` keeps its value after the inner enumeration.
#[test]
#[cfg_attr(miri, ignore)] // Rewriting is too slow under miri
fn test_nested_quantifiers_are_enumerated_for_every_outer_solution() {
    let data = data_specification(
        "
        map large: Nat -> Bool;
            below: Nat # Nat -> Bool;
        var n, m: Nat;
        eqn large(n) = 3 < n;
            below(m, n) = m < n;
    ",
    );
    let parameters = [nat("n"), nat("m")];
    let [n, m] = parameters.clone().map(DataExpression::from);
    let inner = PbesExpression::exists(
        &parameters[1..],
        &PbesExpression::and(
            &apply(&data, "below", &[m.clone(), n.clone()]).into(),
            &instantiation("Y", &[n.clone(), m]),
        ),
    );
    let x = PbesExpression::forall(
        &parameters[..1],
        &PbesExpression::or(
            &apply(&data, "large", std::slice::from_ref(&n)).into(),
            &PbesExpression::or(&inner, &instantiation("Y", &[n.clone(), n])),
        ),
    );
    let pbes = complete_pbes(
        data,
        Vec::new(),
        vec![
            PbesEquation::new(FixpointSymbol::Nu, PropositionalVariable::new("X", &[]), x),
            PbesEquation::new(
                FixpointSymbol::Nu,
                PropositionalVariable::new("Y", &parameters),
                PbesExpression::true_constant(),
            ),
        ],
        PropositionalVariableInstantiation::new("X", &[]),
    );

    let game = explore_with(&pbes, false).unwrap();
    assert_eq!(solve(&game), Player::Even);
    assert_eq!(
        instantiations(&game).len(),
        11,
        "X, and Y for the ten pairs with m <= n < 4"
    );
}

/// `exists n: Nat . large(n)` and `forall n: Nat . small(n)`, with `large(n) = 1 < n` and
/// `small(n) = n < 2`: the guards `large(n)` and `!small(n)` have infinitely many solutions, and the
/// first one decides the quantifier.
#[test]
#[cfg_attr(miri, ignore)] // Rewriting is too slow under miri
fn test_enumeration_stops_when_the_quantifier_is_decided() {
    let data = data_specification("map large, small: Nat -> Bool; var n: Nat; eqn large(n) = 1 < n; small(n) = n < 2;");
    let n = nat("n");
    let [large, small] = ["large", "small"].map(|name| apply(&data, name, &[n.clone().into()]).into());
    for (formula, expected) in [
        (PbesExpression::exists(std::slice::from_ref(&n), &large), Player::Even),
        (PbesExpression::forall(std::slice::from_ref(&n), &small), Player::Odd),
    ] {
        let pbes = complete_pbes(
            data.clone(),
            Vec::new(),
            vec![PbesEquation::new(
                FixpointSymbol::Nu,
                PropositionalVariable::new("X", &[]),
                formula,
            )],
            PropositionalVariableInstantiation::new("X", &[]),
        );
        assert_eq!(solve(&explore_with(&pbes, false).unwrap()), expected, "for {pbes}");
    }
}

/// The instantiations of `game` with their owner, priority and winner, the instantiations among their
/// successors, the label of the initial vertex, and the numbers of vertices and edges. Games that only differ in the numbering of their
/// vertices have the same description.
fn describe(game: &PbesGame) -> (Vec<String>, String, usize, usize) {
    let (solution, _) = solve_zielonka(game, false);
    let labels = game.vertex_labels();
    let mut result: Vec<String> = game
        .iter_vertices()
        .filter_map(|vertex| {
            let PbesVertexLabel::Instantiation(instantiation) = &labels[*vertex] else {
                return None;
            };
            let mut successors: Vec<String> = game
                .outgoing_edges(vertex)
                .map(|edge| match &labels[*edge.to()] {
                    PbesVertexLabel::Instantiation(instantiation) => instantiation.to_string(),
                    other => format!("{other:?}"),
                })
                .collect();
            successors.sort();
            let is_true = solution[Player::Even.to_index()][*vertex];
            Some(format!(
                "{instantiation} {} {} {is_true} {successors:?}",
                game.owner(vertex),
                game.priority(vertex)
            ))
        })
        .collect();
    result.sort();
    let initial = format!("{:?}", labels[*game.initial_vertex()]);
    (result, initial, game.num_of_vertices(), game.num_of_edges())
}

/// `nu X(n, m: Nat) = (small(n) => X(next(n), m)) && (Y(n, m) || (small(m) && X(n, next(m))))` and
/// `mu Y(n, m: Nat) = exists k: Nat . below(k, m) && Y(n, k) || equal(n, m)`, explored by several
/// threads that share the rewriter, gives the game of the sequential exploration. The same
/// holds when the threads also share a transformation, which makes the `Y` without successors true.
#[test_case(RewriterKind::Innermost ; "innermost")]
#[test_case(RewriterKind::Jitty ; "jitty")]
#[cfg_attr(miri, ignore)] // Rewriting is too slow under miri
fn test_parallel_exploration_gives_the_same_game(kind: RewriterKind) {
    const SIZE: usize = 12;
    let data = data_specification(
        "
        map small: Nat -> Bool;
            next: Nat -> Nat;
            below, equal: Nat # Nat -> Bool;
            zero: Nat;
        var n, m: Nat;
        eqn zero = 0;
            small(n) = n < 11;
            next(n) = n + 1;
            below(n, m) = n < m;
            equal(n, m) = n == m;
    ",
    );
    let parameters = [nat("n"), nat("m")];
    let [n, m, k] = ["n", "m", "k"].map(|name| DataExpression::from(nat(name)));
    let small = |value: &DataExpression| PbesExpression::from(apply(&data, "small", std::slice::from_ref(value)));
    let next = |value: &DataExpression| apply(&data, "next", std::slice::from_ref(value));
    let x = PbesExpression::and(
        &PbesExpression::imp(&small(&n), &instantiation("X", &[next(&n), m.clone()])),
        &PbesExpression::or(
            &instantiation("Y", &[n.clone(), m.clone()]),
            &PbesExpression::and(&small(&m), &instantiation("X", &[n.clone(), next(&m)])),
        ),
    );
    let y = PbesExpression::or(
        &PbesExpression::exists(
            &[nat("k")],
            &PbesExpression::and(
                &apply(&data, "below", &[k.clone(), m.clone()]).into(),
                &instantiation("Y", &[n.clone(), k]),
            ),
        ),
        &apply(&data, "equal", &[n, m]).into(),
    );
    let zero = DataExpression::from(mapping(&data, "zero"));
    let pbes = complete_pbes(
        data,
        Vec::new(),
        vec![
            PbesEquation::new(FixpointSymbol::Nu, PropositionalVariable::new("X", &parameters), x),
            PbesEquation::new(FixpointSymbol::Mu, PropositionalVariable::new("Y", &parameters), y),
        ],
        PropositionalVariableInstantiation::new("X", &[zero.clone(), zero]),
    );

    let rewriter = InnerDataRewriter::new(kind, &pbes.data_specification).unwrap();
    let truth = PbesExpression::true_constant();
    let transform = |instantiation: &PropositionalVariableInstantiation, psi: PbesExpression| {
        if instantiation.name().value() == "Y" && psi.is_false() {
            truth.clone()
        } else {
            psi
        }
    };
    let transforms: [Option<RhsTransform<'_>>; 2] = [None, Some(&transform)];
    let mut descriptions = Vec::new();
    for transform in transforms {
        let timing = Timing::new();
        let preprocessing = EXPLICIT_PBES_PREPROCESSING;
        let bfs = ExplorationStrategy::Bfs;
        let expected = describe(&explore_pbes(&pbes, &rewriter, preprocessing, transform, bfs, &timing).unwrap());
        assert!(expected.0.len() > SIZE * SIZE, "X for every pair, and Y for some");
        for threads in [1, 2, 8] {
            let game = explore_pbes_parallel(&pbes, &rewriter, preprocessing, transform, threads, false, &timing);
            assert_eq!(describe(&game.unwrap()), expected, "with {threads} threads");
        }
        descriptions.push(expected);
    }
    assert_ne!(descriptions[0], descriptions[1], "the transformation changes the game");
}

/// The explorer rejects a PBES with global variables, with equations and instantiations that do
/// not match, or with an instantiation that occurs negated.
#[test]
#[cfg_attr(miri, ignore)] // Building the rewriter is too slow under miri
fn test_unsupported_pbes_is_rejected() {
    let x = instantiation("X", &[]);
    let value = DataExpression::bool_literal(true);
    let data: PbesExpression = value.clone().into();
    let equation = |formula: &PbesExpression| {
        PbesEquation::new(
            FixpointSymbol::Nu,
            PropositionalVariable::new("X", &[]),
            formula.clone(),
        )
    };
    let pbes = |global_variables: Vec<DataVariable>, equations: Vec<PbesEquation>| {
        complete_pbes(
            Mcrl2DataSpecification::default(),
            global_variables,
            equations,
            PropositionalVariableInstantiation::new("X", &[]),
        )
    };

    for (pbes, expected) in [
        (pbes(vec![nat("g")], vec![equation(&x)]), "global variable"),
        (pbes(Vec::new(), vec![equation(&x), equation(&x)]), "two equations"),
        (
            pbes(Vec::new(), vec![equation(&instantiation("Y", &[]))]),
            "no equation",
        ),
        (
            pbes(Vec::new(), vec![equation(&instantiation("X", &[value]))]),
            "0 parameters",
        ),
        (
            pbes(Vec::new(), vec![equation(&PbesExpression::not(&x))]),
            "not normalised",
        ),
        (
            pbes(Vec::new(), vec![equation(&PbesExpression::imp(&x, &data))]),
            "not normalised",
        ),
    ] {
        let error = explore_with(&pbes, false)
            .err()
            .unwrap_or_else(|| panic!("{pbes} is accepted"))
            .to_string();
        assert!(error.contains(expected), "{error:?} for {pbes}");
    }

    let allowed = equation(&PbesExpression::imp(&PbesExpression::not(&data), &x));
    explore(&pbes(Vec::new(), vec![allowed])).expect("an instantiation on the right of an implication is allowed");
}
