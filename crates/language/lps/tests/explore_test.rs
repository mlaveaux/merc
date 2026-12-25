//! Explores linear processes without using the mCRL2 toolset.
//!
//! The tests on the examples of `examples/mCRL2` need the toolset to linearise them: they read
//! `MCRL2_PATH`, which should point at a directory containing `mcrl22lps` and `lps2lts`, and are
//! skipped when it is not set. The expected sizes are those that `lps2lts` finds.

use std::any::Any;
use std::fs::File;
use std::ops::ControlFlow;
use std::panic::AssertUnwindSafe;
use std::panic::catch_unwind;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;

use merc_aterm::ATermString;
use merc_data::BasicSort;
use merc_data::BinderType;
use merc_data::DataAbstraction;
use merc_data::DataApplication;
use merc_data::DataEquation;
use merc_data::DataExpression;
use merc_data::DataFunctionSymbol;
use merc_data::DataVariable;
use merc_data::Mcrl2DataSpecification;
use merc_data::SortArrow;
use merc_data::SortExpression;
use merc_explore::CachingStrategy;
use merc_explore::ExplorationStrategy;
use merc_explore::LPS;
use merc_explore::Summand;
use merc_io::temp_dir;
use merc_io::traced_command;
use merc_lowering::lower_data_specification;
use merc_lps::Action;
use merc_lps::ActionLabel;
use merc_lps::ActionSummand;
use merc_lps::AppliedLpsTransformation;
use merc_lps::CfgLinearProcessSpecification;
use merc_lps::DataRewriter;
use merc_lps::EXPLICIT_LPS_PREPROCESSING;
use merc_lps::ExplicitLinearProcessSpecification;
use merc_lps::InnerDataRewriter;
use merc_lps::LinearProcessSpecification;
use merc_lps::LpsMultiActionLabel;
use merc_lps::LpsTransformation;
use merc_lps::LpsWellTypedError;
use merc_lps::MultiAction;
use merc_lps::RewriterKind;
use merc_lps::TransformedLps;
use merc_lps::explore_lps_explicit;
use merc_lps::explore_lps_explicit_parallel;
use merc_lps::explore_lps_symbolic;
use merc_lps::read_lps;
use merc_lps::transformations::complete_data_specification;
use merc_lps::transformations::eliminate_constant_parameters;
use merc_lps::transformations::instantiate_global_variables;
use merc_lps::transformations::one_point_rule_rewrite;
use merc_lps::transformations::remove_unused_parameters;
use merc_lps::transformations::resolve_name_clashes;
use merc_lps::transformations::simplify;
use merc_lps::write_lps;
use merc_lts::LTS;
use merc_lts::LtsBuilderMem;
use merc_lts::MutexLtsBuilder;
use merc_lts::read_mcrl2_aut;
use merc_reduction::Equivalence;
use merc_reduction::compare_lts;
use merc_symbolic::LDD_CACHE_CAPACITY;
use merc_symbolic::LDD_NODE_CAPACITY;
use merc_symbolic::LddLenCache;
use merc_symbolic::ReachabilityOptions;
use merc_symbolic::SymbolicLpsOptions;
use merc_symbolic::ldd_len;
use merc_syntax::UntypedDataSpecification;
use merc_typecheck::DataSpecification;
use merc_utilities::MercError;
use merc_utilities::Timing;
use merc_utilities::random_test;
use rand::Rng;
use rand::RngExt;
use rand::seq::SliceRandom;
use test_case::test_case;

/// An example of `examples/mCRL2`, linearised by `mcrl22lps`.
struct Mcrl2Example {
    tools: PathBuf,
    lps_path: PathBuf,
    lps: LinearProcessSpecification,
    // Keeps the linearised example until the test is done.
    _directory: tempfile::TempDir,
}

impl Mcrl2Example {
    /// Linearises `example`, a path relative to `examples/mCRL2`, or returns `None` when
    /// `MCRL2_PATH` is not set.
    fn linearise(example: &str) -> Option<Self> {
        let Some(tools) = std::env::var_os("MCRL2_PATH") else {
            println!("Skipping test: MCRL2_PATH not set");
            return None;
        };
        let tools = PathBuf::from(tools);

        let source = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../examples/mCRL2")
            .join(example);
        let directory = temp_dir("merc_lps_explore_test").unwrap();
        let lps_path = directory.path().join("example.lps");
        run(&tools.join("mcrl22lps"), &[&source, &lps_path]);

        let lps = read_lps(File::open(&lps_path).unwrap()).unwrap();
        Some(Mcrl2Example {
            tools,
            lps_path,
            lps,
            _directory: directory,
        })
    }

    /// The number of states and transitions that `lps2lts` finds.
    fn lps2lts(&self) -> (usize, usize) {
        let aut_path = self.lps_path.with_extension("aut");
        run(&self.tools.join("lps2lts"), &[&self.lps_path, &aut_path]);
        let lts = read_mcrl2_aut(File::open(&aut_path).unwrap()).unwrap();
        (lts.num_of_states(), lts.num_of_transitions())
    }

    /// The example with its global variables instantiated.
    fn instantiated(&self) -> LinearProcessSpecification {
        instantiate_global_variables(self.lps.clone()).unwrap().0
    }
}

/// A rewriter of the default kind for the data expressions of `lps`, which explorers can share.
fn inner_rewriter(lps: &LinearProcessSpecification) -> InnerDataRewriter {
    InnerDataRewriter::new(RewriterKind::default(), &lps.data_specification).unwrap()
}

/// Returns `lps` with its data specification completed, as a reader does.
fn complete(mut lps: LinearProcessSpecification) -> LinearProcessSpecification {
    lps.data_specification = complete_data_specification(&lps).unwrap();
    lps
}

/// As [inner_rewriter], for a single thread.
fn rewriter(lps: &LinearProcessSpecification) -> DataRewriter {
    inner_rewriter(lps).into()
}

/// Applies `transformations` to `lps`, with a rewriter for it.
fn transform(
    lps: &LinearProcessSpecification,
    transformations: &[LpsTransformation],
) -> Result<TransformedLps, MercError> {
    TransformedLps::new(lps, &inner_rewriter(lps), transformations)
}

/// Runs `tool` with the given arguments, and fails when it does not succeed.
fn run(tool: &Path, arguments: &[&Path]) {
    let status = traced_command(Command::new(tool).args(arguments))
        .unwrap_or_else(|error| panic!("Failed to execute {}: {error}", tool.display()));
    assert!(status.success(), "{} failed with status: {status}", tool.display());
}

/// The message of a caught panic.
fn panic_message(payload: Box<dyn Any + Send>) -> String {
    match payload.downcast::<String>() {
        Ok(message) => *message,
        Err(payload) => payload
            .downcast_ref::<&str>()
            .map_or_else(String::new, |message| message.to_string()),
    }
}

fn builder() -> LtsBuilderMem<LpsMultiActionLabel> {
    LtsBuilderMem::new(Vec::new(), Vec::new())
}

#[test_case("academic/abp/abp.mcrl2" ; "alternating bit protocol")]
#[test_case("academic/mutex_models/Petersons/Petersons_spec.mcrl2" ; "numbers on left hand sides")]
#[test_case("academic/mutex_models/Mutex-naive/Mutex-naive_spec.mcrl2" ; "naive mutex")]
#[test_case("academic/mutex_models/Improved-mutex-naive/Improved-mutex-naive_spec.mcrl2" ; "improved naive mutex")]
#[test_case("academic/dining/dining3_seq.mcrl2" ; "dining philosophers")]
#[test_case("academic/hopcroft/hopcroft.mcrl2" ; "hopcroft")]
#[test_case("academic/scheduler/scheduler.mcrl2" ; "scheduler")]
#[test_case("academic/tree/tree.mcrl2" ; "tree")]
#[test_case("academic/producer_consumer/producer_consumer.mcrl2" ; "producer consumer")]
#[test_case("language/divide2_10.mcrl2" ; "divide")]
#[test_case("language/delta.mcrl2" ; "deadlock")]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_mcrl2_explore_explicit(example: &str) {
    let Some(example) = Mcrl2Example::linearise(example) else {
        return;
    };
    let expected = example.lps2lts();

    let lps = example.instantiated();
    let rewriter = inner_rewriter(&lps);

    for (caching, control_flow) in [
        (CachingStrategy::None, false),
        (CachingStrategy::None, true),
        (CachingStrategy::Local, false),
    ] {
        let lts = explore_lps_explicit(
            &mut builder(),
            &lps,
            &rewriter,
            EXPLICIT_LPS_PREPROCESSING,
            caching,
            ExplorationStrategy::Dfs,
            control_flow,
            &Timing::new(),
        )
        .unwrap();

        assert_eq!(
            (lts.num_of_states(), lts.num_of_transitions()),
            expected,
            "{caching:?}, control flow {control_flow}"
        );
    }
}

#[test_case("academic/abp/abp.mcrl2" ; "alternating bit protocol")]
#[test_case("academic/dining/dining3_seq.mcrl2" ; "dining philosophers")]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_mcrl2_explore_parallel(example: &str) {
    let Some(example) = Mcrl2Example::linearise(example) else {
        return;
    };
    let (_, transitions) = example.lps2lts();

    let lps = example.instantiated();

    // The state indices of a parallel exploration are sparse, so only the transitions are counted.
    let lts = explore_lps_explicit_parallel(
        &mut MutexLtsBuilder::new(builder()),
        &lps,
        &inner_rewriter(&lps),
        EXPLICIT_LPS_PREPROCESSING,
        CachingStrategy::None,
        2,
        false,
        false,
        &Timing::new(),
    )
    .unwrap();

    assert_eq!(lts.num_of_transitions(), transitions);
}

#[test_case("academic/abp/abp.mcrl2" ; "alternating bit protocol")]
#[test_case("academic/dining/dining3_seq.mcrl2" ; "dining philosophers")]
#[cfg_attr(miri, ignore)] // oxidd does not work with miri.
fn test_mcrl2_explore_symbolic(example: &str) {
    let Some(example) = Mcrl2Example::linearise(example) else {
        return;
    };
    let (states, _) = example.lps2lts();

    let lps = example.instantiated();
    let storage = oxidd::ldd::new_manager(LDD_NODE_CAPACITY, LDD_CACHE_CAPACITY, 1);
    let result = explore_lps_symbolic(
        &storage,
        &lps,
        &inner_rewriter(&lps),
        EXPLICIT_LPS_PREPROCESSING,
        &SymbolicLpsOptions::default(),
        &ReachabilityOptions::default(),
        &Timing::new(),
        |_, _| ControlFlow::Continue(()),
    )
    .unwrap();

    assert_eq!(
        ldd_len(&result.states, &mut LddLenCache::new()).exact(),
        Some(states as _)
    );
}

/// An example that can be explored without preparing it, and whose constants can be put back.
#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_mcrl2_transformed_lps_has_the_same_state_space() {
    let Some(example) = Mcrl2Example::linearise("academic/abp/abp.mcrl2") else {
        return;
    };
    let expected = example.lps2lts();
    let lps = example.instantiated();

    let transformed = transform(&lps, EXPLICIT_LPS_PREPROCESSING).unwrap();
    assert!(!transformed.sigma().is_empty());
    let plain = transformed.to_lps();
    plain.check_well_typed().unwrap();

    for control_flow in [false, true] {
        assert_eq!(explore(&lps, &[], control_flow).unwrap(), expected);
        assert_eq!(explore(&plain, &[], control_flow).unwrap(), expected);
        // Preparing an LPS that was already prepared keeps the state space as well.
        assert_eq!(
            explore(&plain, EXPLICIT_LPS_PREPROCESSING, control_flow).unwrap(),
            expected
        );
    }
}

/// A variable that is already called like the first constant must not be captured by it.
#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_mcrl2_replaced_constants_do_not_clash() {
    let Some(example) = Mcrl2Example::linearise("academic/abp/abp.mcrl2") else {
        return;
    };

    let mut lps = example.instantiated();
    let parameter = DataVariable::with_sort("@rewr_var0", lps.process_parameters[0].sort());
    lps.process_parameters.push(parameter.clone());
    lps.initial_state.push(lps.initial_state[0].clone());
    for summand in &mut lps.action_summands {
        summand.next_state.push(None);
    }

    let lps = transform(&lps, EXPLICIT_LPS_PREPROCESSING).unwrap();
    let constants = lps.sigma();
    assert!(!constants.is_empty());
    assert!(
        constants
            .variables()
            .iter()
            .all(|variable| variable.name() != "@rewr_var0"),
        "a constant reuses the name of a process parameter"
    );
}

#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri.
#[cfg_attr(not(debug_assertions), ignore)] // The shape of the LPS is only checked in debug builds.
fn test_mcrl2_one_point_rule_requires_instantiated_global_variables() {
    let Some(example) = Mcrl2Example::linearise("academic/abp/abp.mcrl2") else {
        return;
    };

    let lps = example.lps;
    let mut rewriter = rewriter(&lps);
    let payload = catch_unwind(AssertUnwindSafe(|| one_point_rule_rewrite(lps, &mut rewriter)))
        .err()
        .expect("the one point rule should check that there are no global variables");
    assert!(panic_message(payload).contains("requires the global variables to be instantiated"));
}

#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_mcrl2_global_variables_must_be_instantiated() {
    let Some(example) = Mcrl2Example::linearise("academic/abp/abp.mcrl2") else {
        return;
    };

    assert!(!example.lps.global_variables.is_empty());
    let error = explore(&example.lps, &[], false).expect_err("global variables have no value");
    assert!(error.to_string().contains("global variables"), "{error}");
    for transformations in [
        EXPLICIT_LPS_PREPROCESSING,
        &[LpsTransformation::InstantiateGlobalVariables],
    ] {
        assert_eq!(
            explore(&example.lps, transformations, false).unwrap(),
            example.lps2lts()
        );
    }
}

/// Explores `lps` after applying `transformations`, returning the number of states and transitions.
fn explore(
    lps: &LinearProcessSpecification,
    transformations: &[LpsTransformation],
    control_flow: bool,
) -> Result<(usize, usize), MercError> {
    let lts = explore_lps_explicit(
        &mut builder(),
        lps,
        &inner_rewriter(lps),
        transformations,
        CachingStrategy::None,
        ExplorationStrategy::Dfs,
        control_flow,
        &Timing::new(),
    )?;
    Ok((lts.num_of_states(), lts.num_of_transitions()))
}

/// The LPS `act a; proc P(parameter) = summand; init P(initial);` over `data_specification`, which
/// is completed.
fn single_summand(
    data_specification: Mcrl2DataSpecification,
    parameter: DataVariable,
    summand: (Vec<DataVariable>, DataExpression, Option<DataExpression>),
    initial: DataExpression,
) -> LinearProcessSpecification {
    let label = ActionLabel::new(ATermString::new("a"), Vec::new());
    let (summation_variables, condition, value) = summand;
    complete(LinearProcessSpecification {
        data_specification,
        action_labels: vec![label.clone()],
        global_variables: Vec::new(),
        process_parameters: vec![parameter],
        action_summands: vec![ActionSummand::new(
            summation_variables,
            condition,
            MultiAction::untimed(vec![Action::new(label, Vec::new())]),
            vec![value],
        )],
        deadlock_summands: Vec::new(),
        initial_state: vec![initial],
    })
}

/// `proc P(d: Bool) = sum d: Bool. d -> a . P(d = d); init P(false);`, where the summation variable
/// is the same term as the parameter and hence shadows it. Without preprocessing nothing renames it.
#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_summation_variable_shadows_parameter() {
    let d = DataVariable::with_sort("d", SortExpression::bool().copy());
    let value = DataExpression::from(d.clone());
    let lps = single_summand(
        Mcrl2DataSpecification::default(),
        d.clone(),
        (vec![d], value.clone(), Some(value)),
        DataExpression::bool_literal(false),
    );

    for control_flow in [false, true] {
        assert_eq!(explore(&lps, &[], control_flow).unwrap(), (2, 2));
    }
}

/// `proc P(d: D) = sum d: D. (d == c1) -> a . P(d = d); init P(c2);`, where `D` has the elements `c1`
/// and `c2`: the one-point rule eliminates the summation variable `d`, and not the parameter that it
/// shadows.
#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_one_point_rule_on_a_shadowing_variable() {
    let basic = BasicSort::new("D");
    let sort: SortExpression = basic.clone().into();
    let constructors = ["c1", "c2"].map(|name| DataFunctionSymbol::with_sort(name, sort.copy()));
    let [c1, c2] = constructors.clone().map(DataExpression::from);
    let different = |left: &DataExpression, right: &DataExpression| {
        DataEquation::new(
            &[],
            None,
            DataExpression::equal(&sort, left, right),
            DataExpression::bool_literal(false),
        )
    };
    let data_specification = Mcrl2DataSpecification::new(
        vec![basic],
        Vec::new(),
        constructors.to_vec(),
        Vec::new(),
        vec![different(&c1, &c2), different(&c2, &c1)],
    );

    let d = DataVariable::with_sort("d", sort.copy());
    let value = DataExpression::from(d.clone());
    let lps = single_summand(
        data_specification,
        d.clone(),
        (vec![d], DataExpression::equal(&sort, &value, &c1), Some(value)),
        c2,
    );

    let (eliminated, _) = one_point_rule_rewrite(lps.clone(), &mut rewriter(&lps));
    assert!(eliminated.action_summands[0].summation_variables.is_empty());
    assert_eq!(eliminated.action_summands[0].next_state, [Some(c1)]);
    assert_eq!(explore(&eliminated, &[], false).unwrap(), (2, 2));

    for transformations in [&[], EXPLICIT_LPS_PREPROCESSING] {
        assert_eq!(explore(&lps, transformations, false).unwrap(), (2, 2));
    }
}

/// `proc P(p: Bool) = (p == !true && exists x: Bool. x == p) -> a . P();`: the constant `!true` is put
/// back next to a binder whose body has a free variable.
#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_constants_are_put_back_next_to_a_binder() {
    let boolean = SortExpression::bool();
    let [p, x] = ["p", "x"].map(|name| DataVariable::with_sort(name, boolean.copy()));
    let body = DataExpression::equal(&boolean, &x.clone().into(), &p.clone().into());
    let exists: DataExpression = DataAbstraction::new(BinderType::Exists, &[x], body).into();
    let constant = DataExpression::negation(&DataExpression::bool_literal(true));
    let condition = |constant: &DataExpression| {
        DataExpression::and(&DataExpression::equal(&boolean, &p.clone().into(), constant), &exists)
    };
    let lps = single_summand(
        Mcrl2DataSpecification::default(),
        p.clone(),
        (Vec::new(), condition(&constant), None),
        DataExpression::bool_literal(false),
    );

    let transformed = transform(&lps, EXPLICIT_LPS_PREPROCESSING).unwrap();
    assert_eq!(transformed.sigma().values(), [DataExpression::bool_literal(false)]);
    assert_eq!(
        transformed.to_lps().action_summands[0].condition,
        condition(&DataExpression::bool_literal(false))
    );
}

/// `proc P(p: Bool) = sum x: D, b: Bool. a(x, b) . P();`, where `D` has three elements: the order in
/// which the summand lists its variables does not influence the order of its transitions.
#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_order_of_summation_variables_does_not_matter() {
    let basic = BasicSort::new("D");
    let sort: SortExpression = basic.clone().into();
    let data_specification = Mcrl2DataSpecification::new(
        vec![basic],
        Vec::new(),
        ["d1", "d2", "d3"]
            .map(|name| DataFunctionSymbol::with_sort(name, sort.copy()))
            .to_vec(),
        Vec::new(),
        Vec::new(),
    );
    let x = DataVariable::with_sort("x", sort.copy());
    let b = DataVariable::with_sort("b", SortExpression::bool().copy());
    let label = ActionLabel::new(ATermString::new("a"), vec![sort, SortExpression::bool()]);

    let labels = |variables: Vec<DataVariable>| {
        let mut lps = single_summand(
            data_specification.clone(),
            DataVariable::with_sort("p", SortExpression::bool().copy()),
            (variables, DataExpression::bool_literal(true), None),
            DataExpression::bool_literal(false),
        );
        lps.action_labels = vec![label.clone()];
        lps.action_summands[0].action = MultiAction::untimed(vec![Action::new(
            label.clone(),
            vec![x.clone().into(), b.clone().into()],
        )]);

        let rewriter = inner_rewriter(&lps);
        let lps = ExplicitLinearProcessSpecification::new(&lps, &rewriter, EXPLICIT_LPS_PREPROCESSING).unwrap();
        let mut context = lps.create_context();
        let mut labels = Vec::new();
        lps.summands()[0]
            .enumerate(&mut context, &lps.initial_state(), |label, _| {
                labels.push(label.to_string());
                Ok(())
            })
            .unwrap();
        labels
    };

    let listed = labels(vec![x.clone(), b.clone()]);
    assert_eq!(listed.len(), 6);
    assert_eq!(listed, labels(vec![b.clone(), x.clone()]));
}

/// `glob d, p, g: Bool; proc P(p: Bool) = sum d: Bool. d -> a . P(p = p); init P(g);`, in which the
/// summation variable `d` and the parameter `p` shadow the global variables of the same name, so
/// only `g` in the initial state is instantiated.
#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_instantiating_global_variables_preserves_bound_variables() {
    let bool_sort = SortExpression::bool();
    let variable = |name: &str| DataVariable::with_sort(name, bool_sort.copy());
    let (d, p, g) = (variable("d"), variable("p"), variable("g"));
    let mut lps = single_summand(
        Mcrl2DataSpecification::default(),
        p.clone(),
        (vec![d.clone()], d.clone().into(), Some(p.clone().into())),
        g.clone().into(),
    );
    lps.global_variables = vec![d.clone(), p.clone(), g];
    let summand = lps.action_summands[0].clone();

    let (instantiated, assignments) = instantiate_global_variables(lps).unwrap();
    assert!(instantiated.global_variables.is_empty());
    assert_eq!(instantiated.action_summands[0], summand);
    assert_eq!(instantiated.initial_state, vec![assignments.values()[2].clone()]);
    assert_eq!(explore(&instantiated, &[], false).unwrap(), (1, 1));
}

/// `glob g: Bool; proc P(d: Bool) = sum d: Bool. (exists x: Bool. x == d && x == g) -> a . P(d = d);
/// init P(g);`, where both instantiating `g` and renaming the summation variable `d` substitute below the
/// quantifier. Its variable `x` has a name that the renamed `d` could get. The condition is `d == g`.
#[test_case("x" ; "other name")]
#[test_case("d_0" ; "name of a renamed variable")]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_substitution_below_a_quantifier(bound: &str) {
    let bool_sort = SortExpression::bool();
    let variable = |name: &str| DataVariable::with_sort(name, bool_sort.copy());
    let (d, g, x) = (variable("d"), variable("g"), variable(bound));
    let equal = |lhs: &DataVariable, rhs: &DataVariable| {
        DataExpression::equal(&bool_sort, &lhs.clone().into(), &rhs.clone().into())
    };
    let body = DataExpression::and(&equal(&x, &d), &equal(&x, &g));
    let mut lps = single_summand(
        Mcrl2DataSpecification::default(),
        d.clone(),
        (
            vec![d.clone()],
            DataAbstraction::new(BinderType::Exists, &[x], body).into(),
            Some(d.into()),
        ),
        g.clone().into(),
    );
    lps.global_variables = vec![g];

    let (instantiated, _) = instantiate_global_variables(lps).unwrap();
    let (resolved, _) = resolve_name_clashes(instantiated.clone());
    assert!(!resolved.has_name_clashes());
    for lps in [instantiated, resolved] {
        assert_eq!(explore(&lps, &[], false).unwrap(), (1, 1));
        assert_eq!(explore(&lps, EXPLICIT_LPS_PREPROCESSING, true).unwrap(), (1, 1));
    }
}

/// In `t(n+1) = f(t(n), t(n))` over `t(0) = f(p, g(c))` only `g(c)` is a closed application, and
/// there are `n + 2` distinct open applications but `2^(n+1)` in the tree the term unfolds to.
#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_replacing_constants_keeps_shared_terms_shared() {
    let basic = BasicSort::new("D");
    let sort: SortExpression = basic.clone().into();
    let c = DataFunctionSymbol::with_sort("c", sort.copy());
    let g_sort: SortExpression = SortArrow::new(std::slice::from_ref(&sort), &sort).into();
    let f_sort: SortExpression = SortArrow::new(&[sort.clone(), sort.clone()], &sort).into();
    let g = DataFunctionSymbol::with_sort("g", g_sort.copy());
    let f = DataFunctionSymbol::with_sort("f", f_sort.copy());
    let p = DataVariable::with_sort("p", sort.copy());

    let depth = 64;
    let closed: DataExpression = DataApplication::with_args(&g, &[DataExpression::from(c.clone())]).into();
    let term = |leaf: DataExpression| {
        let mut t: DataExpression = DataApplication::with_args(&f, &[p.clone().into(), leaf]).into();
        for _ in 0..depth {
            t = DataApplication::with_args(&f, &[t.clone(), t]).into();
        }
        t
    };

    let lps = single_summand(
        Mcrl2DataSpecification::new(
            vec![basic],
            Vec::new(),
            vec![c.clone()],
            vec![f.clone(), g.clone()],
            Vec::new(),
        ),
        p.clone(),
        (
            Vec::new(),
            DataExpression::bool_literal(true),
            Some(term(closed.clone())),
        ),
        c.into(),
    );
    let original = lps.action_summands[0].clone();
    let lps = transform(&lps, EXPLICIT_LPS_PREPROCESSING).unwrap();

    let assignments = lps.sigma();
    assert_eq!(assignments.len(), 1);
    assert_eq!(assignments.values()[0], closed);
    assert_eq!(
        lps.lps().action_summands[0].next_state[0],
        Some(term(assignments.variables()[0].clone().into()))
    );
    assert_eq!(lps.to_lps().action_summands[0], original);
}

/// `proc P(d: Bool) = sum d: Bool. d -> a . P(); init P(false);`, in which the unassigned parameter
/// keeps its value although a summation variable has the same name.
#[test_case(&[] ; "as given")]
#[test_case(EXPLICIT_LPS_PREPROCESSING ; "prepared")]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_unassigned_parameter_is_not_captured_by_a_summation_variable(transformations: &[LpsTransformation]) {
    let d = DataVariable::with_sort("d", SortExpression::bool().copy());
    let lps = single_summand(
        Mcrl2DataSpecification::default(),
        d.clone(),
        (vec![d.clone()], d.into(), None),
        DataExpression::bool_literal(false),
    );

    let mut bytes = Vec::new();
    write_lps(&lps, &mut bytes).unwrap();
    let lps = read_lps(&bytes[..]).unwrap();
    assert_eq!(explore(&lps, transformations, false).unwrap(), (1, 1));
}

/// `proc P(d: Bool) = sum d: Bool. (d == true) -> a . P(d = false); init P(false);`, in which the
/// equality is about the summation variable, not about the parameter.
#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_control_flow_pruning_respects_shadowing() {
    let d = DataVariable::with_sort("d", SortExpression::bool().copy());
    let condition = DataExpression::equal(
        &SortExpression::bool(),
        &d.clone().into(),
        &DataExpression::bool_literal(true),
    );
    let lps = single_summand(
        Mcrl2DataSpecification::default(),
        d.clone(),
        (vec![d], condition, Some(DataExpression::bool_literal(false))),
        DataExpression::bool_literal(false),
    );
    assert!(lps.has_name_clashes());
    let (resolved, _) = resolve_name_clashes(lps.clone());
    assert!(!resolved.has_name_clashes());

    for control_flow in [false, true] {
        assert_eq!(explore(&lps, &[], control_flow).unwrap(), (1, 1));
    }
}

/// `sort D; map a, b: D; proc P(d: D) = (d == a) -> a . P(d = a); init P(b);`, with the equations
/// `a == b = true; b == a = true;` when `equality` holds.
fn lps_over_two_constants(equality: bool) -> LinearProcessSpecification {
    let basic = BasicSort::new("D");
    let sort: SortExpression = basic.clone().into();
    let a = DataFunctionSymbol::with_sort("a", sort.copy());
    let b = DataFunctionSymbol::with_sort("b", sort.copy());
    let (a_value, b_value): (DataExpression, DataExpression) = (a.clone().into(), b.clone().into());
    let equations = if equality {
        vec![
            DataEquation::new(
                &[],
                None,
                DataExpression::equal(&sort, &a_value, &b_value),
                DataExpression::bool_literal(true),
            ),
            DataEquation::new(
                &[],
                None,
                DataExpression::equal(&sort, &b_value, &a_value),
                DataExpression::bool_literal(true),
            ),
        ]
    } else {
        Vec::new()
    };

    let d = DataVariable::with_sort("d", sort.copy());
    single_summand(
        Mcrl2DataSpecification::new(vec![basic], Vec::new(), Vec::new(), vec![a, b], equations),
        d.clone(),
        (
            Vec::new(),
            DataExpression::equal(&sort, &d.into(), &a_value),
            Some(a_value.clone()),
        ),
        b_value,
    )
}

/// With the equations `a == b = true; b == a = true;`, `==` is coarser than syntactic equality: `a`
/// and `b` are the same location of the control flow parameter `d`.
#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_control_flow_pruning_respects_user_defined_equality() {
    let lps = lps_over_two_constants(true);
    let rewriter = inner_rewriter(&lps);
    let cfg = CfgLinearProcessSpecification::new(&lps, &rewriter, &[]).unwrap();
    assert_eq!(cfg.control_flow_parameters(), [0]);

    for control_flow in [false, true] {
        assert_eq!(explore(&lps, &[], control_flow).unwrap(), (2, 2));
    }
}

/// Without equations, `a == b` does not rewrite to `true` or `false`, so the locations of `d` are
/// unknown and `d` is not a control flow parameter.
#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_undecided_locations_are_not_control_flow() {
    let lps = lps_over_two_constants(false);
    let rewriter = inner_rewriter(&lps);
    let cfg = CfgLinearProcessSpecification::new(&lps, &rewriter, &[]).unwrap();
    assert!(cfg.control_flow_parameters().is_empty());
}

/// The Boolean variables `a`, `b` and `c` of the generated LPSs, which are both process parameters
/// and summation variables, so that a summation variable can shadow a parameter.
fn bool_variables() -> [DataVariable; 3] {
    ["a", "b", "c"].map(|name| DataVariable::with_sort(name, SortExpression::bool().copy()))
}

/// Every variable of [bool_variables] with the given probability.
fn random_variables<R: Rng>(rng: &mut R, probability: f64) -> Vec<DataVariable> {
    bool_variables()
        .into_iter()
        .filter(|_| rng.random_bool(probability))
        .collect()
}

/// A random Boolean data expression over the variables in `scope`.
fn random_data<R: Rng>(rng: &mut R, scope: &[DataVariable]) -> DataExpression {
    let atom = |rng: &mut R| -> DataExpression {
        if scope.is_empty() || rng.random_bool(0.3) {
            DataExpression::bool_literal(rng.random_bool(0.5))
        } else {
            scope[rng.random_range(0..scope.len())].clone().into()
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

/// A random LPS over Boolean parameters, with actions `a(Bool)` and `b`. The next values are
/// often constants or keep the parameter, so that parameters are constant or only feed
/// themselves.
fn random_bool_lps<R: Rng>(rng: &mut R) -> LinearProcessSpecification {
    let a = ActionLabel::new(ATermString::new("a"), vec![SortExpression::bool()]);
    let b = ActionLabel::new(ATermString::new("b"), Vec::new());
    let parameters = random_variables(rng, 0.7);

    let action_summands = (0..rng.random_range(1..=3))
        .map(|_| {
            let summation = random_variables(rng, 0.25);
            let mut scope = parameters.clone();
            scope.extend(summation.iter().cloned());
            let condition = random_data(rng, &scope);
            let action = if rng.random_bool(0.5) {
                Action::new(a.clone(), vec![random_data(rng, &scope)])
            } else {
                Action::new(b.clone(), Vec::new())
            };
            let next_state = parameters
                .iter()
                .map(|parameter| match rng.random_range(0..5) {
                    0 => None,
                    1 => Some(DataExpression::bool_literal(rng.random_bool(0.8))),
                    2 => Some(parameter.clone().into()),
                    _ => Some(random_data(rng, &scope)),
                })
                .collect();
            ActionSummand::new(summation, condition, MultiAction::untimed(vec![action]), next_state)
        })
        .collect();

    complete(LinearProcessSpecification {
        data_specification: Mcrl2DataSpecification::default(),
        action_labels: vec![a, b],
        global_variables: Vec::new(),
        action_summands,
        deadlock_summands: Vec::new(),
        initial_state: parameters
            .iter()
            .map(|_| DataExpression::bool_literal(rng.random_bool(0.5)))
            .collect(),
        process_parameters: parameters,
    })
}

/// A transformation that maps an LPS to a strongly bisimilar LPS.
type Transformation = (
    &'static str,
    fn(LinearProcessSpecification) -> LinearProcessSpecification,
);

/// The transformations of an LPS without global variables.
const TRANSFORMATIONS: [Transformation; 6] = [
    ("simplify", simplify),
    ("eliminate_constant_parameters", |lps| {
        let mut rewriter = rewriter(&lps);
        eliminate_constant_parameters(lps, &mut rewriter).0
    }),
    ("remove_unused_parameters", |lps| remove_unused_parameters(lps).0),
    ("resolve_name_clashes", |lps| resolve_name_clashes(lps).0),
    ("one_point_rule_rewrite", |lps| {
        let mut rewriter = rewriter(&lps);
        one_point_rule_rewrite(lps, &mut rewriter).0
    }),
    ("prepare", |lps| {
        transform(&lps, EXPLICIT_LPS_PREPROCESSING).unwrap().to_lps()
    }),
];

/// The transformations, in a random order and combination, give an LPS that is strongly bisimilar to
/// the input, also when summation variables shadow parameters, and the explorer finds the same
/// behaviour when it applies the usual or random transformations itself. An unused global variable is added at random, which
/// [simplify] removes so that the result can be explored.
#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_random_transformations_preserve_strong_bisimilarity() {
    // Every exploration builds a rewriter for the completed data specification, which takes
    // seconds in a debug build.
    let iterations = if cfg!(debug_assertions) { 3 } else { 50 };
    random_test(iterations, |rng| {
        let input = random_bool_lps(rng);

        let mut transformations = TRANSFORMATIONS.to_vec();
        transformations.shuffle(rng);
        transformations.truncate(rng.random_range(1..=3));
        let mut result = input.clone();
        if rng.random_bool(0.3) {
            result.global_variables = vec![DataVariable::with_sort("g", SortExpression::bool().copy())];
            result = simplify(result);
        }
        for (_, transformation) in &transformations {
            result = transformation(result);
        }
        let names: Vec<&str> = transformations.iter().map(|(name, _)| *name).collect();

        let explore = |lps: &LinearProcessSpecification, transformations: &[LpsTransformation]| {
            explore_lps_explicit(
                &mut builder(),
                lps,
                &inner_rewriter(lps),
                transformations,
                CachingStrategy::None,
                ExplorationStrategy::Dfs,
                false,
                &Timing::new(),
            )
            .unwrap()
        };
        let expected = explore(&input, &[]);
        for prepare in [EXPLICIT_LPS_PREPROCESSING, &random_preprocessing(rng)] {
            let (bisimilar, _) = compare_lts(
                Equivalence::StrongBisim,
                expected.clone(),
                explore(&result, prepare),
                false,
                false,
                &Timing::new(),
            );
            assert!(
                bisimilar,
                "{names:?} with {prepare:?} gives an LPS that is not strongly bisimilar to\n{input}\nresult\n{result}"
            );
        }
    });
}

/// Some transformations in a random order, possibly followed by replacing the constants.
fn random_preprocessing<R: Rng>(rng: &mut R) -> Vec<LpsTransformation> {
    let mut result = vec![
        LpsTransformation::InstantiateGlobalVariables,
        LpsTransformation::OnePointRuleRewrite,
        LpsTransformation::Simplify,
        LpsTransformation::EliminateConstantParameters,
        LpsTransformation::RemoveUnusedParameters,
        LpsTransformation::OrderSummandVariables,
    ];
    result.shuffle(rng);
    result.truncate(rng.random_range(0..=result.len()));
    if rng.random() {
        result.push(LpsTransformation::ReplaceConstantsByVariables);
    }
    result
}

/// `glob g: Bool; proc P(p, q, r: Bool) = sum p: Bool, s: Bool. (s == r) -> a . P(r = !s);` with
/// `init P(g, true, false)`, of which every transformation records what it did.
#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_transformations_are_recorded() {
    let boolean = SortExpression::bool();
    let [g, p, q, r, s] = ["g", "p", "q", "r", "s"].map(|name| DataVariable::with_sort(name, boolean.copy()));
    let literal = DataExpression::bool_literal;
    let mut lps = single_summand(
        Mcrl2DataSpecification::default(),
        p.clone(),
        (
            vec![p.clone(), s.clone()],
            DataExpression::equal(&boolean, &s.clone().into(), &r.clone().into()),
            None,
        ),
        g.clone().into(),
    );
    lps.global_variables = vec![g.clone()];
    lps.process_parameters.extend([q.clone(), r.clone()]);
    lps.initial_state.extend([literal(true), literal(false)]);
    lps.action_summands[0]
        .next_state
        .extend([None, Some(DataExpression::negation(&s.clone().into()))]);

    let list = [
        LpsTransformation::InstantiateGlobalVariables,
        LpsTransformation::OnePointRuleRewrite,
        LpsTransformation::Simplify,
        LpsTransformation::EliminateConstantParameters,
        LpsTransformation::RemoveUnusedParameters,
        LpsTransformation::OrderSummandVariables,
        LpsTransformation::ReplaceConstantsByVariables,
    ];
    let transformed = transform(&lps, &list).unwrap();
    let applied = transformed.transformations();
    assert_eq!(applied.iter().map(|applied| applied.kind()).collect::<Vec<_>>(), list);

    assert_eq!(transformed.renamings().len(), 1);
    assert_eq!(transformed.renamings()[0].len(), 1);
    assert_eq!(transformed.renamings()[0][0].1, p);

    let AppliedLpsTransformation::InstantiateGlobalVariables { assignments } = &applied[0] else {
        panic!("the global variables are instantiated first");
    };
    assert_eq!(assignments.variables(), [g]);
    let AppliedLpsTransformation::OnePointRuleRewrite(eliminations) = &applied[1] else {
        panic!("the one-point rule is applied second");
    };
    assert_eq!(eliminations.summand_origin, [0]);
    assert_eq!(eliminations.eliminated[0].variables(), [s]);
    assert_eq!(eliminations.eliminated[0].values(), [DataExpression::from(r.clone())]);
    let AppliedLpsTransformation::EliminateConstantParameters { assignments } = &applied[3] else {
        panic!("the constant parameters are eliminated fourth");
    };
    assert_eq!(assignments.variables(), [p, q]);
    // With `s` replaced by `r`, the parameter `r` is only read to compute its own next value.
    let AppliedLpsTransformation::RemoveUnusedParameters { removed } = &applied[4] else {
        panic!("the unused parameters are removed fifth");
    };
    assert_eq!(*removed, [r]);
    assert!(transformed.lps().process_parameters.is_empty());
}

/// `glob g: Bool; proc P(p: Bool) = (p == g) -> a . P();`, which is rejected when a transformation
/// is applied before one that it needs, or after the constants have been replaced.
#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_transformations_in_a_wrong_order_are_rejected() {
    let boolean = SortExpression::bool();
    let [g, p] = ["g", "p"].map(|name| DataVariable::with_sort(name, boolean.copy()));
    let mut lps = single_summand(
        Mcrl2DataSpecification::default(),
        p.clone(),
        (
            Vec::new(),
            DataExpression::equal(&boolean, &p.into(), &g.clone().into()),
            None,
        ),
        DataExpression::bool_literal(false),
    );
    lps.global_variables = vec![g];

    for (list, expected) in [
        (vec![], "before the exploration"),
        (
            vec![
                LpsTransformation::OnePointRuleRewrite,
                LpsTransformation::InstantiateGlobalVariables,
            ],
            "before the one-point rule",
        ),
        (
            vec![
                LpsTransformation::InstantiateGlobalVariables,
                LpsTransformation::ReplaceConstantsByVariables,
                LpsTransformation::ReplaceConstantsByVariables,
            ],
            "after the constants are replaced",
        ),
    ] {
        let error = transform(&lps, &list).err().expect("the order is wrong");
        assert!(error.to_string().contains(expected), "{error}");
    }
}

/// `map zero: Nat; proc P(p: Nat) = sum n, m: Nat. (n == p) -> a . P(p = n); init P(zero);`, in which `n` is fixed by the
/// condition and `m` does not occur. Both have infinitely many values, so the LPS can only be
/// explored because the explorer eliminates them.
#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_preparation_eliminates_variables_of_infinite_sorts() {
    let nat = SortExpression::nat();
    let [p, n, m] = ["p", "n", "m"].map(|name| DataVariable::with_sort(name, nat.copy()));
    let zero = DataFunctionSymbol::with_sort("zero", nat.copy());
    let condition = DataExpression::equal(&nat, &n.clone().into(), &p.clone().into());
    let lps = single_summand(
        Mcrl2DataSpecification::new(Vec::new(), Vec::new(), Vec::new(), vec![zero.clone()], Vec::new()),
        p.clone(),
        (vec![n.clone(), m], condition, Some(n.into())),
        zero.into(),
    );

    let transformed = transform(&lps, EXPLICIT_LPS_PREPROCESSING).unwrap();
    assert!(transformed.lps().action_summands[0].summation_variables.is_empty());
    assert_eq!(explore(&lps, EXPLICIT_LPS_PREPROCESSING, false).unwrap(), (1, 1));

    let kept = transform(&lps, &[]).unwrap();
    assert_eq!(kept.lps().action_summands[0].summation_variables.len(), 2);
}

/// `proc P(p: Bool) = sum d: Bool. d -> a . P(p = d);`, of which every violation of a condition of
/// [LinearProcessSpecification::check_well_typed] is reported.
#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_ill_typed_lps_is_rejected() {
    let [p, d, undeclared] = bool_variables();
    let well_typed = single_summand(
        Mcrl2DataSpecification::default(),
        p.clone(),
        (vec![d.clone()], d.clone().into(), Some(d.clone().into())),
        DataExpression::bool_literal(false),
    );
    well_typed.check_well_typed().unwrap();

    let rewriter = inner_rewriter(&well_typed);

    let number = DataExpression::from(DataVariable::with_sort("n", SortExpression::nat().copy()));
    let check = |change: &dyn Fn(&mut LinearProcessSpecification)| {
        let mut lps = well_typed.clone();
        change(&mut lps);
        let error = lps.check_well_typed().expect_err("the LPS is not well typed");
        // Both the explorer and the transformations assert it in debug builds.
        if cfg!(debug_assertions) && lps.global_variables.is_empty() {
            for result in [
                catch_unwind(AssertUnwindSafe(|| TransformedLps::new(&lps, &rewriter, &[]).is_ok())),
                catch_unwind(AssertUnwindSafe(|| simplify(lps.clone()).action_labels.is_empty())),
            ] {
                let message = panic_message(result.expect_err("an ill typed LPS is not transformed"));
                assert!(message.contains("not well typed"), "{message}");
            }
        }
        error
    };

    assert!(matches!(
        check(&|lps| lps.action_summands[0].summation_variables.push(d.clone())),
        LpsWellTypedError::DuplicateVariable { .. }
    ));
    assert!(matches!(
        check(&|lps| lps.global_variables = vec![d.clone(), d.clone()]),
        LpsWellTypedError::DuplicateVariable { .. }
    ));
    assert!(matches!(
        check(&|lps| lps.action_summands[0].condition = undeclared.clone().into()),
        LpsWellTypedError::UndeclaredVariable { .. }
    ));
    assert!(
        matches!(
            check(&|lps| lps.initial_state = vec![p.clone().into()]),
            LpsWellTypedError::UndeclaredVariable { .. }
        ),
        "a parameter is not in scope in the initial state"
    );
    assert!(matches!(
        check(&|lps| lps.action_labels.clear()),
        LpsWellTypedError::UndeclaredAction { .. }
    ));
    assert!(matches!(
        check(&|lps| lps.action_summands[0].next_state.clear()),
        LpsWellTypedError::WrongNumberOfValues { .. }
    ));
    assert!(matches!(
        check(&|lps| {
            lps.action_summands[0].summation_variables =
                vec![DataVariable::with_sort("n", SortExpression::nat().copy())];
            lps.action_summands[0].condition = number.clone();
        }),
        LpsWellTypedError::SortMismatch { .. }
    ));
}

/// `proc P(a: Bool, b: Bool) = a -> a(a) . P(b = !b); init P(true, false);`: `a` is constant and `b`
/// only feeds itself, so both are removed.
#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_constant_and_unused_parameters_are_removed() {
    let [a, b, _] = bool_variables();
    let label = ActionLabel::new(ATermString::new("a"), vec![SortExpression::bool()]);
    let lps = complete(LinearProcessSpecification {
        data_specification: Mcrl2DataSpecification::default(),
        action_labels: vec![label.clone()],
        global_variables: Vec::new(),
        process_parameters: vec![a.clone(), b.clone()],
        action_summands: vec![ActionSummand::new(
            Vec::new(),
            a.clone().into(),
            MultiAction::untimed(vec![Action::new(label, vec![a.clone().into()])]),
            vec![None, Some(DataExpression::negation(&b.clone().into()))],
        )],
        deadlock_summands: Vec::new(),
        initial_state: vec![DataExpression::bool_literal(true), DataExpression::bool_literal(false)],
    });

    let mut rewriter = rewriter(&lps);
    let (result, constants) = eliminate_constant_parameters(lps, &mut rewriter);
    assert_eq!(constants.variables(), [a]);
    let (result, unused) = remove_unused_parameters(result);
    assert_eq!(unused, [b]);
    assert!(result.process_parameters.is_empty());
    assert_eq!(explore(&result, &[], false).unwrap(), (1, 1));
}

/// Explores a process that counts to `LAST` in steps of one, or of two from an even number, where a
/// quantifier decides whether a number is even, and compares it with the same process that uses the
/// remainder instead. All threads share the rewriter that decides the quantifier.
#[test_case(RewriterKind::Innermost ; "innermost")]
#[test_case(RewriterKind::Jitty ; "jitty")]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_quantifier_in_condition(kind: RewriterKind) {
    const LAST: usize = 12;

    let source = format!(
        "map condition, remainder: Nat # Bool -> Bool; next: Nat # Bool -> Nat; start: Nat;
         var n: Nat; b: Bool;
         eqn condition(n, b) = n < {LAST} && (b || exists k: Nat . k <= n && n == 2 * k);
             remainder(n, b) = n < {LAST} && (b || n mod 2 == 0);
             next(n, b) = if(b, n + 1, n + 2);
             start = 0;"
    );
    let untyped = UntypedDataSpecification::parse(&source).unwrap();
    let data_specification = lower_data_specification(&DataSpecification::from_untyped(untyped).unwrap());
    let right_hand_side = |name: &str| -> DataExpression {
        data_specification
            .equations()
            .iter()
            .find(|equation| {
                equation
                    .lhs()
                    .protect()
                    .try_data_function_symbol()
                    .is_some_and(|symbol| symbol.name().value() == name)
            })
            .unwrap()
            .rhs()
            .protect()
    };
    let n = DataVariable::with_sort("n", SortExpression::nat().copy());
    let b = DataVariable::with_sort("b", SortExpression::bool().copy());
    let process = |condition: &str| {
        single_summand(
            data_specification.clone(),
            n.clone(),
            (
                vec![b.clone()],
                right_hand_side(condition),
                Some(right_hand_side("next")),
            ),
            right_hand_side("start"),
        )
    };
    let rewriter = |lps: &LinearProcessSpecification| InnerDataRewriter::new(kind, &lps.data_specification).unwrap();
    let explore_sequential = |lps: &LinearProcessSpecification, rewriter: &InnerDataRewriter| {
        explore_lps_explicit(
            &mut builder(),
            lps,
            rewriter,
            EXPLICIT_LPS_PREPROCESSING,
            CachingStrategy::None,
            ExplorationStrategy::Dfs,
            false,
            &Timing::new(),
        )
        .unwrap()
    };

    // The numbers 0 to LAST are reachable: the last one with a step is odd, so it steps to LAST.
    let states = LAST + 1;
    let transitions = LAST + LAST / 2;

    let remainder = process("remainder");
    let expected = explore_sequential(&remainder, &rewriter(&remainder));
    assert_eq!(
        (expected.num_of_states(), expected.num_of_transitions()),
        (states, transitions)
    );
    let assert_expected = |lts| {
        let (bisimilar, _) = compare_lts(
            Equivalence::StrongBisim,
            expected.clone(),
            lts,
            false,
            false,
            &Timing::new(),
        );
        assert!(bisimilar, "the quantifier and the remainder give different processes");
    };

    let condition = process("condition");
    let rewriter = rewriter(&condition);
    let lts = explore_sequential(&condition, &rewriter);
    assert_eq!((lts.num_of_states(), lts.num_of_transitions()), (states, transitions));
    assert_expected(lts);
    for threads in [1, 4] {
        // The state indices of a parallel exploration are sparse, so only the transitions are counted.
        let lts = explore_lps_explicit_parallel(
            &mut MutexLtsBuilder::new(builder()),
            &condition,
            &rewriter,
            EXPLICIT_LPS_PREPROCESSING,
            CachingStrategy::None,
            threads,
            false,
            false,
            &Timing::new(),
        )
        .unwrap();
        assert_eq!(lts.num_of_transitions(), transitions, "{threads} thread(s)");
        assert_expected(lts);
    }
}
