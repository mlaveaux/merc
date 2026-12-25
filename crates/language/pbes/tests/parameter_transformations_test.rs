//! The transformations that keep the solution of a PBES: the parameter transformations of
//! `merc_equations`, and the conversion to standard recursive form.
//!
//! The random tests check that the transformations keep the solution, which a small solver
//! computes for PBESs whose parameters and quantified variables are Booleans.
//!
//! The tests with `mcrl2` in their name compare with the toolset, and are skipped when
//! `MCRL2_PATH` is not set:
//!
//! - parameter elimination removes the parameters that `pbesparelm` removes;
//! - constant elimination removes at least the parameters that `pbesconstelm` removes without
//!   `--compute-conditions`, since it also ignores the instantiations whose guard is `false`;
//!
//! and both keep the solution by `pbessolve`.

use std::collections::HashMap;
use std::collections::HashSet;
use std::convert::Infallible;
use std::fs::File;
use std::ops::ControlFlow;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::rc::Rc;

use merc_data::BinderType;
use merc_data::DataAbstraction;
use merc_data::DataApplication;
use merc_data::DataExpression;
use merc_data::DataFunctionSymbol;
use merc_data::DataVariable;
use merc_data::Mcrl2DataSpecification;
use merc_data::SortArrow;
use merc_data::SortExpression;
use merc_data::is_bool_literal;
use merc_equations::EquationIndex;
use merc_equations::ParameterIndex;
use merc_equations::ParameterisedSystem;
use merc_equations::eliminate_constant_parameters;
use merc_equations::instantiate_global_variables;
use merc_equations::remove_unused_global_variables;
use merc_equations::remove_unused_parameters;
use merc_explore::ExplorationStrategy;
use merc_io::temp_dir;
use merc_io::traced_command;
use merc_pbes::EXPLICIT_PBES_PREPROCESSING;
use merc_pbes::FixpointSymbol;
use merc_pbes::IndexedPbes;
use merc_pbes::Pbes;
use merc_pbes::PbesEquation;
use merc_pbes::PbesExpression;
use merc_pbes::PbesFold;
use merc_pbes::PbesKind;
use merc_pbes::PbesShadowingError;
use merc_pbes::PbesTransformation;
use merc_pbes::PropositionalVariable;
use merc_pbes::PropositionalVariableInstantiation;
use merc_pbes::SYMBOLIC_PBES_PREPROCESSING;
use merc_pbes::SrfExplorer;
use merc_pbes::TransformedPbes;
use merc_pbes::explore_pbes;
use merc_pbes::explore_pbes_parallel;
use merc_pbes::explore_pbes_symbolic;
use merc_pbes::explore_pbes_symbolic_game;
use merc_pbes::fold_pbes_expr;
use merc_pbes::is_simple_expression;
use merc_pbes::is_srf;
use merc_pbes::normalise_pbes;
use merc_pbes::one_point_rule_rewrite;
use merc_pbes::pbes_to_pre_srf;
use merc_pbes::pbes_to_srf;
use merc_pbes::quantifiers_inside;
use merc_pbes::read_pbes;
use merc_pbes::rename_shadowing_variables;
use merc_pbes::simplify_pbes;
use merc_pbes::simplify_srf_pbes;
use merc_pbes::write_pbes;
use merc_rewriter::InnerDataRewriter;
use merc_rewriter::RewriterKind;
use merc_sabre::BoundRewriter;
use merc_sabre::InnerRewriter;
use merc_sabre::InnermostRewriter;
use merc_sabre::RewriteSpecification;
use merc_sabre::Rewriter;
use merc_sabre::utilities::VecSubstitution;
use merc_symbolic::LddBackend;
use merc_symbolic::ReachabilityOptions;
use merc_symbolic::SatCount;
use merc_symbolic::SummandGrouping;
use merc_symbolic::SymbolicLpsOptions;
use merc_symbolic::VariableOrder;
use merc_utilities::TermTraverse;
use merc_utilities::Timing;
use merc_utilities::random_test;
use merc_vpg::ExtendedParityGame;
use merc_vpg::PG;
use merc_vpg::Player;
use merc_vpg::solve_symbolic_zielonka;
use merc_vpg::solve_zielonka;
use merc_vpg::verify_symbolic_strategy;
use rand::Rng;
use rand::RngExt;
use rand::seq::IndexedRandom;
use rand::seq::SliceRandom;
use test_case::test_case;

/// The names of the Boolean variables of the generated PBESs, which are both parameters and
/// quantified variables, so that a quantifier can shadow a parameter.
const NAMES: [&str; 4] = ["a", "b", "c", "d"];

/// The names of the equations of the generated PBESs. The last one is a counter-example variable,
/// which pre-SRF keeps in conditions.
const EQUATIONS: [&str; 3] = ["X0", "X1", "Zneg_2_"];

/// The number of valuations of the variables of [NAMES].
const VALUATIONS: usize = 1 << NAMES.len();

/// The variable `NAMES[index]`.
fn variable(index: usize) -> DataVariable {
    DataVariable::with_sort(NAMES[index], SortExpression::bool().copy())
}

/// The bit of `variable` in a valuation, or no bit for a variable that is not in [NAMES]. The
/// solver then does not distinguish its values, and fails on a data expression that reads it.
fn bit(variable: &DataVariable) -> usize {
    let name = variable.name().to_string();
    NAMES
        .iter()
        .position(|candidate| *candidate == name)
        .map_or(0, |position| 1 << position)
}

/// The valuation of `parameters` that `w` gives, with the other variables `false`.
fn restrict(w: usize, parameters: &[DataVariable]) -> usize {
    w & parameters.iter().map(bit).fold(0, |mask, bit| mask | bit)
}

fn instantiation(name: &str, arguments: &[DataExpression]) -> PbesExpression {
    PropositionalVariableInstantiation::new(name, arguments).into()
}

fn equation(symbol: FixpointSymbol, name: &str, parameters: &[DataVariable], formula: PbesExpression) -> PbesEquation {
    PbesEquation::new(symbol, PropositionalVariable::new(name, parameters), formula)
}

fn pbes(equations: Vec<PbesEquation>, initial: &[DataExpression]) -> Pbes {
    Pbes::new(
        Mcrl2DataSpecification::default(),
        Vec::new(),
        equations,
        PropositionalVariableInstantiation::new("X0", initial),
    )
}

/// A random Boolean data expression over the variables of [NAMES] at the positions in `scope`.
fn random_data<R: Rng>(rng: &mut R, scope: &[usize]) -> DataExpression {
    let atom = |rng: &mut R| -> DataExpression {
        if scope.is_empty() || rng.random_bool(0.3) {
            DataExpression::bool_literal(rng.random_bool(0.5))
        } else {
            variable(scope[rng.random_range(0..scope.len())]).into()
        }
    };
    match rng.random_range(0..6) {
        0 => DataExpression::negation(&atom(rng)),
        1 => DataExpression::and(&atom(rng), &atom(rng)),
        2 => DataExpression::or(&atom(rng), &atom(rng)),
        3 => DataExpression::equal(&SortExpression::bool(), &atom(rng), &atom(rng)),
        _ => atom(rng),
    }
}

/// A random argument for the parameter `parameter`: often a constant, or the variable of the same
/// name, so that parameters are constant or only feed themselves.
fn random_argument<R: Rng>(rng: &mut R, parameter: usize, scope: &[usize]) -> DataExpression {
    match rng.random_range(0..5) {
        0 | 1 => DataExpression::bool_literal(rng.random_bool(0.5)),
        2 if scope.contains(&parameter) => variable(parameter).into(),
        _ => random_data(rng, scope),
    }
}

/// A random formula whose instantiations do not occur under a negation, so that the PBES is
/// monotone. `parameters` holds the parameters of every equation, and `scope` the variables that
/// may occur. If `normalised`, the formula has no `!` and `=>` outside of data expressions, and no
/// quantifier that shadows a variable.
fn random_formula<R: Rng>(
    rng: &mut R,
    parameters: &[Vec<usize>],
    scope: &mut Vec<usize>,
    depth: usize,
    normalised: bool,
) -> PbesExpression {
    let data = |rng: &mut R, scope: &[usize]| PbesExpression::from(random_data(rng, scope));
    if depth == 0 || rng.random_bool(0.2) {
        return match rng.random_range(0..5) {
            0 => data(rng, scope),
            1 if !normalised => PbesExpression::not(&data(rng, scope)),
            1 => data(rng, scope),
            _ => {
                let target = rng.random_range(0..parameters.len());
                let arguments: Vec<DataExpression> = parameters[target]
                    .iter()
                    .map(|parameter| random_argument(rng, *parameter, scope))
                    .collect();
                instantiation(EQUATIONS[target], &arguments)
            }
        };
    }

    match rng.random_range(0..8) {
        0 => PbesExpression::and(
            &data(rng, scope),
            &random_formula(rng, parameters, scope, depth - 1, normalised),
        ),
        1 => PbesExpression::or(
            &random_formula(rng, parameters, scope, depth - 1, normalised),
            &data(rng, scope),
        ),
        2 if !normalised => PbesExpression::imp(
            &data(rng, scope),
            &random_formula(rng, parameters, scope, depth - 1, normalised),
        ),
        2 | 3 => PbesExpression::and(
            &random_formula(rng, parameters, scope, depth - 1, normalised),
            &random_formula(rng, parameters, scope, depth - 1, normalised),
        ),
        4 => PbesExpression::or(
            &random_formula(rng, parameters, scope, depth - 1, normalised),
            &random_formula(rng, parameters, scope, depth - 1, normalised),
        ),
        5 => {
            // A shared subformula, under different guards.
            let shared = random_formula(rng, parameters, scope, depth - 1, normalised);
            PbesExpression::or(&PbesExpression::and(&data(rng, scope), &shared), &shared)
        }
        _ => {
            let candidates: Vec<usize> = (0..NAMES.len())
                .filter(|index| !normalised || !scope.contains(index))
                .collect();
            let Some(&bound) = candidates.choose(rng) else {
                return data(rng, scope);
            };
            scope.push(bound);
            let body = random_formula(rng, parameters, scope, depth - 1, normalised);
            scope.pop();
            if rng.random_bool(0.5) {
                PbesExpression::forall(&[variable(bound)], &body)
            } else {
                PbesExpression::exists(&[variable(bound)], &body)
            }
        }
    }
}

/// A random PBES with one to three equations, named by [EQUATIONS], over Boolean parameters, whose
/// initial instantiation has closed arguments. See [random_formula] for `normalised`.
fn random_pbes<R: Rng>(rng: &mut R, normalised: bool) -> Pbes {
    let count = rng.random_range(1..=3);
    // Equations without parameters are common, since constant elimination has to propagate
    // through them as well.
    let parameters: Vec<Vec<usize>> = (0..count)
        .map(|_| {
            let mut names: Vec<usize> = (0..NAMES.len()).collect();
            names.shuffle(rng);
            names.truncate(rng.random_range(0..=2));
            names
        })
        .collect();
    let equations = (0..count)
        .map(|index| {
            let mut scope = parameters[index].clone();
            let formula = random_formula(rng, &parameters, &mut scope, 3, normalised);
            let symbol = if rng.random_bool(0.5) {
                FixpointSymbol::Nu
            } else {
                FixpointSymbol::Mu
            };
            let variables: Vec<DataVariable> = parameters[index].iter().map(|index| variable(*index)).collect();
            equation(symbol, EQUATIONS[index], &variables, formula)
        })
        .collect();
    let initial: Vec<DataExpression> = parameters[0]
        .iter()
        .map(|_| DataExpression::bool_literal(rng.random_bool(0.5)))
        .collect();
    pbes(equations, &initial)
}

/// A Boolean equation system formula, over the variables `(equation, valuation)`.
enum Bes {
    Constant(bool),
    Variable(usize, usize),
    Not(Rc<Bes>),
    And(Rc<Bes>, Rc<Bes>),
    Or(Rc<Bes>, Rc<Bes>),
}

impl Bes {
    /// The value of the formula, its depth is bounded by the generated formulas.
    fn evaluate(&self, values: &[Vec<bool>]) -> bool {
        match self {
            Bes::Constant(value) => *value,
            Bes::Variable(equation, valuation) => values[*equation][*valuation],
            Bes::Not(body) => !body.evaluate(values),
            Bes::And(lhs, rhs) => lhs.evaluate(values) && rhs.evaluate(values),
            Bes::Or(lhs, rhs) => lhs.evaluate(values) || rhs.evaluate(values),
        }
    }
}

/// The right-hand side of every instance `X(w)` of an equation of a PBES, and its fixpoint symbol.
struct Instances {
    symbols: Vec<FixpointSymbol>,
    /// The parameters of every equation.
    parameters: Vec<Vec<DataVariable>>,
    /// The formula of every equation at every valuation of [NAMES].
    formulas: Vec<Vec<Rc<Bes>>>,
}

impl Instances {
    /// Solves the blocks from `block` on, with the values of the earlier ones fixed, by
    /// computing the nested fixpoints by approximation.
    fn solve(&self, block: usize, values: &mut Vec<Vec<bool>>) {
        if block == self.formulas.len() {
            return;
        }
        values[block] = vec![self.symbols[block] == FixpointSymbol::Nu; VALUATIONS];
        loop {
            self.solve(block + 1, values);
            let next: Vec<bool> = (0..VALUATIONS)
                .map(|w| self.formulas[block][restrict(w, &self.parameters[block])].evaluate(values))
                .collect();
            if next == values[block] {
                return;
            }
            values[block] = next;
        }
    }
}

/// The complete data specification for the Boolean operations that [random_data] uses.
fn bool_data_specification() -> Mcrl2DataSpecification {
    let a = DataExpression::from(variable(0));
    let operations = DataExpression::equal(
        &SortExpression::bool(),
        &DataExpression::and(&a, &DataExpression::negation(&a)),
        &DataExpression::or(&a, &a),
    );
    pbes(
        vec![equation(FixpointSymbol::Nu, "X0", &[variable(0)], operations.into())],
        &[DataExpression::bool_literal(true)],
    )
    .complete_data_specification()
    .expect("The data specification of Booleans is complete")
}

/// A rewriter for [bool_data_specification]. Completing the data specification and building the
/// rewriter dominates the time of a test, so it is done once.
fn bool_rewriter() -> InnermostRewriter {
    InnermostRewriter::new(&RewriteSpecification::from_data_specification(
        &bool_data_specification(),
    ))
}

/// The solution of the initial instantiation of `pbes`, which [random_pbes] generates or a
/// transformation produces from one, with a [bool_rewriter].
fn solution(pbes: &Pbes, rewriter: &mut BoundRewriter<'_, InnermostRewriter>) -> bool {
    let mut evaluate = |expression: &DataExpression, w: usize| -> bool {
        let sigma: VecSubstitution = (0..NAMES.len())
            .map(|index| (variable(index), DataExpression::bool_literal(w & (1 << index) != 0)))
            .collect();
        let value = rewriter.rewrite_with(expression, &sigma);
        assert!(
            is_bool_literal(&value, true) || is_bool_literal(&value, false),
            "{expression} rewrites to {value}"
        );
        is_bool_literal(&value, true)
    };

    let index: HashMap<String, usize> = pbes
        .equations
        .iter()
        .enumerate()
        .map(|(index, equation)| (equation.variable.name().value().to_string(), index))
        .collect();
    let parameters: Vec<Vec<DataVariable>> = pbes
        .equations
        .iter()
        .map(|equation| equation.variable.parameters().iter().collect())
        .collect();
    let every = |f: &mut dyn FnMut(usize) -> Bes| -> Vec<Rc<Bes>> { (0..VALUATIONS).map(|w| Rc::new(f(w))).collect() };
    let pointwise = |lhs: &[Rc<Bes>], rhs: &[Rc<Bes>], f: fn(Rc<Bes>, Rc<Bes>) -> Bes| -> Vec<Rc<Bes>> {
        lhs.iter()
            .zip(rhs)
            .map(|(lhs, rhs)| Rc::new(f(lhs.clone(), rhs.clone())))
            .collect()
    };
    // `Q d. φ` at `w` combines `φ` at `w` with every value of `d`.
    let quantify = |variables: Vec<DataVariable>, body: &[Rc<Bes>], f: fn(Rc<Bes>, Rc<Bes>) -> Bes| -> Vec<Rc<Bes>> {
        let mask = variables.iter().map(bit).fold(0, |mask, bit| mask | bit);
        (0..VALUATIONS)
            .map(|w| {
                let mut values = (0..VALUATIONS)
                    .filter(|s| s & !mask == 0)
                    .map(|s| body[(w & !mask) | s].clone());
                let first = values.next().expect("the empty assignment");
                values.fold(first, |result, value| Rc::new(f(result, value)))
            })
            .collect()
    };

    let mut cache = HashMap::new();
    let formulas = pbes
        .equations
        .iter()
        .map(|equation| {
            fold_pbes_expr(
                &equation.formula.copy(),
                &mut cache,
                |_, node: PbesFold<'_, Vec<Rc<Bes>>>| match node {
                    PbesFold::True => every(&mut |_| Bes::Constant(true)),
                    PbesFold::False => every(&mut |_| Bes::Constant(false)),
                    PbesFold::Data(data) => every(&mut |w| Bes::Constant(evaluate(&data.protect(), w))),
                    PbesFold::Instantiation(instantiation) => {
                        let target = index[instantiation.name().value()];
                        let arguments: Vec<DataExpression> = instantiation.arguments().iter().collect();
                        every(&mut |w| {
                            let valuation = parameters[target]
                                .iter()
                                .zip(&arguments)
                                .filter(|(_, argument)| evaluate(argument, w))
                                .fold(0, |valuation, (parameter, _)| valuation | bit(parameter));
                            Bes::Variable(target, valuation)
                        })
                    }
                    PbesFold::Not(body) => body.iter().map(|body| Rc::new(Bes::Not(body.clone()))).collect(),
                    PbesFold::And(lhs, rhs) => pointwise(&lhs, &rhs, Bes::And),
                    PbesFold::Or(lhs, rhs) => pointwise(&lhs, &rhs, Bes::Or),
                    PbesFold::Imp(lhs, rhs) => {
                        let negated: Vec<Rc<Bes>> = lhs.iter().map(|lhs| Rc::new(Bes::Not(lhs.clone()))).collect();
                        pointwise(&negated, &rhs, Bes::Or)
                    }
                    PbesFold::Forall(variables, body) => quantify(variables.iter().collect(), &body, Bes::And),
                    PbesFold::Exists(variables, body) => quantify(variables.iter().collect(), &body, Bes::Or),
                },
            )
        })
        .collect();

    let instances = Instances {
        symbols: pbes.equations.iter().map(|equation| equation.symbol).collect(),
        parameters: parameters.clone(),
        formulas,
    };
    let mut values = vec![Vec::new(); pbes.equations.len()];
    instances.solve(0, &mut values);

    let initial = index[pbes.initial_state.name().value()];
    let valuation = parameters[initial]
        .iter()
        .zip(pbes.initial_state.arguments().iter())
        .filter(|(_, argument)| evaluate(argument, 0))
        .fold(0, |valuation, (parameter, _)| valuation | bit(parameter));
    values[initial][valuation]
}

/// Applies constant elimination to `pbes`, with a [bool_rewriter].
fn eliminate_constants(pbes: Pbes, rewriter: &mut BoundRewriter<'_, InnermostRewriter>) -> (Pbes, usize) {
    let mut system = IndexedPbes::new(pbes).expect("The PBES is well formed");
    let eliminated = eliminate_constant_parameters(&mut system, rewriter);
    (system.into_pbes(), eliminated.iter().map(VecSubstitution::len).sum())
}

/// Applies parameter elimination to `pbes`.
fn remove_unused(pbes: Pbes) -> (Pbes, usize) {
    let mut system = IndexedPbes::new(pbes).expect("The PBES is well formed");
    let removed = remove_unused_parameters(&mut system);
    (system.into_pbes(), removed.iter().map(Vec::len).sum())
}

/// Constant and parameter elimination, alone and in both orders, keep the solution of the
/// initial instantiation, and give a PBES whose instantiations match the equations.
#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_random_parameter_transformations_keep_the_solution() {
    let inner = bool_rewriter();
    let mut context = inner.create_context();
    let mut rewriter = BoundRewriter::new(&inner, &mut context);
    random_test(300, |rng| {
        let input = random_pbes(rng, false);
        let expected = solution(&input, &mut rewriter);

        let (constants, _) = eliminate_constants(input.clone(), &mut rewriter);
        let (unused, _) = remove_unused(input.clone());
        let (constants_then_unused, _) = remove_unused(constants.clone());
        let (unused_then_constants, _) = eliminate_constants(unused.clone(), &mut rewriter);
        for (what, result) in [
            ("constant elimination", constants),
            ("parameter elimination", unused),
            ("constant then parameter elimination", constants_then_unused),
            ("parameter then constant elimination", unused_then_constants),
        ] {
            assert!(
                IndexedPbes::new(result.clone()).is_ok(),
                "{what} gives an ill formed PBES:\n{result}"
            );
            assert_eq!(
                solution(&result, &mut rewriter),
                expected,
                "{what} changes the solution of\n{input}\ninto\n{result}"
            );
        }
    });
}

/// The number of quantified variables in the formulas of `pbes`, per distinct quantifier.
fn quantified_variables(pbes: &Pbes) -> usize {
    let mut count = 0;
    let mut visited = HashSet::new();
    for equation in &pbes.equations {
        let _: Option<Infallible> = equation.formula.copy().visit_distinct(&mut visited, |_, kind| {
            if let PbesKind::Forall(variables, _) | PbesKind::Exists(variables, _) = kind {
                count += variables.iter().count();
            }
            ControlFlow::Continue(())
        });
    }
    count
}

/// The one-point rule keeps the solution of the initial instantiation, also when quantifiers
/// shadow other variables.
#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_random_one_point_rule_keeps_the_solution() {
    let inner = bool_rewriter();
    let mut context = inner.create_context();
    let mut rewriter = BoundRewriter::new(&inner, &mut context);
    random_test(1000, |rng| {
        let input = random_pbes(rng, false);
        let result = one_point_rule_rewrite(&input, &mut rewriter);
        assert!(
            IndexedPbes::new(result.clone()).is_ok(),
            "the one-point rule gives an ill formed PBES:\n{result}"
        );
        assert_eq!(
            solution(&result, &mut rewriter),
            solution(&input, &mut rewriter),
            "the one-point rule changes the solution of\n{input}\ninto\n{result}"
        );
    });
}

/// Simplifying and moving quantifiers inwards keep the solution of the initial instantiation.
/// Nothing is left to simplify or to move afterwards.
#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_random_quantifier_transformations_keep_the_solution() {
    let inner = bool_rewriter();
    let mut context = inner.create_context();
    let mut rewriter = BoundRewriter::new(&inner, &mut context);
    random_test(1000, |rng| {
        let input = random_pbes(rng, false);
        let expected = solution(&input, &mut rewriter);
        let simplified = simplify_pbes(&input);
        let inside = quantifiers_inside(&simplified);
        for (what, result) in [
            ("simplifying", &simplified),
            ("moving quantifiers inwards", &inside),
            (
                "moving quantifiers inwards without simplifying",
                &quantifiers_inside(&input),
            ),
        ] {
            assert_eq!(
                solution(result, &mut rewriter),
                expected,
                "{what} changes the solution of\n{input}\ninto\n{result}"
            );
        }

        for (what, result) in [
            ("simplify", simplify_pbes(&inside)),
            ("quantifiers_inside", quantifiers_inside(&inside)),
        ] {
            for (before, after) in inside.equations.iter().zip(&result.equations) {
                assert_eq!(before.formula, after.formula, "{what} changes the result for\n{input}");
            }
        }
    });
}

/// The winner of the parity game of a PBES is its solution, whichever transformations the explorer
/// applies and with several threads, also after transforming its quantifiers. Putting the constants of the prepared PBES back
/// gives a PBES with the same solution.
#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_random_exploration_agrees_with_the_solution() {
    let inner = bool_rewriter();
    let mut context = inner.create_context();
    let mut rewriter = BoundRewriter::new(&inner, &mut context);

    // The generated PBESs only use Boolean operations, so the explorations can share a rewriter.
    let data_specification = bool_data_specification();
    let shared = InnerDataRewriter::new(RewriterKind::default(), &data_specification).unwrap();

    let iterations = if cfg!(debug_assertions) { 20 } else { 100 };
    random_test(iterations, |rng| {
        let mut input = random_pbes(rng, false);
        input.data_specification = data_specification.clone();
        let expected = solution(&input, &mut rewriter);
        let (name, pbes) = match rng.random_range(0..4) {
            0 => ("nothing", input.clone()),
            1 => ("simplify", simplify_pbes(&input)),
            2 => ("quantifiers_inside", quantifiers_inside(&input)),
            _ => ("one_point_rule", one_point_rule_rewrite(&input, &mut rewriter)),
        };
        let prepared =
            TransformedPbes::new(&pbes, &shared, EXPLICIT_PBES_PREPROCESSING).expect("the PBES is well formed");
        assert_eq!(
            solution(&prepared.to_pbes(), &mut rewriter),
            expected,
            "preparing changes the solution of\n{pbes}"
        );

        let mut random = vec![
            PbesTransformation::InstantiateGlobalVariables,
            PbesTransformation::Simplify,
            PbesTransformation::QuantifiersInside,
            PbesTransformation::OnePointRuleRewrite,
            PbesTransformation::OrderQuantifiedVariables,
        ];
        random.shuffle(rng);
        random.truncate(rng.random_range(0..=random.len()));
        if rng.random() {
            random.push(PbesTransformation::ReplaceConstantsByVariables);
        }

        for transformations in [&[], EXPLICIT_PBES_PREPROCESSING, &random] {
            let timing = Timing::new();
            for (threads, game) in [
                (
                    1,
                    explore_pbes(&pbes, &shared, transformations, None, ExplorationStrategy::Bfs, &timing),
                ),
                (
                    3,
                    explore_pbes_parallel(&pbes, &shared, transformations, None, 3, false, &timing),
                ),
            ] {
                let game = game.unwrap_or_else(|error| panic!("{error}, for\n{pbes}"));
                let (winning, _) = solve_zielonka(&game, false);
                assert_eq!(
                    winning[Player::Even.to_index()][*game.initial_vertex()],
                    expected,
                    "with {name}, {transformations:?} and {threads} threads, the game of\n{pbes}\nhas another solution than\n{input}"
                );
            }
        }
    });
}

/// Writes the connectives and quantifiers of `expr` with negations and implications, which keeps the
/// solution. Every instantiation still occurs under an even number of negations.
fn denormalise<R: Rng>(rng: &mut R, expr: &PbesExpression) -> PbesExpression {
    let not = |expr: PbesExpression| PbesExpression::not(&expr);
    fold_pbes_expr(&expr.copy(), &mut HashMap::new(), |expr, node| match node {
        PbesFold::And(lhs, rhs) => not(PbesExpression::imp(&lhs, &not(rhs))),
        PbesFold::Or(lhs, rhs) if rng.random() => PbesExpression::imp(&not(lhs), &rhs),
        PbesFold::Or(lhs, rhs) => not(PbesExpression::and(&not(lhs), &not(rhs))),
        PbesFold::Forall(variables, body) => not(PbesExpression::exists(&variables.to_vec(), &not(body))),
        PbesFold::Exists(variables, body) => not(PbesExpression::forall(&variables.to_vec(), &not(body))),
        PbesFold::Not(body) => not(body),
        PbesFold::Imp(lhs, rhs) => PbesExpression::imp(&lhs, &rhs),
        PbesFold::True | PbesFold::False | PbesFold::Data(_) | PbesFold::Instantiation(_) => expr.protect(),
    })
}

/// Normalising keeps the solution, and leaves negations of data expressions only.
#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_random_normalise_keeps_the_solution() {
    let inner = bool_rewriter();
    let mut context = inner.create_context();
    let mut rewriter = BoundRewriter::new(&inner, &mut context);
    random_test(300, |rng| {
        let mut input = random_pbes(rng, false);
        let expected = solution(&input, &mut rewriter);
        for equation in &mut input.equations {
            equation.formula = denormalise(rng, &equation.formula);
        }
        assert_eq!(
            solution(&input, &mut rewriter),
            expected,
            "denormalise is wrong for\n{input}"
        );

        let result = normalise_pbes(&input).expect("the PBES is monotone");
        assert_eq!(
            solution(&result, &mut rewriter),
            expected,
            "normalising\n{input}\ngives\n{result}"
        );
        for equation in &result.equations {
            let violated = equation.formula.copy().any(|node| match node.kind() {
                PbesKind::Not(body) => body.as_data().is_none(),
                PbesKind::Imp(..) => true,
                _ => false,
            });
            assert!(!violated, "normalising\n{input}\ngives\n{result}");
        }
    });
}

/// Renaming the variables that shadow another one keeps the solution, and leaves no shadowing.
#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_random_rename_shadowing_keeps_the_solution() {
    let inner = bool_rewriter();
    let mut context = inner.create_context();
    let mut rewriter = BoundRewriter::new(&inner, &mut context);
    // The solver of these tests only knows the variables of [NAMES], so the explorer solves the result.
    let data_specification = bool_data_specification();
    let shared = InnerDataRewriter::new(RewriterKind::default(), &data_specification).unwrap();

    let mut renamed = 0;
    random_test(if cfg!(debug_assertions) { 50 } else { 300 }, |rng| {
        let mut input = random_pbes(rng, false);
        input.data_specification = data_specification.clone();
        let expected = solution(&input, &mut rewriter);
        renamed += usize::from(input.check_no_shadowing().is_err());

        let result = rename_shadowing_variables(&input);
        assert_eq!(result.check_well_typed(), Ok(()), "for\n{input}");
        assert_eq!(result.check_no_shadowing(), Ok(()), "for\n{input}");
        let game = explore_pbes(&result, &shared, &[], None, ExplorationStrategy::Bfs, &Timing::new())
            .unwrap_or_else(|error| panic!("{error}, for\n{result}"));
        let (winning, _) = solve_zielonka(&game, false);
        assert_eq!(
            winning[Player::Even.to_index()][*game.initial_vertex()],
            expected,
            "renaming\n{input}\ngives\n{result}"
        );
    });
    assert!(renamed > 0, "no generated PBES has shadowing");
}

/// Only the free occurrences of a renamed variable change: `a && a` is not simplified, and a data quantifier
/// that binds `a` again keeps its name. The name `a_0` is not used, since a data quantifier declares it.
#[test]
fn test_rename_shadowing_only_substitutes() {
    let bool_variable = |name: &str| DataVariable::with_sort(name, SortExpression::bool().copy());
    let exists = |variable: &DataVariable, body: DataExpression| -> DataExpression {
        DataAbstraction::new(BinderType::Exists, std::slice::from_ref(variable), body).into()
    };
    let a = bool_variable("a");
    let unused = bool_variable("a_0");
    // The equation `X0(a) = val(a) && exists a . body`, with the inner variable named `inner`.
    let system = |inner: &DataVariable| {
        let value = DataExpression::from(inner.clone());
        let body = [
            DataExpression::and(&value, &value),
            exists(&a, DataExpression::from(a.clone())),
            exists(&unused, value.clone()),
        ]
        .into_iter()
        .fold(instantiation("X0", &[value]), |body, data| {
            PbesExpression::and(&body, &data.into())
        });
        let quantified = PbesExpression::exists(std::slice::from_ref(inner), &body);
        pbes(
            vec![equation(
                FixpointSymbol::Nu,
                "X0",
                std::slice::from_ref(&a),
                PbesExpression::and(&DataExpression::from(a.clone()).into(), &quantified),
            )],
            &[DataExpression::bool_literal(true)],
        )
    };

    let result = rename_shadowing_variables(&system(&a));
    assert_eq!(
        result.equations[0].formula,
        system(&bool_variable("a_1")).equations[0].formula
    );
}

/// `X0 = !X0` is not monotone, and `X0 = !X0 => X0` is.
#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_normalise_rejects_a_negated_instantiation() {
    let x = instantiation("X0", &[]);
    let not_x = PbesExpression::not(&x);
    let system = |formula: PbesExpression| pbes(vec![equation(FixpointSymbol::Nu, "X0", &[], formula)], &[]);

    assert!(normalise_pbes(&system(not_x.clone())).is_err());
    assert!(normalise_pbes(&system(PbesExpression::imp(&x, &x))).is_err());
    let result = normalise_pbes(&system(PbesExpression::imp(&not_x, &x))).unwrap();
    assert_eq!(result.equations[0].formula, x, "both operands are the same");
}

/// Symbolic exploration and solving gives the solution, for every encoding and strategy.
#[test]
#[cfg_attr(miri, ignore)] // oxidd does not work with miri.
fn test_random_symbolic_exploration_agrees_with_the_solution() {
    let inner = bool_rewriter();
    let mut context = inner.create_context();
    let mut rewriter = BoundRewriter::new(&inner, &mut context);
    let data_specification = bool_data_specification();
    let shared = InnerDataRewriter::new(RewriterKind::default(), &data_specification).unwrap();

    let iterations = if cfg!(debug_assertions) { 20 } else { 100 };
    random_test(iterations, |rng| {
        let mut input = random_pbes(rng, false);
        input.data_specification = data_specification.clone();
        let expected = solution(&input, &mut rewriter);

        let transformed = TransformedPbes::new(&input, &shared, SYMBOLIC_PBES_PREPROCESSING)
            .expect("the PBES is well formed")
            .to_pbes();
        let srf = pbes_to_srf(&transformed, rng.random()).expect("the PBES is normalised");

        let mut sizes = Vec::new();
        for reset in [false, true] {
            let storage = oxidd::ldd::new_manager(1 << 16, 1 << 14, rng.random_range(1..=2));
            let encoding = SymbolicLpsOptions {
                grouping: [SummandGrouping::None, SummandGrouping::Used, SummandGrouping::Simple]
                    .choose(rng)
                    .expect("there are groupings")
                    .clone(),
                order: if rng.random() {
                    VariableOrder::WES
                } else {
                    VariableOrder::None
                },
            };
            let options = ReachabilityOptions {
                cached: rng.random(),
                strategy: *[
                    merc_symbolic::ExplorationStrategy::BreadthFirst,
                    merc_symbolic::ExplorationStrategy::Chaining,
                    merc_symbolic::ExplorationStrategy::Fixpoint,
                    merc_symbolic::ExplorationStrategy::FixpointChaining,
                    merc_symbolic::ExplorationStrategy::Saturation,
                ]
                .choose(rng)
                .expect("there are strategies"),
                ..Default::default()
            };
            let timing = Timing::new();

            let explorer = || SrfExplorer::new(&srf, &shared, reset).expect("the SRF PBES is supported");
            let result = explore_pbes_symbolic_game(&storage, explorer(), &encoding, &options, true, &timing)
                .unwrap_or_else(|error| panic!("{error}, for\n{input}"));
            let states = explore_pbes_symbolic(&storage, explorer(), &encoding, &options, &timing).unwrap();
            let mut cache = Default::default();
            let size = storage.len_cached(&result.vertices, &mut cache);
            assert_eq!(size, storage.len_cached(&states, &mut cache));
            sizes.push(size);

            let game = ExtendedParityGame::new(result.game, result.initial_vertex, result.sinks);
            let (winner, strategy) = solve_symbolic_zielonka(&game, false).unwrap();
            verify_symbolic_strategy(&game.game, &game.initial_vertex, &strategy)
                .unwrap_or_else(|error| panic!("{error}, for\n{input}"));
            assert_eq!(
                winner == Player::Even,
                expected,
                "with reset = {reset}, {encoding:?} and {options:?}, the game of\n{input}\nhas another solution"
            );
        }
        let [SatCount::Exact(unchanged), SatCount::Exact(reset)] = sizes[..] else {
            panic!("the game is small, but has {sizes:?} vertices");
        };
        assert!(reset <= unchanged, "resetting gives {sizes:?} vertices for\n{input}");
    });
}

/// `exists a, b . a == b && X0(b, a)` and `forall a, b . !(a == b) || X0(b, a)` both become a
/// quantifier over one variable, and with the conjunct or disjunct that fixes `b` as well, none
/// is left.
#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_one_point_rule_eliminates_variables() {
    let inner = bool_rewriter();
    let mut context = inner.create_context();
    let mut rewriter = BoundRewriter::new(&inner, &mut context);
    let bool_sort = SortExpression::bool();
    let (a, b, c, d) = (variable(0), variable(1), variable(2), variable(3));
    let data = |variable: &DataVariable| DataExpression::from(variable.clone());
    let x = instantiation("X0", &[data(&b), data(&a)]);
    let equal = DataExpression::equal(&bool_sort, &data(&a), &data(&b));
    let fixed = DataExpression::and(&equal, &DataExpression::equal(&bool_sort, &data(&b), &data(&c)));

    for (guard, remaining) in [(equal, 1), (fixed, 0)] {
        let not_guard = PbesExpression::from(DataExpression::negation(&guard));
        let variables = [a.clone(), b.clone()];
        for formula in [
            PbesExpression::exists(&variables, &PbesExpression::and(&guard.clone().into(), &x)),
            PbesExpression::forall(&variables, &PbesExpression::or(&not_guard, &x)),
        ] {
            let input = pbes(
                vec![equation(FixpointSymbol::Nu, "X0", &[c.clone(), d.clone()], formula)],
                &[DataExpression::bool_literal(true), DataExpression::bool_literal(false)],
            );
            let result = one_point_rule_rewrite(&input, &mut rewriter);
            assert_eq!(quantified_variables(&result), remaining, "for {input}\ninto {result}");
        }
    }
}

/// `exists a . a == b && X0(a) && (forall a . X0(a))` becomes `X0(b) && (forall a . X0(a))`: the
/// value of the outer `a` is not used for the inner one.
#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_one_point_rule_respects_shadowing() {
    let (a, b) = (variable(0), variable(1));
    let x = |variable: &DataVariable| instantiation("X0", &[variable.clone().into()]);
    let inner = PbesExpression::forall(std::slice::from_ref(&a), &x(&a));
    let guard = DataExpression::equal(&SortExpression::bool(), &a.clone().into(), &b.clone().into());
    let body = PbesExpression::and(&PbesExpression::and(&guard.into(), &x(&a)), &inner);
    let input = pbes(
        vec![equation(
            FixpointSymbol::Nu,
            "X0",
            std::slice::from_ref(&b),
            PbesExpression::exists(std::slice::from_ref(&a), &body),
        )],
        &[DataExpression::bool_literal(true)],
    );
    let rewriter = bool_rewriter();
    let result = one_point_rule_rewrite(
        &input,
        &mut BoundRewriter::new(&rewriter, &mut rewriter.create_context()),
    );
    assert_eq!(result.equations[0].formula, PbesExpression::and(&x(&b), &inner));
}

/// `exists a . a == b && (forall b . X0(a, b))`: replacing `a` by `b` would capture it, so the
/// quantifier stays.
#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_one_point_rule_avoids_capture() {
    let (a, b, c) = (variable(0), variable(1), variable(2));
    let data = |variable: &DataVariable| DataExpression::from(variable.clone());
    let inner = PbesExpression::forall(std::slice::from_ref(&b), &instantiation("X0", &[data(&a), data(&b)]));
    let guard = DataExpression::equal(&SortExpression::bool(), &data(&a), &data(&b));
    let formula = PbesExpression::exists(std::slice::from_ref(&a), &PbesExpression::and(&guard.into(), &inner));
    let input = pbes(
        vec![equation(FixpointSymbol::Nu, "X0", &[b, c], formula.clone())],
        &[DataExpression::bool_literal(true), DataExpression::bool_literal(true)],
    );
    let rewriter = bool_rewriter();
    let result = one_point_rule_rewrite(
        &input,
        &mut BoundRewriter::new(&rewriter, &mut rewriter.create_context()),
    );
    assert_eq!(result.equations[0].formula, formula);
}

/// The conversions to (pre-)SRF keep the solution of the initial instantiation, also when the
/// result is made total. Conditions contain no propositional variables, except that those of
/// pre-SRF may contain counter-example variables, but not under a negation.
#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_random_srf_keeps_the_solution() {
    let inner = bool_rewriter();
    let mut context = inner.create_context();
    let mut rewriter = BoundRewriter::new(&inner, &mut context);
    random_test(300, |rng| {
        let input = random_pbes(rng, true);
        let expected = solution(&input, &mut rewriter);

        for merge in [false, true] {
            for pre in [false, true] {
                let srf = if pre {
                    pbes_to_pre_srf(&input, merge)
                } else {
                    pbes_to_srf(&input, merge)
                }
                .expect("the PBES is normalised and well typed");
                let result = srf.to_pbes();
                let context = format!("pre-SRF = {pre}, merge = {merge}:\n{input}\ngives\n{result}");

                for summand in srf.equations().flat_map(|equation| equation.summands()) {
                    assert!(is_simple_expression(&summand.condition().copy(), pre), "{context}");
                }
                for equation in &result.equations {
                    let negated = equation.formula.copy().any(|node| match node.kind() {
                        PbesKind::Not(body) => !is_simple_expression(&body, false),
                        _ => false,
                    });
                    assert!(!negated, "{context}");
                }
                if !pre {
                    let simplified = simplify_srf_pbes(&srf).to_pbes();
                    assert_eq!(simplified.to_string(), result.to_string(), "not simplified: {context}");
                }
                result
                    .check_well_typed()
                    .unwrap_or_else(|error| panic!("{error}: {context}"));
                match result.check_no_shadowing() {
                    Ok(()) => assert!(
                        pre || is_srf(&result).expect("the result has no shadowing"),
                        "{context}"
                    ),
                    // TODO: a condition that is moved below a quantifier can repeat its variable.
                    Err(PbesShadowingError::Quantifier { .. }) if merge => {}
                    Err(error) => panic!("{error}: {context}"),
                }
                assert_eq!(solution(&result, &mut rewriter), expected, "{context}");

                let mut total = srf;
                total.make_total();
                for equation in total.equations() {
                    let applicable = equation.summands().iter().any(|summand| {
                        summand.parameters().is_empty() && matches!(summand.condition().kind(), PbesKind::True)
                    });
                    assert!(applicable, "not total: {context}");
                }
                assert_eq!(solution(&total.to_pbes(), &mut rewriter), expected, "total: {context}");
            }
        }
    });
}

/// `X0 = X1 && X2(true)`, `X1 = X2(false)` and `X2(a) = val(a)`: `a` takes both values, the one
/// through `X1`, which has no parameters, so constant elimination keeps it.
#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_parameter_reached_through_an_equation_without_parameters_is_not_constant() {
    let a = variable(0);
    let input = pbes(
        vec![
            equation(
                FixpointSymbol::Nu,
                "X0",
                &[],
                PbesExpression::and(
                    &instantiation("X1", &[]),
                    &instantiation("X2", &[DataExpression::bool_literal(true)]),
                ),
            ),
            equation(
                FixpointSymbol::Nu,
                "X1",
                &[],
                instantiation("X2", &[DataExpression::bool_literal(false)]),
            ),
            equation(
                FixpointSymbol::Nu,
                "X2",
                std::slice::from_ref(&a),
                DataExpression::from(a.clone()).into(),
            ),
        ],
        &[],
    );

    let inner = bool_rewriter();
    let mut context = inner.create_context();
    let mut rewriter = BoundRewriter::new(&inner, &mut context);
    let (result, eliminated) = eliminate_constants(input.clone(), &mut rewriter);
    assert_eq!(eliminated, 0);
    assert!(!solution(&input, &mut rewriter));
    assert!(!solution(&result, &mut rewriter));
}

/// `X0(b) = b => X1(b, b)` and `X1(c, d) = val(c) || X1(c, d)`: `d` only feeds itself.
#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_parameter_that_only_feeds_itself_is_removed() {
    let (b, c, d) = (variable(1), variable(2), variable(3));
    let data = |variable: &DataVariable| DataExpression::from(variable.clone());
    let input = pbes(
        vec![
            equation(
                FixpointSymbol::Nu,
                "X0",
                std::slice::from_ref(&b),
                PbesExpression::imp(&data(&b).into(), &instantiation("X1", &[data(&b), data(&b)])),
            ),
            equation(
                FixpointSymbol::Nu,
                "X1",
                &[c.clone(), d.clone()],
                PbesExpression::or(&data(&c).into(), &instantiation("X1", &[data(&c), data(&d)])),
            ),
        ],
        &[DataExpression::bool_literal(true)],
    );

    let mut system = IndexedPbes::new(input).expect("The PBES is well formed");
    let removed = remove_unused_parameters(&mut system);
    assert!(removed[0].is_empty());
    assert_eq!(removed[1], [d]);
    let result = system.into_pbes();
    assert_eq!(
        result.equations[1].variable,
        PropositionalVariable::new("X1", std::slice::from_ref(&c))
    );
    assert_eq!(
        result.equations[0].formula,
        PbesExpression::imp(&data(&b).into(), &instantiation("X1", &[data(&b)]))
    );
}

/// `X0(b, c) = val(c) && (b && X0(b, !c))` with `X0(false, true)`: the instantiation is guarded
/// by `b`, which is `false`, so it does not count, and both parameters are constant.
#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_instantiation_under_a_false_guard_is_ignored() {
    let (b, c) = (variable(1), variable(2));
    let data = |variable: &DataVariable| DataExpression::from(variable.clone());
    let formula = PbesExpression::and(
        &data(&c).into(),
        &PbesExpression::and(
            &data(&b).into(),
            &instantiation("X0", &[data(&b), DataExpression::negation(&data(&c))]),
        ),
    );
    let system = |initial: bool| {
        pbes(
            vec![equation(
                FixpointSymbol::Nu,
                "X0",
                &[b.clone(), c.clone()],
                formula.clone(),
            )],
            &[
                DataExpression::bool_literal(initial),
                DataExpression::bool_literal(true),
            ],
        )
    };

    let inner = bool_rewriter();
    let mut context = inner.create_context();
    let mut rewriter = BoundRewriter::new(&inner, &mut context);
    let (result, eliminated) = eliminate_constants(system(false), &mut rewriter);
    assert_eq!(eliminated, 2);
    assert_eq!(result.initial_state, PropositionalVariableInstantiation::new("X0", &[]));

    // With `b` true the instantiation counts, and `!true` differs from `true`.
    let (_, eliminated) = eliminate_constants(system(true), &mut rewriter);
    assert_eq!(eliminated, 1, "only b is constant");
}

/// Instantiating a global variable on which the solution does not depend keeps the solution,
/// whatever its value. `X0` gets an extra parameter that is never read and always instantiated
/// with the global variable `g`, so these PBESs satisfy the precondition.
#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_random_instantiated_global_variable_keeps_the_solution() {
    let inner = bool_rewriter();
    let mut context = inner.create_context();
    let mut rewriter = BoundRewriter::new(&inner, &mut context);
    let g = DataVariable::with_sort("g", SortExpression::bool().copy());
    random_test(100, |rng| {
        let original = random_pbes(rng, false);
        let expected = solution(&original, &mut rewriter);

        // Not one of [NAMES], so no quantifier binds it.
        let unread = DataVariable::with_sort("unread", SortExpression::bool().copy());
        let mut cache = HashMap::new();
        let equations = original
            .equations
            .iter()
            .enumerate()
            .map(|(index, original)| {
                let formula = fold_pbes_expr(&original.formula.copy(), &mut cache, |expr, node| match node {
                    PbesFold::Instantiation(value) if value.name().value() == "X0" => {
                        let mut arguments: Vec<DataExpression> = value.arguments().iter().collect();
                        arguments.push(g.clone().into());
                        instantiation("X0", &arguments)
                    }
                    PbesFold::Not(body) => PbesExpression::not(&body),
                    PbesFold::And(lhs, rhs) => PbesExpression::and(&lhs, &rhs),
                    PbesFold::Or(lhs, rhs) => PbesExpression::or(&lhs, &rhs),
                    PbesFold::Imp(lhs, rhs) => PbesExpression::imp(&lhs, &rhs),
                    PbesFold::Forall(variables, body) => {
                        PbesExpression::forall(&variables.iter().collect::<Vec<_>>(), &body)
                    }
                    PbesFold::Exists(variables, body) => {
                        PbesExpression::exists(&variables.iter().collect::<Vec<_>>(), &body)
                    }
                    PbesFold::True | PbesFold::False | PbesFold::Data(_) | PbesFold::Instantiation(_) => expr.protect(),
                });
                let mut parameters: Vec<DataVariable> = original.variable.parameters().iter().collect();
                if index == 0 {
                    parameters.push(unread.clone());
                }
                equation(original.symbol, original.variable.name().value(), &parameters, formula)
            })
            .collect();
        let mut initial: Vec<DataExpression> = original.initial_state.arguments().iter().collect();
        initial.push(g.clone().into());
        let mut input = pbes(equations, &initial);
        input.global_variables = vec![g.clone()];

        for value in [false, true] {
            let mut system = IndexedPbes::new(input.clone()).expect("The PBES is well formed");
            instantiate_global_variables(&mut system, |_| Some(DataExpression::bool_literal(value)))
                .expect("Bool has a value");
            assert!(system.global_variables().is_empty());

            let result = system.into_pbes();
            assert_eq!(
                solution(&result, &mut rewriter),
                expected,
                "g = {value} changes the solution of\n{input}"
            );
        }
    });
}

/// In `X0(a) = val(a) && (exists b . X0(b)) && X0(c)` with the global variables `a`, `b` and `c`, only
/// `c` is free: the parameter and the quantified variable shadow the other two.
#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_parameter_shadows_global_variable() {
    let (a, b, c) = (variable(0), variable(1), variable(2));
    let x = |argument: DataExpression| instantiation("X0", &[argument]);
    let formula = |c: DataExpression| {
        let quantified = PbesExpression::exists(std::slice::from_ref(&b), &x(b.clone().into()));
        let data = PbesExpression::from(DataExpression::from(a.clone()));
        PbesExpression::and(&PbesExpression::and(&data, &quantified), &x(c))
    };
    let value = DataExpression::bool_literal(true);
    let mut input = pbes(
        vec![equation(
            FixpointSymbol::Nu,
            "X0",
            std::slice::from_ref(&a),
            formula(c.clone().into()),
        )],
        std::slice::from_ref(&value),
    );
    input.global_variables = vec![a.clone(), b.clone(), c.clone()];

    let mut system = IndexedPbes::new(input).expect("The PBES is well formed");
    instantiate_global_variables(&mut system, |_| Some(value.clone())).expect("Bool has a value");
    assert_eq!(system.into_pbes().equations[0].formula, formula(value));
}

/// `X0(b, c) = X1(b) && (X1(c) && X0(c, b))` and `X1(d) = val(d)`: the closure sees every parameter
/// once, in order, however often its equation is instantiated, and the parameters that it rejects
/// disappear from the declarations and from all instantiations.
#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_retain_parameters_presents_every_parameter_once() {
    let (b, c, d) = (variable(1), variable(2), variable(3));
    let data = |variable: &DataVariable| DataExpression::from(variable.clone());
    let x1 = |variable: &DataVariable| instantiation("X1", &[data(variable)]);
    let input = pbes(
        vec![
            equation(
                FixpointSymbol::Nu,
                "X0",
                &[b.clone(), c.clone()],
                PbesExpression::and(
                    &x1(&b),
                    &PbesExpression::and(&x1(&c), &instantiation("X0", &[data(&c), data(&b)])),
                ),
            ),
            equation(FixpointSymbol::Nu, "X1", std::slice::from_ref(&d), data(&d).into()),
        ],
        &[DataExpression::bool_literal(true), DataExpression::bool_literal(false)],
    );

    let mut seen = Vec::new();
    let mut system = IndexedPbes::new(input).expect("The PBES is well formed");
    system.retain_parameters(|parameter, variable| {
        seen.push((parameter, variable.clone()));
        *variable != b
    });
    let index = |equation, position| ParameterIndex {
        equation: EquationIndex::new(equation),
        position,
    };
    assert_eq!(
        seen,
        [(index(0, 0), b.clone()), (index(0, 1), c.clone()), (index(1, 0), d)]
    );

    assert_eq!(system.parameters(EquationIndex::new(0)), std::slice::from_ref(&c));
    let result = system.into_pbes();
    assert_eq!(
        result.equations[0].variable,
        PropositionalVariable::new("X0", std::slice::from_ref(&c))
    );
    assert_eq!(
        result.equations[0].formula,
        PbesExpression::and(
            &x1(&b),
            &PbesExpression::and(&x1(&c), &instantiation("X0", &[data(&b)]))
        )
    );
    assert_eq!(
        result.initial_state,
        PropositionalVariableInstantiation::new("X0", &[DataExpression::bool_literal(false)])
    );
}

/// `X0(h) = val(h(true))` for a function `h: Bool -> Bool`: `h` only occurs as the head of an
/// application, which is an occurrence, so it is used.
#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_applied_parameter_is_used() {
    let arrow = SortArrow::new(&[SortExpression::bool()], &SortExpression::bool());
    let h = DataVariable::with_sort("h", SortExpression::from(arrow).copy());
    let applied: DataExpression =
        DataApplication::with_args(&DataExpression::from(h.clone()), &[DataExpression::bool_literal(true)]).into();
    let input = pbes(
        vec![equation(
            FixpointSymbol::Nu,
            "X0",
            std::slice::from_ref(&h),
            applied.into(),
        )],
        &[DataFunctionSymbol::new("f").into()],
    );
    let (_, removed) = remove_unused(input);
    assert_eq!(removed, 0);
}

/// `glob a, b: Bool; X0(c) = (val(c) || true) && X0(c)` with `X0(a)`: `b` occurs nowhere and is
/// removed, `a` occurs in the initial instantiation, and instantiating it replaces it there. The
/// solution is true for every `a`.
#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_global_variables_are_removed_and_instantiated() {
    let (a, b, c) = (variable(0), variable(1), variable(2));
    let observed = DataExpression::or(&c.clone().into(), &DataExpression::bool_literal(true));
    let formula = PbesExpression::and(&observed.into(), &instantiation("X0", &[c.clone().into()]));
    let mut input = pbes(
        vec![equation(FixpointSymbol::Nu, "X0", std::slice::from_ref(&c), formula)],
        &[a.clone().into()],
    );
    input.global_variables = vec![a.clone(), b.clone()];
    let mut system = IndexedPbes::new(input).expect("The PBES is well formed");

    assert_eq!(remove_unused_global_variables(&mut system), [b]);
    let assignments = instantiate_global_variables(&mut system, |_| Some(DataExpression::bool_literal(false)))
        .expect("Bool has a value");
    assert_eq!(assignments.variables(), [a]);
    assert_eq!(assignments.values(), [DataExpression::bool_literal(false)]);
    let result = system.into_pbes();
    assert!(result.global_variables.is_empty());
    assert_eq!(
        result.initial_state,
        PropositionalVariableInstantiation::new("X0", &[DataExpression::bool_literal(false)])
    );
}

/// `X0(b) = (forall b. val(b)) && val(b)`, in which the two `val(b)` are one shared term: a
/// result of `f` is reused only for the same bound variables, so replacing the free `b` leaves
/// the bound one.
#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_map_data_distinguishes_bound_variables_of_shared_subformulas() {
    let b = variable(1);
    let observed = PbesExpression::from(DataExpression::from(b.clone()));
    let quantified = PbesExpression::forall(std::slice::from_ref(&b), &observed);
    let input = pbes(
        vec![equation(
            FixpointSymbol::Nu,
            "X0",
            std::slice::from_ref(&b),
            PbesExpression::and(&quantified, &observed),
        )],
        &[DataExpression::bool_literal(true)],
    );

    let mut system = IndexedPbes::new(input).expect("The PBES is well formed");
    system.map_data(EquationIndex::new(0), &mut |bound, expression| {
        if *expression == DataExpression::from(b.clone()) && !bound.contains(&b) {
            DataExpression::bool_literal(false)
        } else {
            expression.clone()
        }
    });

    assert_eq!(
        system.into_pbes().equations[0].formula,
        PbesExpression::and(&quantified, &DataExpression::bool_literal(false).into())
    );
}

/// Undeclared variables and wrong numbers of arguments are reported.
#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_ill_formed_pbes_is_rejected() {
    let a = variable(0);
    let declared = |formula: PbesExpression, initial: &[DataExpression]| {
        IndexedPbes::new(pbes(
            vec![equation(FixpointSymbol::Nu, "X0", std::slice::from_ref(&a), formula)],
            initial,
        ))
    };
    let t = DataExpression::bool_literal(true);
    assert!(declared(instantiation("X0", std::slice::from_ref(&t)), std::slice::from_ref(&t)).is_ok());
    assert!(declared(instantiation("Y", &[]), std::slice::from_ref(&t)).is_err());
    assert!(declared(instantiation("X0", &[]), std::slice::from_ref(&t)).is_err());
    assert!(declared(instantiation("X0", std::slice::from_ref(&t)), &[]).is_err());
}

/// The file at `path`, relative to the repository root.
fn repository(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..").join(path)
}

/// Runs the toolset's `tool` with `arguments`, and fails the test when it fails.
fn run(mcrl2: &Path, tool: &str, arguments: &[&Path]) {
    let status = traced_command(Command::new(mcrl2.join(tool)).args(arguments))
        .unwrap_or_else(|error| panic!("Failed to execute {tool}: {error}"));
    assert!(status.success(), "{tool} failed with status: {status}");
}

/// The solution of the PBES at `path` by `pbessolve`.
fn solve(mcrl2: &Path, path: &Path) -> String {
    let output = Command::new(mcrl2.join("pbessolve"))
        .arg(path)
        .output()
        .expect("Failed to execute pbessolve");
    assert!(output.status.success(), "pbessolve failed on {}", path.display());
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn read(path: &Path) -> Pbes {
    read_pbes(File::open(path).unwrap_or_else(|_| panic!("{} exists", path.display())))
        .unwrap_or_else(|error| panic!("Failed to read {}: {error}", path.display()))
}

/// The number of parameters of every equation of `pbes`, by name.
fn parameters(pbes: &Pbes) -> Vec<(String, usize)> {
    let mut parameters: Vec<(String, usize)> = pbes
        .equations
        .iter()
        .map(|equation| {
            (
                equation.variable.name().value().to_string(),
                equation.variable.parameters().iter().count(),
            )
        })
        .collect();
    parameters.sort();
    parameters
}

/// Writes `result` to `work` and checks that its solution is the one of `input`.
fn assert_same_solution(mcrl2: &Path, input: &Path, result: &Pbes, work: &Path, what: &str) {
    let path = work.join(format!("{what}.pbes"));
    write_pbes(result, File::create(&path).expect("Failed to create the output")).expect("Failed to write the PBES");
    assert_eq!(
        solve(mcrl2, input),
        solve(mcrl2, &path),
        "{what} changes the solution of {}",
        input.display()
    );
}

/// The total number of parameters of `pbes`.
fn total(pbes: &Pbes) -> usize {
    parameters(pbes).iter().map(|(_, count)| count).sum()
}

/// Compares both transformations on the PBES at `input` with the toolset. With `constants`, the
/// PBES has parameters that `pbesconstelm` removes, which is checked, so that the comparison is
/// not vacuous.
fn compare(mcrl2: &Path, input: &Path, work: &Path, constants: bool) {
    // Parameter elimination: the same parameters as pbesparelm.
    let reference_path = work.join("pbesparelm.pbes");
    run(mcrl2, "pbesparelm", &[input, &reference_path]);
    let mut system = IndexedPbes::new(read(input)).expect("The PBES is well formed");
    remove_unused_parameters(&mut system);
    let result = system.into_pbes();
    assert_eq!(
        parameters(&result),
        parameters(&read(&reference_path)),
        "merc and pbesparelm keep different parameters of {}",
        input.display()
    );
    assert_same_solution(mcrl2, input, &result, work, "parameter elimination");

    // Constant elimination: at most the parameters of pbesconstelm, in every equation.
    let reference_path = work.join("pbesconstelm.pbes");
    run(mcrl2, "pbesconstelm", &[input, &reference_path]);
    let pbes = read(input);
    let rewriter = InnermostRewriter::new(&RewriteSpecification::from_data_specification(&pbes.data_specification));
    let mut system = IndexedPbes::new(pbes).expect("The PBES is well formed");
    eliminate_constant_parameters(
        &mut system,
        &mut BoundRewriter::new(&rewriter, &mut rewriter.create_context()),
    );
    let result = system.into_pbes();
    let reference = read(&reference_path);
    if constants {
        assert!(
            total(&reference) < total(&read(input)),
            "pbesconstelm removes no parameters of {}",
            input.display()
        );
    }
    for ((name, kept), (other, theirs)) in parameters(&result).iter().zip(&parameters(&reference)) {
        assert_eq!(name, other, "the equations differ");
        assert!(
            kept <= theirs,
            "merc keeps {kept} parameters of {name} in {}, pbesconstelm {theirs}",
            input.display()
        );
    }
    assert_same_solution(mcrl2, input, &result, work, "constant elimination");
}

/// The PBESs of `examples/pbes` that `pbessolve` solves quickly. `pbesparelm` removes parameters
/// of all but `c` (a: 4 to 1, alloc3: 16 to 8, b: 4 to 1, dining8: 2 to 1).
#[test_case("a" ; "a")]
#[test_case("alloc3" ; "alloc3")]
#[test_case("b" ; "b")]
#[test_case("c" ; "c")]
#[test_case("dining8" ; "dining8")]
#[cfg_attr(miri, ignore)] // Runs the toolset.
fn test_mcrl2_parameter_transformations_on_examples(name: &str) {
    let Ok(mcrl2) = std::env::var("MCRL2_PATH") else {
        println!("Skipping test: MCRL2_PATH not set");
        return;
    };
    let mcrl2 = PathBuf::from(mcrl2);
    let work = temp_dir("test_pbes_parameters").expect("Failed to create a temporary directory");
    let input = work.path().join("input.pbes");
    run(
        &mcrl2,
        "txt2pbes",
        &[&repository(&format!("examples/pbes/{name}.text.pbes")), &input],
    );
    compare(&mcrl2, &input, work.path(), false);
}

/// The PBESs of `abp` with some of its formulas. `pbesparelm` removes 3 of the 11 parameters of
/// `nodeadlock`, and none of the others, which check that nothing is removed that is used.
#[test_case("nodeadlock" ; "nodeadlock")]
#[test_case("infinitely_often_lost" ; "infinitely_often_lost")]
#[test_case("no_duplication_of_messages" ; "no_duplication_of_messages")]
#[test_case("read_then_eventually_send_if_fair" ; "read_then_eventually_send_if_fair")]
#[cfg_attr(miri, ignore)] // Runs the toolset.
fn test_mcrl2_parameter_transformations_on_abp(formula: &str) {
    let Ok(mcrl2) = std::env::var("MCRL2_PATH") else {
        println!("Skipping test: MCRL2_PATH not set");
        return;
    };
    let mcrl2 = PathBuf::from(mcrl2);
    let work = temp_dir("test_pbes_parameters_abp").expect("Failed to create a temporary directory");
    let lps = work.path().join("abp.lps");
    let input = work.path().join("input.pbes");
    run(
        &mcrl2,
        "mcrl22lps",
        &[&repository("examples/mCRL2/academic/abp/abp.mcrl2"), &lps],
    );
    let formula = repository(&format!("examples/mCRL2/academic/abp/{formula}.mcf"));
    let status = traced_command(
        Command::new(mcrl2.join("lps2pbes"))
            .arg("-f")
            .arg(&formula)
            .arg(&lps)
            .arg(&input),
    )
    .expect("Failed to execute lps2pbes");
    assert!(status.success(), "lps2pbes failed with status: {status}");
    compare(&mcrl2, &input, work.path(), false);
}

/// The absence of deadlock for examples whose LPS, linearised without constant elimination
/// (`mcrl22lps --no-constelm`), has constant parameters, which the PBES inherits.
#[test_case("allow/allow" ; "allow")]
#[test_case("block/block" ; "block")]
#[test_case("dining/dining3" ; "dining3")]
#[cfg_attr(miri, ignore)] // Runs the toolset.
fn test_mcrl2_constant_elimination_on_pbes_with_constants(example: &str) {
    let Ok(mcrl2) = std::env::var("MCRL2_PATH") else {
        println!("Skipping test: MCRL2_PATH not set");
        return;
    };
    let mcrl2 = PathBuf::from(mcrl2);
    let work = temp_dir("test_pbes_constants").expect("Failed to create a temporary directory");
    let lps = work.path().join("model.lps");
    let formula = work.path().join("nodeadlock.mcf");
    let input = work.path().join("input.pbes");
    std::fs::write(&formula, "[true*]<true>true").expect("Failed to write the formula");
    let spec = repository(&format!("examples/mCRL2/academic/{example}.mcrl2"));
    let status = traced_command(
        Command::new(mcrl2.join("mcrl22lps"))
            .arg("--no-constelm")
            .arg(&spec)
            .arg(&lps),
    )
    .expect("Failed to execute mcrl22lps");
    assert!(status.success(), "mcrl22lps failed with status: {status}");
    let status = traced_command(
        Command::new(mcrl2.join("lps2pbes"))
            .arg("-f")
            .arg(&formula)
            .arg(&lps)
            .arg(&input),
    )
    .expect("Failed to execute lps2pbes");
    assert!(status.success(), "lps2pbes failed with status: {status}");
    compare(&mcrl2, &input, work.path(), true);
}
