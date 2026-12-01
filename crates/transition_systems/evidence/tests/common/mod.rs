//! Shared helpers of the integration tests: PBES builders, a reference explorer for BESs, and an
//! independent soundness check of the evidence.

#![allow(dead_code, reason = "not every test uses every helper")]

use std::collections::HashMap;
use std::collections::HashSet;
use std::collections::VecDeque;

use merc_data::DataApplication;
use merc_data::DataExpression;
use merc_data::DataFunctionSymbol;
use merc_data::DataVariable;
use merc_data::Mcrl2DataSpecification;
use merc_data::SortExpression;
use merc_explore::ExplorationStrategy;
use merc_lowering::lower_data_specification;
use merc_pbes::CounterExampleKind;
use merc_pbes::FixpointSymbol;
use merc_pbes::Pbes;
use merc_pbes::PbesEquation;
use merc_pbes::PbesExpression;
use merc_pbes::PbesKind;
use merc_pbes::PropositionalVariable;
use merc_pbes::PropositionalVariableInstantiation;
use merc_pbes::remove_counter_example_info;
use merc_pbes::replace_instantiations;
use merc_pbes::split_and;
use merc_pbes::split_or;
use merc_evidence::EvidenceGuide;
use merc_evidence::PbesGame;
use merc_evidence::PbesVertexLabel;
use merc_evidence::explore_pbes;
use merc_evidence::solve_with_evidence;
use merc_syntax::UntypedDataSpecification;
use merc_typecheck::DataSpecification as TypedDataSpecification;
use merc_utilities::MercError;
use merc_utilities::Timing;
use merc_vpg::PG;
use merc_vpg::ParityGameBuilder;
use merc_vpg::Player;
use merc_vpg::Priority;
use merc_vpg::VertexIndex;
use merc_vpg::solve_zielonka;
use rand::Rng;
use rand::RngExt;

/// Explores a PBES without data, i.e. a BES, into a [PbesGame]. Every vertex is identified by the
/// expression it stands for: an instantiation, a nested subformula or a constant.
///
/// This is a reference for [explore_pbes] that shares none of its code: the priorities are
/// computed independently, and every subformula is a vertex of its own.
pub fn explore_bes(pbes: &Pbes, guide: Option<&EvidenceGuide>) -> Result<PbesGame, MercError> {
    let num_equations = pbes.equations.len();
    let equations: HashMap<String, (usize, &PbesEquation)> = pbes
        .equations
        .iter()
        .enumerate()
        .map(|(position, equation)| (equation.variable.name().value().to_string(), (position, equation)))
        .collect();

    /// The vertices discovered so far, and those still to be explored.
    #[derive(Default)]
    struct Discovered {
        labels: Vec<PbesVertexLabel>,
        index_of: HashMap<PbesExpression, VertexIndex>,
        queue: VecDeque<(VertexIndex, PbesExpression)>,
    }

    impl Discovered {
        fn vertex(&mut self, expr: PbesExpression) -> VertexIndex {
            if let Some(&index) = self.index_of.get(&expr) {
                return index;
            }

            let index = VertexIndex::new(self.labels.len());
            self.labels.push(match expr.kind() {
                PbesKind::Instantiation(instantiation) => PbesVertexLabel::Instantiation(instantiation.protect()),
                PbesKind::True => PbesVertexLabel::Sink(true),
                PbesKind::False => PbesVertexLabel::Sink(false),
                _ => PbesVertexLabel::Subformula,
            });
            self.index_of.insert(expr.clone(), index);
            self.queue.push_back((index, expr));
            index
        }
    }

    let mut builder = ParityGameBuilder::new(VertexIndex::new(0));
    let mut discovered = Discovered::default();
    discovered.vertex(pbes.initial_state.clone().into());
    while let Some((index, expr)) = discovered.queue.pop_front() {
        // The owner and priority of the vertex, and the expressions of its successors.
        let (owner, priority, successors) = match expr.kind() {
            PbesKind::Instantiation(instantiation) => {
                let instantiation = instantiation.protect();
                let name = instantiation.name().value().to_string();
                let (position, equation) = equations[&name];
                let rhs = match guide {
                    Some(guide) => guide.retained(&instantiation).apply(&equation.formula),
                    None => equation.formula.clone(),
                };

                // Earlier equations are more significant; a `mu` equation has an odd priority.
                let priority = 2 * (num_equations - position) + usize::from(equation.symbol == FixpointSymbol::Mu);
                let (owner, operands) = match rhs.kind() {
                    PbesKind::And(..) => (Player::Odd, split_and(&rhs.copy())),
                    PbesKind::Or(..) => (Player::Even, split_or(&rhs.copy())),
                    _ => (Player::Even, vec![rhs.copy()]),
                };
                (
                    owner,
                    priority,
                    operands.iter().map(|operand| operand.protect()).collect(),
                )
            }
            PbesKind::And(..) => (
                Player::Odd,
                0,
                split_and(&expr.copy())
                    .iter()
                    .map(|operand| operand.protect())
                    .collect(),
            ),
            PbesKind::Or(..) => (
                Player::Even,
                0,
                split_or(&expr.copy()).iter().map(|operand| operand.protect()).collect(),
            ),
            PbesKind::True => (Player::Even, 0, vec![expr.clone()]),
            PbesKind::False => (Player::Odd, 1, vec![expr.clone()]),
            _ => return Err(format!("{expr} is not a BES expression").into()),
        };

        builder.add_vertex(index, owner, Priority::new(priority));
        for successor in successors {
            let to = discovered.vertex(successor);
            builder.add_edge(index, to);
        }
    }

    Ok(builder.finish(true, true).with_vertex_labels(discovered.labels))
}

/// Explores with [explore_pbes], passing the guide as the transformation of the right-hand sides
/// in the second phase.
pub fn explore_with_data(pbes: &Pbes, guide: Option<&EvidenceGuide>) -> Result<PbesGame, MercError> {
    let timing = Timing::new();
    match guide {
        Some(guide) => {
            let transform =
                |source: &PropositionalVariableInstantiation, rhs: PbesExpression| guide.retained(source).apply(&rhs);
            explore_pbes(pbes, Some(&transform), ExplorationStrategy::Bfs, &timing)
        }
        None => explore_pbes(pbes, None, ExplorationStrategy::Bfs, &timing),
    }
}

/// The winner of the initial vertex of `game`.
pub fn solve(game: &PbesGame) -> Player {
    let (solution, _) = solve_zielonka(game, false);
    if solution[Player::Even.to_index()][*game.initial_vertex()] {
        Player::Even
    } else {
        Player::Odd
    }
}

/// Solves a BES directly with the reference explorer.
pub fn solve_bes(pbes: &Pbes) -> Player {
    solve(&explore_bes(pbes, None).expect("a BES"))
}

pub fn instantiation(name: &str) -> PbesExpression {
    PropositionalVariableInstantiation::new(name, &[]).into()
}

/// The BES with the given equations, followed by the evidence equations of `evidence`, each a
/// `Zpos`/`Zneg` name.
pub fn bes(equations: Vec<(FixpointSymbol, &str, PbesExpression)>, evidence: &[&str]) -> Pbes {
    let mut equations: Vec<PbesEquation> = equations
        .into_iter()
        .map(|(symbol, name, formula)| PbesEquation::new(symbol, PropositionalVariable::new(name, &[]), formula))
        .collect();
    for name in evidence {
        let formula = match CounterExampleKind::of_name(name).expect("an evidence name") {
            CounterExampleKind::Positive => PbesExpression::true_constant(),
            CounterExampleKind::Negative => PbesExpression::false_constant(),
        };
        equations.push(PbesEquation::new(
            FixpointSymbol::Nu,
            PropositionalVariable::new(name, &[]),
            formula,
        ));
    }

    let initial = PropositionalVariableInstantiation::new(equations[0].variable.name().value(), &[]);
    Pbes::new(Mcrl2DataSpecification::default(), Vec::new(), equations, initial)
}

/// The box modality over a transition with evidence variables `pos` and `neg`, as generated by
/// `lps2pbes --counter-example`: `(target && pos) || neg`.
pub fn must(target: PbesExpression, pos: &str, neg: &str) -> PbesExpression {
    PbesExpression::or(&PbesExpression::and(&target, &instantiation(pos)), &instantiation(neg))
}

/// The diamond modality over a transition: `(target || neg) && pos`.
pub fn may(target: PbesExpression, pos: &str, neg: &str) -> PbesExpression {
    PbesExpression::and(&PbesExpression::or(&target, &instantiation(neg)), &instantiation(pos))
}

pub fn names(instantiations: &[PropositionalVariableInstantiation]) -> Vec<String> {
    instantiations
        .iter()
        .map(|instantiation| instantiation.name().value().to_string())
        .collect()
}

pub fn nat(value: &str) -> DataExpression {
    DataFunctionSymbol::with_sort(value, SortExpression::nat().copy()).into()
}

/// Lowers a data specification that defines the data parts of [paper_example] as maps.
pub fn paper_data_specification() -> Mcrl2DataSpecification {
    let source = "
        map guard: Nat # Nat -> Bool;
            next: Nat # Nat -> Nat;
            is_three: Nat -> Bool;
            one, three: Nat;
        var s, n: Nat;
        eqn guard(s, n) = s == 1 && 0 < n && n < 3;
            next(s, n) = s + n;
            is_three(s) = s == 3;
            one = 1;
            three = 3;
    ";
    let untyped = UntypedDataSpecification::parse(source).unwrap();
    lower_data_specification(&TypedDataSpecification::from_untyped(untyped).unwrap())
}

/// The map of `data` with the given name.
pub fn mapping(data: &Mcrl2DataSpecification, name: &str) -> DataFunctionSymbol {
    data.mappings()
        .iter()
        .find(|symbol| symbol.name().value() == name)
        .unwrap_or_else(|| panic!("no map {name}"))
        .clone()
}

/// The application of the map `name` of `data` to `arguments`.
pub fn apply(data: &Mcrl2DataSpecification, name: &str, arguments: &[DataExpression]) -> DataExpression {
    DataApplication::with_args(&mapping(data, name), arguments).into()
}

/// The example of Stramaglia, Keiren, Laveaux and Willemse (TACAS 2025), with the data parts
/// defined by [paper_data_specification], `init X(one)`, and the fixpoint `sigma` for `Y`:
///
/// ```text
/// mu X(s: Nat) = (exists n: Nat . guard(s, n) && (X(next(s, n)) || Zneg_0_(s, next(s, n)))
///                  && Zpos_0_(s, next(s, n))) || Y(s);
/// sigma Y(s: Nat) = is_three(s) && (Y(s) || Zneg_1_(s, s)) && Zpos_1_(s, s);
/// ```
///
/// The paper uses `nu` for `Y`, which makes the PBES true.
pub fn paper_example(sigma: FixpointSymbol) -> Pbes {
    let data = paper_data_specification();
    let s = DataVariable::with_sort("s", SortExpression::nat().copy());
    let s1 = DataVariable::with_sort("s1", SortExpression::nat().copy());
    let n = DataVariable::with_sort("n", SortExpression::nat().copy());
    let s_: DataExpression = s.clone().into();
    let n_: DataExpression = n.clone().into();
    let instantiation = |name: &str, arguments: &[DataExpression]| -> PbesExpression {
        PropositionalVariableInstantiation::new(name, arguments).into()
    };

    let next = apply(&data, "next", &[s_.clone(), n_.clone()]);
    let body = merc_utilities::optimized_conjunction([
        apply(&data, "guard", &[s_.clone(), n_.clone()]).into(),
        PbesExpression::or(
            &instantiation("X", std::slice::from_ref(&next)),
            &instantiation("Zneg_0_", &[s_.clone(), next.clone()]),
        ),
        instantiation("Zpos_0_", &[s_.clone(), next.clone()]),
    ]);
    let x = PbesExpression::or(
        &PbesExpression::exists(std::slice::from_ref(&n), &body),
        &instantiation("Y", std::slice::from_ref(&s_)),
    );
    let y = merc_utilities::optimized_conjunction([
        apply(&data, "is_three", std::slice::from_ref(&s_)).into(),
        PbesExpression::or(
            &instantiation("Y", std::slice::from_ref(&s_)),
            &instantiation("Zneg_1_", &[s_.clone(), s_.clone()]),
        ),
        instantiation("Zpos_1_", &[s_.clone(), s_.clone()]),
    ]);

    let parameters = [s.clone(), s1];
    let equation = |symbol, name: &str, parameters: &[DataVariable], formula| {
        PbesEquation::new(symbol, PropositionalVariable::new(name, parameters), formula)
    };
    let initial = PropositionalVariableInstantiation::new("X", &[mapping(&data, "one").into()]);
    Pbes::new(
        data,
        Vec::new(),
        vec![
            equation(FixpointSymbol::Mu, "X", std::slice::from_ref(&s), x),
            equation(sigma, "Y", std::slice::from_ref(&s), y),
            equation(
                FixpointSymbol::Nu,
                "Zpos_0_",
                &parameters,
                PbesExpression::true_constant(),
            ),
            equation(
                FixpointSymbol::Nu,
                "Zpos_1_",
                &parameters,
                PbesExpression::true_constant(),
            ),
            equation(
                FixpointSymbol::Nu,
                "Zneg_0_",
                &parameters,
                PbesExpression::false_constant(),
            ),
            equation(
                FixpointSymbol::Nu,
                "Zneg_1_",
                &parameters,
                PbesExpression::false_constant(),
            ),
        ],
        initial,
    )
}

/// A random BES in the shape that `lps2pbes --counter-example` produces: every modality `[a]phi`
/// is `(phi && Zpos) || Zneg` and `<a>phi` is `(phi || Zneg) && Zpos`, with fresh or shared pairs
/// of evidence variables, over alternating fixpoints.
pub fn random_bes(rng: &mut impl Rng) -> Pbes {
    fn expr(rng: &mut impl Rng, depth: usize, num_equations: usize, evidence: &mut Vec<String>) -> PbesExpression {
        let choice = if depth == 0 {
            rng.random_range(0..3)
        } else {
            rng.random_range(0..7)
        };
        match choice {
            0 | 1 => instantiation(&format!("X{}", rng.random_range(0..num_equations))),
            2 => {
                if rng.random_bool(0.5) {
                    PbesExpression::true_constant()
                } else {
                    PbesExpression::false_constant()
                }
            }
            3 => PbesExpression::and(
                &expr(rng, depth - 1, num_equations, evidence),
                &expr(rng, depth - 1, num_equations, evidence),
            ),
            4 => PbesExpression::or(
                &expr(rng, depth - 1, num_equations, evidence),
                &expr(rng, depth - 1, num_equations, evidence),
            ),
            _ => {
                // Sometimes reuse an evidence pair, as lps2pbes does for equal multi-actions.
                let index = if !evidence.is_empty() && rng.random_bool(0.3) {
                    rng.random_range(0..evidence.len() / 2)
                } else {
                    evidence.len() / 2
                };
                let pos = format!("Zpos_{index}_a");
                let neg = format!("Zneg_{index}_a");
                if !evidence.contains(&pos) {
                    evidence.push(pos.clone());
                    evidence.push(neg.clone());
                }
                let target = expr(rng, depth - 1, num_equations, evidence);
                if choice == 5 {
                    must(target, &pos, &neg)
                } else {
                    may(target, &pos, &neg)
                }
            }
        }
    }

    let num_equations = rng.random_range(1..5usize);
    let mut evidence: Vec<String> = Vec::new();
    let equations: Vec<(FixpointSymbol, String, PbesExpression)> = (0..num_equations)
        .map(|index| {
            let symbol = if rng.random_bool(0.5) {
                FixpointSymbol::Mu
            } else {
                FixpointSymbol::Nu
            };
            (symbol, format!("X{index}"), expr(rng, 3, num_equations, &mut evidence))
        })
        .collect();
    if evidence.is_empty() {
        // Without any evidence equation the PBES has no counter-example information.
        evidence.push("Zpos_99_a".into());
    }

    let evidence: Vec<&str> = evidence.iter().map(String::as_str).collect();
    bes(
        equations
            .iter()
            .map(|(symbol, name, formula)| (*symbol, name.as_str(), formula.clone()))
            .collect(),
        &evidence,
    )
}

/// Solves the random BES `pbes` with evidence using `explore`, and checks the result against the
/// reference explorer:
///
/// - the winner is that of the core, solved directly;
/// - the evidence is sound: fixing every evidence variable that is not part of the evidence to the
///   value that hurts the winner (and the other kind to the value that helps the opponent) keeps
///   the solution. For a witness every `Zpos` outside the evidence becomes `false` and every `Zneg`
///   `false`; for a counterexample every `Zneg` outside the evidence becomes `true` and every
///   `Zpos` `true`.
pub fn check_random_evidence<E>(pbes: &Pbes, explore: E)
where
    E: FnMut(&Pbes, Option<&EvidenceGuide>) -> Result<PbesGame, MercError>,
{
    let expected = solve_bes(&remove_counter_example_info(pbes, None));
    let evidence = solve_with_evidence(pbes, explore).unwrap_or_else(|error| panic!("{error} for\n{pbes}"));
    assert_eq!(evidence.winner, expected, "wrong winner for\n{pbes}");

    let kept: HashSet<String> = names(&evidence.instantiations).into_iter().collect();
    let fixed = |kind: CounterExampleKind, name: &str| -> PbesExpression {
        let value = match (kind, expected) {
            (CounterExampleKind::Positive, Player::Even) => kept.contains(name),
            (CounterExampleKind::Positive, Player::Odd) => true,
            (CounterExampleKind::Negative, Player::Odd) => !kept.contains(name),
            (CounterExampleKind::Negative, Player::Even) => false,
        };
        if value {
            PbesExpression::true_constant()
        } else {
            PbesExpression::false_constant()
        }
    };

    let equations = pbes
        .equations
        .iter()
        .filter(|equation| CounterExampleKind::of_name(equation.variable.name().value()).is_none())
        .map(|equation| {
            let formula = replace_instantiations(&equation.formula.copy(), &mut HashMap::new(), |instantiation| {
                let name = instantiation.name().value().to_string();
                CounterExampleKind::of_name(&name).map(|kind| fixed(kind, &name))
            });
            PbesEquation::new(equation.symbol, equation.variable.clone(), formula)
        })
        .collect();
    let restricted = Pbes::new(
        Mcrl2DataSpecification::default(),
        Vec::new(),
        equations,
        pbes.initial_state.clone(),
    );
    assert_eq!(
        solve_bes(&restricted),
        expected,
        "the evidence {kept:?} is not sound for\n{pbes}"
    );
}
