use std::ops::ControlFlow;

use log::debug;
use oxidd::ldd::LDDFunction;
use oxidd::ldd::LDDManagerRef;

use mcrl2::ATerm as Mcrl2ATerm;
use mcrl2::ConjunctShape;
use mcrl2::DataRewriter;
use mcrl2::LearnSuccessorsContext;
use mcrl2::LinearProcessSpecification;
use mcrl2::constant_assignments;
use mcrl2::guard_conjuncts;
use mcrl2::mcrl2_aterm_to_merc;
use merc_data::DataExpression;
use merc_data::DataVariable;
use merc_explore::LPS;
use merc_lts::LtsAction;
use merc_lts::LtsMultiAction;
use merc_symbolic::GuardConjunct;
use merc_symbolic::GuardTest;
use merc_symbolic::ReachabilityOptions;
use merc_symbolic::ReachabilityResult;
use merc_symbolic::SummandGroup;
use merc_symbolic::SummandStructure;
use merc_symbolic::SymbolicLPS;
use merc_symbolic::SymbolicLps;
use merc_symbolic::SymbolicLpsOptions;
use merc_symbolic::SymbolicLts;
use merc_symbolic::TransitionGroup;
use merc_symbolic::VariableOrder;
use merc_symbolic::reachability_with_callback;
use merc_utilities::MercError;
use merc_utilities::Timing;

use crate::explore_explicit::ExplicitLinearProcessSpecification;

/// Explore the linear process specification using symbolic reachability.
///
/// The summand machinery (read/write positions, condition enumeration) is reused
/// from the explicit [`ExplicitLinearProcessSpecification`] via the generic
/// [`SymbolicLps`] adapter, so LPS and PBES symbolic exploration share one
/// implementation. The `encoding` decides how the summands are distributed over
/// the transition groups and in which order their parameters are stored,
/// mirroring the `--groups` and `--reorder` options of mCRL2's `lpsreach`.
///
/// The LPS is explored as given: any preprocessing (see [`mcrl2::preprocess`])
/// is the caller's responsibility.
///
/// This only reports the reachable state (and, when requested, deadlock)
/// count; it does not retain the transition relation or action labels
/// discovered along the way. Use [`explore_lps_symbolic_to_sym`] to keep those
/// and write a real symbolic LTS.
///
/// `on_iteration` is called after every iteration of the exploration with the number of iterations that
/// have completed and the states found so far, and stops the exploration early by returning
/// [`ControlFlow::Break`], see [`merc_symbolic::reachability_with_callback`].
pub fn explore_lps_symbolic<F: FnMut(usize, &LDDFunction) -> ControlFlow<()>>(
    storage: &LDDManagerRef,
    lps: LinearProcessSpecification,
    rewriter: DataRewriter,
    encoding: &SymbolicLpsOptions,
    options: &ReachabilityOptions,
    timing: &Timing,
    on_iteration: F,
) -> Result<ReachabilityResult, MercError> {
    let lps = ExplicitLinearProcessSpecification::new(lps, rewriter)?;
    let encoding = with_structure(&lps, encoding);
    let symbolic = SymbolicLps::with_options(storage, lps, &encoding)?;
    debug!("{symbolic:?}");

    reachability_with_callback(storage, &symbolic, options, timing, on_iteration)
}

/// Explore the linear process specification using symbolic reachability and
/// assemble the result into a [`SymbolicLts`] carrying the real data
/// specification, process parameters, parameter values, action labels and
/// transition relation — suitable for [`merc_symbolic::write_symbolic_lts`].
///
/// Unlike [`explore_lps_symbolic`], this converts every mCRL2 FFI term it
/// touches (the data specification's declarations, the process parameters,
/// the observed parameter values, the action labels) into the pure-Rust
/// `merc_aterm`/`merc_data` representation via [`mcrl2::mcrl2_aterm_to_merc`],
/// so the result no longer depends on the mCRL2 C++ term pool.
///
/// `on_iteration` is called after every iteration of the exploration with the number of iterations that
/// have completed and the states found so far, and stops the exploration early by returning
/// [`ControlFlow::Break`], see [`merc_symbolic::reachability_with_callback`].
pub fn explore_lps_symbolic_to_sym<F: FnMut(usize, &LDDFunction) -> ControlFlow<()>>(
    storage: &LDDManagerRef,
    lps: LinearProcessSpecification,
    rewriter: DataRewriter,
    encoding: &SymbolicLpsOptions,
    options: &ReachabilityOptions,
    timing: &Timing,
    on_iteration: F,
) -> Result<ExploredSymbolicLts, MercError> {
    let lps = ExplicitLinearProcessSpecification::new(lps, rewriter)?;
    let encoding = with_structure(&lps, encoding);
    let symbolic = SymbolicLps::with_options(storage, lps, &encoding)?;
    debug!("{symbolic:?}");

    let result = reachability_with_callback(storage, &symbolic, options, timing, on_iteration)?;

    // Converts a single FFI term into its `merc_aterm` counterpart.
    let convert = |term: Mcrl2ATerm| mcrl2_aterm_to_merc(&term.copy());

    // Same, but for terms that came out of the rewriter/enumerator during exploration.
    let convert_learned = |term: Mcrl2ATerm| mcrl2_aterm_to_merc(&mcrl2::remove_index(&term.copy()).copy());

    let permuted = symbolic.lps();
    let inner = permuted.inner();
    // The data specification never changes during exploration, so it is only
    // converted once here rather than tracked incrementally.
    let data_specification = crate::convert_data_specification(inner.lps());

    // The process parameters in the order of the diagram levels.
    let process_parameters: Vec<DataVariable> = permuted
        .permute(&inner.parameters())
        .into_iter()
        .map(|parameter| DataVariable::from(convert(Mcrl2ATerm::from(parameter))))
        .collect();

    // The values observed for each process parameter, in the dense order the
    // diagrams use, i.e. matching the LDD values stored at that position.
    let interning = symbolic.interning();
    let mut parameter_values: Vec<Vec<DataExpression>> = Vec::with_capacity(process_parameters.len());
    for position in 0..interning.num_positions() {
        let values = interning
            .values(position)
            .into_iter()
            .map(|index| DataExpression::from(convert_learned(Mcrl2ATerm::from(inner.value(index)))))
            .collect();
        parameter_values.push(values);
    }

    // The action labels observed during exploration, again in dense order.
    let action_labels = interning
        .labels()
        .iter()
        .map(|label| LtsMultiAction::from_mcrl2_aterm(convert_learned(label.as_aterm())))
        .collect::<Result<Vec<LtsMultiAction<LtsAction>>, _>>()?;

    // Every transition group, translated from diagram positions to the
    // process parameters they read/write.
    let mut summand_groups = Vec::with_capacity(result.groups.len());
    for group in &result.groups {
        let read_parameters: Vec<DataVariable> = group
            .read_indices()
            .iter()
            .map(|&position| process_parameters[position as usize].clone())
            .collect();
        let write_parameters: Vec<DataVariable> = group
            .write_indices()
            .iter()
            .map(|&position| process_parameters[position as usize].clone())
            .collect();

        summand_groups.push(SummandGroup::new(
            storage,
            &process_parameters,
            read_parameters,
            write_parameters,
            group.relation().clone(),
        )?);
    }

    let lts = SymbolicLts::new(
        data_specification,
        process_parameters,
        result.states,
        symbolic.initial_state().clone(),
        summand_groups,
        action_labels,
        parameter_values,
    );

    Ok(ExploredSymbolicLts {
        lts,
        deadlocks: result.deadlocks,
        complete: result.complete,
    })
}

/// The result of [`explore_lps_symbolic_to_sym`].
pub struct ExploredSymbolicLts {
    /// The explored symbolic LTS.
    pub lts: SymbolicLts<LtsMultiAction<LtsAction>>,

    /// The deadlock states, when they were requested.
    pub deadlocks: Option<LDDFunction>,

    /// Whether the fixpoint was reached, see [`ReachabilityResult::complete`].
    pub complete: bool,
}

/// Returns `encoding`, with the structure of the summands of `lps` added when
/// [`VariableOrder::Structural`] needs it. The positions of the state vector are the process
/// parameters.
fn with_structure(lps: &ExplicitLinearProcessSpecification, encoding: &SymbolicLpsOptions) -> SymbolicLpsOptions {
    let mut encoding = encoding.clone();
    if encoding.order != VariableOrder::Structural || encoding.structure.is_some() {
        return encoding;
    }

    // Seeded from the LPS, so that the constants that preprocessing replaced by variables are
    // recognised as closed values, as for the control flow analysis.
    let context = LearnSuccessorsContext::new(lps.lps(), lps.rewriter());
    let parameters = lps.parameters();
    encoding.structure = Some(
        lps.summands()
            .iter()
            .map(|summand| SummandStructure {
                conjuncts: guard_conjuncts(summand.condition(), &parameters, &context)
                    .into_iter()
                    .map(|(positions, shape)| GuardConjunct {
                        positions,
                        test: match shape {
                            ConjunctShape::Equals(position, value) => GuardTest::Equals {
                                position,
                                value: lps.intern_normal_form(&context, &value.copy().into()),
                            },
                            ConjunctShape::Holds(position, value) => GuardTest::Holds { position, value },
                            ConjunctShape::Other => GuardTest::Other,
                        },
                    })
                    .collect(),
                constant_writes: constant_assignments(summand.write_assignments(), &parameters, &context),
            })
            .collect(),
    );
    encoding
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::ops::ControlFlow;
    use std::path::Path;
    use std::process::Command;

    use mcrl2::DataRewriter;
    use mcrl2::PreprocessOptions;
    use mcrl2::RewriteStrategy;
    use mcrl2::preprocess;
    use mcrl2::read_lps;
    use merc_io::traced_command;
    use merc_symbolic::BDD_CACHE_CAPACITY;
    use merc_symbolic::BDD_NODE_CAPACITY;
    use merc_symbolic::LDD_CACHE_CAPACITY;
    use merc_symbolic::LDD_NODE_CAPACITY;
    use merc_symbolic::LddLenCache;
    use merc_symbolic::ReachabilityOptions;
    use merc_symbolic::SatCountCache;
    use merc_symbolic::SymbolicLpsOptions;
    use merc_symbolic::SymbolicLtsBdd;
    use merc_symbolic::approx_satcount;
    use merc_symbolic::ldd_len;
    use merc_symbolic::reachability_bdd;
    use merc_symbolic::reachability_with_options;
    use merc_symbolic::read_symbolic_lts;
    use merc_symbolic::write_symbolic_lts;
    use merc_utilities::Timing;
    use merc_utilities::random_test;
    use oxidd::BooleanFunction;
    use oxidd::ldd::LDDFunction;

    use mcrl2::DataSpecification;
    use mcrl2::mcrl2_aterm_to_merc;
    use merc_data::BasicSort;
    use merc_data::DataEquation;
    use merc_data::DataFunctionSymbol;
    use merc_data::SortAlias;

    use super::explore_lps_symbolic;
    use super::explore_lps_symbolic_to_sym;

    /// A callback that never stops the exploration.
    fn keep_going(_iteration: usize, _states: &LDDFunction) -> ControlFlow<()> {
        ControlFlow::Continue(())
    }

    /// The number of vectors in `ldd`, as a `usize` so that it compares with the BDD state counts.
    fn count(ldd: &LDDFunction) -> usize {
        ldd_len(ldd, &mut LddLenCache::new()).as_f64() as usize
    }

    /// Converts every declaration of a data specification parsed from mCRL2 text into its
    /// `merc_data` counterpart, exercising the same `mcrl2_aterm_to_merc` conversion
    /// [`explore_lps_symbolic_to_sym`] applies to an LPS's data specification — but without needing
    /// an LPS (or `MCRL2_PATH`) at all, since [`DataSpecification::from_string`] uses the mCRL2
    /// library's parser directly.
    ///
    /// Every `merc_data` type produced here is built via a `debug_assert!`-checked `From<ATerm>`
    /// (see the `#[merc_term(..)]` macro in `merc_data`), so a structurally wrong conversion panics
    /// immediately in this (debug) test build.
    #[test]
    fn test_convert_data_specification_from_mcrl2() {
        let spec = DataSpecification::from_string(
            "sort Colour = struct red | green | blue;\n\
             map is_red: Colour -> Bool;\n\
             var c: Colour;\n\
             eqn is_red(c) = c == red;\n",
        );

        let sorts: Vec<BasicSort> = spec
            .user_defined_sorts()
            .to_vec()
            .into_iter()
            .map(|t| BasicSort::from(mcrl2_aterm_to_merc(&t.copy())))
            .collect();
        let aliases: Vec<SortAlias> = spec
            .user_defined_aliases()
            .to_vec()
            .into_iter()
            .map(|t| SortAlias::from(mcrl2_aterm_to_merc(&t.copy())))
            .collect();
        let constructors: Vec<DataFunctionSymbol> = spec
            .user_defined_constructors()
            .to_vec()
            .into_iter()
            .map(|t| DataFunctionSymbol::from(mcrl2_aterm_to_merc(&t.copy())))
            .collect();
        let mappings: Vec<DataFunctionSymbol> = spec
            .user_defined_mappings()
            .to_vec()
            .into_iter()
            .map(|t| DataFunctionSymbol::from(mcrl2_aterm_to_merc(&t.copy())))
            .collect();
        let equations: Vec<DataEquation> = spec
            .user_defined_equations()
            .to_vec()
            .into_iter()
            .map(|t| DataEquation::from(mcrl2_aterm_to_merc(&t.copy())))
            .collect();

        println!("sorts: {sorts:?}");
        for a in &aliases {
            println!("alias: {a}");
        }
        for c in &constructors {
            println!("constructor: {c}");
        }
        for m in &mappings {
            println!("mapping: {m}");
        }
        for e in &equations {
            println!("equation: {e}");
        }

        // `sort Colour = struct ...;` is internally a named alias for an anonymous structured
        // sort, not a `BasicSort` declaration (those are bare `sort Foo;`), so it shows up among
        // the aliases; its constructors are synthesized from that alias rather than separately
        // "user-defined", so only the explicitly declared mapping and equation join it.
        assert!(sorts.is_empty(), "expected no bare sort declarations: {sorts:?}");
        assert_eq!(aliases.len(), 1, "expected the Colour alias: {aliases:?}");
        assert!(
            constructors.is_empty(),
            "expected no separately-declared constructors: {constructors:?}"
        );
        assert!(
            mappings.iter().any(|m| m.to_string().contains("is_red")),
            "expected is_red among the mappings: {mappings:?}"
        );
        assert_eq!(equations.len(), 1, "expected the one declared equation: {equations:?}");
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_mcrl2_explore_symbolic_abp() {
        let Ok(mcrl2_path) = std::env::var("MCRL2_PATH") else {
            println!("Skipping test: MCRL2_PATH not set");
            return;
        };

        let mcrl22lps = Path::new(&mcrl2_path).join("mcrl22lps");

        let temp_dir = tempfile::tempdir().unwrap();
        let lps_path = temp_dir.path().join("abp.lps");

        let spec_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../examples/mCRL2/academic/abp/abp.mcrl2");

        // Run mcrl22lps on the ABP example to get an LPS file.
        let status = Command::new(&mcrl22lps)
            .arg(&spec_path)
            .arg(&lps_path)
            .status()
            .expect("Failed to execute mcrl22lps");
        assert!(status.success(), "mcrl22lps failed with status: {status}");

        let lps = read_lps(lps_path.to_str().expect("LPS path is valid UTF-8")).expect("Failed to read LPS");

        // The explorer takes the LPS as given, so preprocess it here exactly as
        // the `merc-lps` tool does.
        let lps = preprocess(&lps, &PreprocessOptions::default()).expect("Failed to preprocess LPS");

        let storage = oxidd::ldd::new_manager(LDD_NODE_CAPACITY, LDD_CACHE_CAPACITY, 1);
        let timing = Timing::new();

        let rewriter = DataRewriter::new(&lps.data_specification(), RewriteStrategy::default())
            .expect("the rewriter should be built");
        let states = explore_lps_symbolic(
            &storage,
            lps,
            rewriter,
            &SymbolicLpsOptions::default(),
            &ReachabilityOptions::default(),
            &timing,
            keep_going,
        )
        .expect("Failed to explore LPS")
        .states;
        let num_of_states = count(&states);

        assert_eq!(
            num_of_states, 74,
            "ABP should have 74 reachable states (see examples/lts/abp.aut)"
        );
    }

    /// Generates random LPS specs, runs `lpsreach` to produce `.sym` files, then compares three
    /// reachability counts against each other:
    ///
    /// 1. merc-lps LDD path: `explore_lps_symbolic` on the `.lps` directly.
    /// 2. lpsreach `.sym` read by merc, LDD reachability via `reachability_with_options`.
    /// 3. lpsreach `.sym` read by merc, BDD reachability via `reachability_bdd`.
    ///
    /// All three must agree on the number of reachable states.
    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_mcrl2_random_lps_lpsreach() {
        let Ok(mcrl2_path) = std::env::var("MCRL2_PATH") else {
            println!("Skipping test: MCRL2_PATH not set");
            return;
        };

        let txt2lps = Path::new(&mcrl2_path).join("txt2lps");
        let lpsreach = Path::new(&mcrl2_path).join("lpsreach");

        let temp_dir = tempfile::tempdir().unwrap();
        let spec_path = temp_dir.path().join("spec.mcrl2");
        let lps_path = temp_dir.path().join("spec.lps");
        let sym_path = temp_dir.path().join("spec.sym");

        random_test(10, |rng| {
            let storage = oxidd::ldd::new_manager(LDD_NODE_CAPACITY, LDD_CACHE_CAPACITY, 1);
            let timing = Timing::new();

            let spec = merc_syntax::random_lps(rng, 4, 2, 0.4);
            std::fs::write(&spec_path, spec.to_string()).expect("Failed to write spec");

            // Compile the random spec to an LPS (no linearisation needed for the FSM-shaped output).
            let status = traced_command(Command::new(&txt2lps).arg(&spec_path).arg(&lps_path))
                .expect("Failed to execute txt2lps");
            assert!(status.success(), "txt2lps failed: {status}");

            // Run lpsreach to produce a .sym file.
            let status = traced_command(Command::new(&lpsreach).arg(&lps_path).arg(&sym_path))
                .expect("Failed to execute lpsreach");
            assert!(status.success(), "lpsreach failed: {status}");

            // 1. merc-lps LDD path: explore the .lps directly via merc's symbolic engine.
            let lps = read_lps(lps_path.to_str().unwrap()).expect("Failed to read LPS");
            let lps = preprocess(&lps, &PreprocessOptions::default()).expect("Failed to preprocess LPS");
            let rewriter = DataRewriter::new(&lps.data_specification(), RewriteStrategy::default())
                .expect("the rewriter should be built");
            let lps_ldd_count = count(
                &explore_lps_symbolic(
                    &storage,
                    lps,
                    rewriter,
                    &SymbolicLpsOptions::default(),
                    &ReachabilityOptions::default(),
                    &timing,
                    keep_going,
                )
                .expect("Failed to explore LPS symbolically")
                .states,
            );

            // 2. lpsreach .sym, LDD reachability.
            let sym_lts = read_symbolic_lts(&storage, File::open(&sym_path).expect("Failed to open .sym"))
                .expect("Failed to read .sym");
            let sym_ldd_count = count(
                &reachability_with_options(&storage, &sym_lts, &ReachabilityOptions::default(), &timing)
                    .expect("Failed to run LDD reachability on .sym")
                    .states,
            );

            // 3. lpsreach .sym, BDD reachability on the same LTS.
            let sym_lts_bdd = &sym_lts;
            let bdd_manager = oxidd::bdd::new_manager(BDD_NODE_CAPACITY, BDD_CACHE_CAPACITY, 1);
            let lts_bdd = SymbolicLtsBdd::from_symbolic_lts(&storage, &bdd_manager, sym_lts_bdd)
                .expect("Failed to convert .sym to BDD");
            assert!(
                lts_bdd.initial_state().satisfiable(),
                "BDD conversion produced an unsatisfiable initial state"
            );
            let reach_bdd = reachability_bdd(&bdd_manager, &lts_bdd, false).expect("Failed to run BDD reachability");
            let sym_bdd_count = approx_satcount(
                &reach_bdd,
                lts_bdd.state_variables().len() as u32,
                &mut SatCountCache::new(),
            )
            .as_f64() as usize;

            // 4. merc-lps LDD path via explore_lps_symbolic_to_sym: assemble a full SymbolicLts
            //    (data specification, process parameters, parameter values, action labels and the
            //    transition relation, all converted from the mCRL2 FFI term pool), write it to a
            //    `.sym` file and read the state count back, to check the assembled `.sym` file is
            //    valid and round-trips to the same reachable set.
            let lps = read_lps(lps_path.to_str().unwrap()).expect("Failed to read LPS");
            let lps = preprocess(&lps, &PreprocessOptions::default()).expect("Failed to preprocess LPS");
            let rewriter = DataRewriter::new(&lps.data_specification(), RewriteStrategy::default())
                .expect("the rewriter should be built");
            let written_lts = explore_lps_symbolic_to_sym(
                &storage,
                lps,
                rewriter,
                &SymbolicLpsOptions::default(),
                &ReachabilityOptions::default(),
                &timing,
                keep_going,
            )
            .expect("Failed to explore LPS into a symbolic LTS")
            .lts;

            let written_sym_path = temp_dir.path().join("written.sym");
            write_symbolic_lts(
                &storage,
                File::create(&written_sym_path).expect("Failed to create written.sym"),
                &written_lts,
            )
            .expect("Failed to write the assembled symbolic LTS");

            let reread_lts = read_symbolic_lts(
                &storage,
                File::open(&written_sym_path).expect("Failed to open written.sym"),
            )
            .expect("Failed to read the written symbolic LTS back");
            let written_sym_count = count(
                &reachability_with_options(&storage, &reread_lts, &ReachabilityOptions::default(), &timing)
                    .expect("Failed to run LDD reachability on the written symbolic LTS")
                    .states,
            );

            assert_eq!(
                lps_ldd_count, sym_ldd_count,
                "merc-lps LDD ({lps_ldd_count}) and lpsreach .sym LDD ({sym_ldd_count}) counts disagree"
            );
            assert_eq!(
                sym_ldd_count, sym_bdd_count,
                "lpsreach .sym LDD ({sym_ldd_count}) and BDD ({sym_bdd_count}) counts disagree"
            );
            assert_eq!(
                lps_ldd_count, written_sym_count,
                "merc-lps LDD ({lps_ldd_count}) and the assembled+written .sym ({written_sym_count}) counts disagree"
            );
        });
    }
}
