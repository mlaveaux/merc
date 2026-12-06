use std::ops::ControlFlow;

use merc_aterm::ATermString;
use merc_data::DataExpression;
use merc_data::DataVariable;
use merc_data::Mcrl2DataSpecification;
use merc_lts::LTS;
use merc_lts::LtsAction;
use merc_lts::LtsBuilderMem;
use merc_lts::LtsMultiAction;
use merc_lts::TransitionLabel;
use merc_utilities::Timing;
use merc_utilities::random_test;
use rand::RngExt;

use crate::BackendRelationMeta;
use crate::ExplorationStrategy;
use crate::LddBackend;
use crate::ReachabilityOptions;
use crate::ReachabilityResult;
use crate::SummandGroup;
use crate::SylvanLts;
use crate::SylvanTransitionGroup;
use crate::SymbolicLPS;
use crate::SymbolicLTS;
use crate::SymbolicLts;
use crate::Value;
use crate::convert_symbolic_lts;
use crate::from_iter;
use crate::random_symbolic_lts;
use crate::reachability_with_callback;
use crate::reachability_with_options;
use crate::read_sylvan;
use crate::test_backends::backend_tests;
use crate::test_backends::oxidd_backend;

/// The number of vectors in `ldd`, which is small enough for every test in this module to be exact.
fn count<B: LddBackend>(backend: &B, ldd: &B::Ldd) -> usize {
    backend
        .len_cached(ldd, &mut B::LenCache::default())
        .exact()
        .expect("the count of a test set is exact") as usize
}

/// All exploration strategies; every one of them must compute the same reachable set.
const ALL_STRATEGIES: [ExplorationStrategy; 5] = [
    ExplorationStrategy::BreadthFirst,
    ExplorationStrategy::Chaining,
    ExplorationStrategy::Fixpoint,
    ExplorationStrategy::FixpointChaining,
    ExplorationStrategy::Saturation,
];

/// The strategies that `backend` supports.
fn strategies<B: LddBackend>(backend: &B) -> impl Iterator<Item = ExplorationStrategy> {
    let saturation = backend.supports_saturation();
    ALL_STRATEGIES
        .into_iter()
        .filter(move |&strategy| saturation || strategy != ExplorationStrategy::Saturation)
}

/// Whether the strategy alternates learning and applying the relations in rounds, so that it only
/// knows it is done after a round that changes nothing.
fn learns_in_rounds(strategy: ExplorationStrategy) -> bool {
    strategy == ExplorationStrategy::Saturation
}

/// Runs [reachability_with_options] on `lts`.
fn reach<B: LddBackend, L: SymbolicLPS<Backend = B>>(
    manager: &B,
    lts: &L,
    options: &ReachabilityOptions,
) -> ReachabilityResult<B> {
    reachability_with_options(manager, lts, options, &Timing::new()).expect("Reachability should work correctly")
}

/// Explores the Sylvan fixture in `bytes` with the given strategy, and returns the LTS and its reachable
/// states.
fn explore_fixture<B: LddBackend>(
    ldd_manager: &B,
    bytes: &[u8],
    strategy: ExplorationStrategy,
) -> (SylvanLts<B>, B::Ldd) {
    let lts = read_sylvan(ldd_manager, &mut &bytes[..]).expect("Loading should work correctly");

    let options = ReachabilityOptions {
        strategy,
        detect_deadlocks: false,
        // The groups of a Sylvan fixture are fully explored, so there is nothing to cache.
        cached: false,
    };
    let states = reach(ldd_manager, &lts, &options).states;

    (lts, states)
}

/// A [SylvanLts] together with its state space, so that it can be converted to an explicit LTS. The groups
/// of a Sylvan file have no action label position, so all transitions get the single default label.
struct SylvanLtsWithStates<B: LddBackend> {
    lts: SylvanLts<B>,
    states: B::Ldd,
    default_label: Vec<LtsMultiAction<LtsAction>>,
}

impl<B: LddBackend> SymbolicLPS for SylvanLtsWithStates<B> {
    type Backend = B;
    type Group = SylvanTransitionGroup<B>;
    type Learner<'a>
        = crate::NoLearner
    where
        Self: 'a;

    fn initial_state(&self) -> &B::Ldd {
        self.lts.initial_state()
    }

    fn transition_groups(&self) -> &[Self::Group] {
        self.lts.transition_groups()
    }

    fn group_learner<'a>(&'a self, _storage: &'a B) -> Option<crate::NoLearner> {
        None
    }
}

impl<B: LddBackend> SymbolicLTS for SylvanLtsWithStates<B> {
    type Label = LtsMultiAction<LtsAction>;

    fn states(&self) -> &B::Ldd {
        &self.states
    }

    fn action_labels(&self) -> &[Self::Label] {
        &self.default_label
    }

    fn parameter_values(&self) -> &[Vec<DataExpression>] {
        &[]
    }
}

/// Asserts that every strategy finds as many reachable states as `BreadthFirst` on the Sylvan fixture in
/// `bytes`.
fn assert_strategies_agree<B: LddBackend>(manager: &B, name: &str, bytes: &[u8]) {
    let expected = count(
        manager,
        &explore_fixture(manager, bytes, ExplorationStrategy::BreadthFirst).1,
    );
    for strategy in ALL_STRATEGIES {
        assert_eq!(
            expected,
            count(manager, &explore_fixture(manager, bytes, strategy).1),
            "{name}: {strategy:?} disagrees with BreadthFirst"
        );
    }
}

/// Asserts that the states found by `BreadthFirst` on the Sylvan fixture in `bytes` are exactly the
/// reachable ones according to [assert_is_reachable_set]. Converting is far slower than exploring.
fn assert_fixture_is_reachable_set<B: LddBackend>(manager: &B, name: &str, bytes: &[u8]) {
    let (lts, states) = explore_fixture(manager, bytes, ExplorationStrategy::BreadthFirst);
    let lts = SylvanLtsWithStates {
        lts,
        states,
        default_label: vec![LtsMultiAction::from_index(0)],
    };
    assert_is_reachable_set(name, manager, &lts, None);
}

// The Sylvan fixtures `anderson` and `blocks` contain Sylvan copy nodes, which the reader does not
// interpret, so these tests only run on OxiDD, which accepts the resulting unordered nodes.
#[test]
#[cfg_attr(miri, ignore)] // Miri is too slow
fn test_reachability_callback() {
    check_reachability_callback(&oxidd_backend());
}

#[test]
#[cfg_attr(miri, ignore)] // Miri is too slow
fn test_reachability_strategies_agree() {
    check_reachability_strategies_agree(&oxidd_backend());
}

#[test]
#[cfg_attr(miri, ignore)] // Oxidd does not work with miri
fn test_reachability_fixture_is_reachable_set() {
    check_reachability_fixture_is_reachable_set(&oxidd_backend());
}

backend_tests!(
    test_random_reachability_strategies_agree => check_random_reachability_strategies_agree,
    test_reachability_degenerate_groups => check_reachability_degenerate_groups,
    test_reachability_detect_deadlocks => check_reachability_detect_deadlocks,
    test_reachability_without_groups_reaches_only_the_initial_state => check_reachability_without_groups,
);

/// The callback is called once after every iteration, and can stop the exploration: what is found
/// up to that iteration is returned, and the result says that it is not complete.
fn check_reachability_callback<B: LddBackend>(manager: &B) {
    let bytes = include_bytes!("../../../../../../examples/ldd/anderson.4.ldd");

    for strategy in ALL_STRATEGIES {
        let options = ReachabilityOptions {
            strategy,
            detect_deadlocks: true,
            cached: false,
        };

        // Without stopping, every iteration is reported once, in order, and the sets only grow.
        let lts = read_sylvan(manager, &mut &bytes[..]).expect("Loading should work correctly");
        let mut seen: Vec<(usize, usize)> = Vec::new();
        let full = reachability_with_callback(manager, &lts, &options, &Timing::new(), |iteration, states| {
            seen.push((iteration, count(manager, states)));
            ControlFlow::Continue(())
        })
        .expect("Reachability should work correctly");

        assert!(
            full.complete,
            "{strategy:?}: an exploration that is not stopped is complete"
        );
        assert!(!seen.is_empty(), "{strategy:?}: the callback is never called");
        assert!(
            seen.iter()
                .enumerate()
                .all(|(index, (iteration, _))| *iteration == index + 1),
            "{strategy:?}: the iterations are not numbered consecutively from one: {seen:?}"
        );
        assert!(
            seen.windows(2).all(|pair| pair[0].1 <= pair[1].1),
            "{strategy:?}: the states shrink: {seen:?}"
        );
        assert_eq!(seen.last().unwrap().1, count(manager, &full.states), "{strategy:?}");
        let iterations = seen.len();

        // Stopping after the first iteration returns exactly what the callback saw.
        let lts = read_sylvan(manager, &mut &bytes[..]).expect("Loading should work correctly");
        let mut calls = 0;
        let partial = reachability_with_callback(manager, &lts, &options, &Timing::new(), |iteration, _| {
            calls += 1;
            assert_eq!(iteration, 1, "{strategy:?}: called again after breaking");
            ControlFlow::Break(())
        })
        .expect("Reachability should work correctly");

        assert_eq!(calls, 1, "{strategy:?}");
        assert_eq!(count(manager, &partial.states), seen[0].1, "{strategy:?}");
        assert!(
            manager.is_empty(&manager.difference(&partial.states, &full.states).expect("diff works")),
            "{strategy:?}: the states found so far are not reachable"
        );
        // The round-based strategies only know that they are done after a round that changes nothing, the
        // other strategies know when the iteration that is stopped was the last one.
        assert_eq!(
            partial.complete,
            iterations == 1 && !learns_in_rounds(strategy),
            "{strategy:?}"
        );
        if learns_in_rounds(strategy) {
            // The relations only cover what was learned from so far, so nothing is reported.
            assert_eq!(count(manager, partial.deadlocks.as_ref().expect("requested")), 0);
        }

        // Stopping in the last iteration still gives the complete result, except for the round-based ones.
        if !learns_in_rounds(strategy) {
            let lts = read_sylvan(manager, &mut &bytes[..]).expect("Loading should work correctly");
            let last = reachability_with_callback(manager, &lts, &options, &Timing::new(), |iteration, _| {
                if iteration == iterations {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            })
            .expect("Reachability should work correctly");

            assert!(last.complete, "{strategy:?}");
            assert!(last.states == full.states, "{strategy:?}");
        }
    }
}

fn check_reachability_strategies_agree<B: LddBackend>(manager: &B) {
    // All strategies must compute the same reachable set, only the convergence speed differs.
    //
    // Only fixtures that `BreadthFirst` explores within the default manager capacity in reasonable
    // time can be used as an oracle: e.g. `anderson.6` and `anderson.8` run out of nodes.
    assert_strategies_agree(
        manager,
        "anderson.4",
        include_bytes!("../../../../../../examples/ldd/anderson.4.ldd"),
    );
    assert_strategies_agree(
        manager,
        "blocks.2",
        include_bytes!("../../../../../../examples/ldd/blocks.2.ldd"),
    );
}

fn check_reachability_fixture_is_reachable_set<B: LddBackend>(manager: &B) {
    assert_fixture_is_reachable_set(
        manager,
        "blocks.2",
        include_bytes!("../../../../../../examples/ldd/blocks.2.ldd"),
    );
}

/// The larger fixtures take minutes in a debug build, and CI runs the debug tests with `--include-ignored`,
/// so instead of being ignored this test only exists in release builds, which the nightly CI runs.
#[test]
#[cfg(not(debug_assertions))]
#[cfg_attr(miri, ignore)] // Miri is too slow
fn test_reachability_fixtures_slow() {
    let manager = &oxidd_backend();
    let anderson = include_bytes!("../../../../../../examples/ldd/anderson.4.ldd");
    let bakery = include_bytes!("../../../../../../examples/ldd/bakery.4.ldd");

    assert_fixture_is_reachable_set(manager, "anderson.4", anderson);
    assert_strategies_agree(manager, "bakery.4", bakery);
    assert_fixture_is_reachable_set(manager, "bakery.4", bakery);
}

fn check_random_reachability_strategies_agree<B: LddBackend>(manager: &B) {
    // Differential test: random groups with random read/write patterns (including write-only and
    // read-only groups, and read and write sets that only partially overlap) exercise every branch
    // of the `meta` dispatch.
    random_test(100, |rng| {
        let num_state_variables = rng.random_range(2..=8);
        let mut lts = random_symbolic_lts(rng, manager, num_state_variables, 3).unwrap();

        assert_strategies_correct(&format!("{num_state_variables} variables"), manager, &mut lts);
    });
}

/// Minimal hand-built LTS over a single parameter with transitions `0 -> 1 -> 2`, so the only
/// reachable deadlock is state `2`.
struct LineLts<B: LddBackend> {
    initial: B::Ldd,
    groups: Vec<SylvanTransitionGroup<B>>,
}

impl<B: LddBackend> SymbolicLPS for LineLts<B> {
    type Backend = B;
    type Group = SylvanTransitionGroup<B>;
    type Learner<'a>
        = crate::NoLearner
    where
        Self: 'a;

    fn initial_state(&self) -> &B::Ldd {
        &self.initial
    }

    fn transition_groups(&self) -> &[Self::Group] {
        &self.groups
    }

    fn group_learner<'a>(&'a self, _storage: &'a B) -> Option<crate::NoLearner> {
        None
    }
}

fn line_lts<B: LddBackend>(manager: &B) -> LineLts<B> {
    manager.reserve_levels(3);

    // One read+write of parameter 0; relation short vectors place the read/write values at the
    // positions reported by `relation_meta`.
    let BackendRelationMeta {
        meta,
        read_positions,
        write_positions,
    } = manager.relation_meta(&[0], &[0]).expect("meta");
    let transition = |from: Value, to: Value| {
        let mut vector: Vec<Value> = vec![0; read_positions.len() + write_positions.len()];
        vector[read_positions[0]] = from;
        vector[write_positions[0]] = to;
        vector
    };

    let relation = from_iter(manager, [transition(0, 1), transition(1, 2)].iter()).unwrap();
    let group = SylvanTransitionGroup::new(relation, meta, vec![0], vec![0]);

    LineLts {
        initial: from_iter(manager, std::iter::once(&vec![0])).unwrap(),
        groups: vec![group],
    }
}

/// Explores `lts` with the given strategy, detecting deadlocks.
fn explore<B: LddBackend>(manager: &B, lts: &TestLts<B>, strategy: ExplorationStrategy) -> ReachabilityResult<B> {
    let options = ReachabilityOptions {
        strategy,
        detect_deadlocks: true,
        cached: false,
    };
    reach(manager, lts, &options)
}

/// Checks that the states of `lts` are exactly the states reachable from its initial state and, when given,
/// that `deadlocks` are exactly the ones among them without outgoing transitions.
///
/// The oracle does not use any exploration strategy, nor `relational_product` or `saturate`: the LTS is
/// converted to an explicit one by [convert_symbolic_lts], which applies the relation vectors to every
/// individual state.
fn assert_is_reachable_set<B: LddBackend, L: SymbolicLTS<Backend = B>>(
    name: &str,
    manager: &B,
    lts: &L,
    deadlocks: Option<&B::Ldd>,
) {
    // The conversion fails when a state has a successor outside of the states, i.e., when they are not
    // closed under the transitions, or when the initial state is missing.
    let mut builder = LtsBuilderMem::new(Vec::new(), Vec::new());
    let explicit = convert_symbolic_lts(manager, &mut builder, lts)
        .unwrap_or_else(|error| panic!("{name}: not a valid state space: {error}"));

    // Every state must be reachable from the initial state, otherwise the states contain spurious ones.
    let initial = explicit.initial_state_index();
    let mut visited = vec![false; explicit.num_of_states().max(initial.value() + 1)];
    visited[initial.value()] = true;
    let mut todo = vec![initial];
    let mut num_reachable = 0;
    let mut num_deadlocks = 0;
    while let Some(state) = todo.pop() {
        num_reachable += 1;

        let mut has_successor = false;
        for transition in explicit.outgoing_transitions(state) {
            has_successor = true;
            if !std::mem::replace(&mut visited[transition.to.value()], true) {
                todo.push(transition.to);
            }
        }

        if !has_successor {
            num_deadlocks += 1;
        }
    }

    // A state that does not occur in any transition is not part of the explicit LTS, so it is counted
    // as well by comparing against the size of the states.
    assert_eq!(num_reachable, count(manager, lts.states()), "{name}: reachable states");

    if let Some(deadlocks) = deadlocks {
        assert_eq!(num_deadlocks, count(manager, deadlocks), "{name}: deadlocks");
        assert!(
            manager.is_empty(&manager.difference(deadlocks, lts.states()).unwrap()),
            "{name}: deadlocks outside of the reachable states"
        );
    }
}

/// Checks all strategies on `lts`: they must all agree with `BreadthFirst`, whose result must be correct
/// according to [assert_is_reachable_set].
///
/// All strategies share the manager, which also checks that the saturation cache is properly reset
/// between explorations.
fn assert_strategies_correct<B: LddBackend>(name: &str, manager: &B, lts: &mut TestLts<B>) {
    let expected = explore(manager, lts, ExplorationStrategy::BreadthFirst);
    let expected_deadlocks = expected.deadlocks.expect("detect_deadlocks was requested");

    // All strategies find the same states, so it suffices to check the oracle once.
    lts.set_states(expected.states.clone());
    assert_is_reachable_set(name, manager, lts, Some(&expected_deadlocks));

    for strategy in strategies(manager) {
        let result = explore(manager, lts, strategy);
        let deadlocks = result.deadlocks.expect("detect_deadlocks was requested");

        assert!(
            result.states == expected.states,
            "{name}: {strategy:?} found {} reachable state(s), BreadthFirst found {}",
            count(manager, &result.states),
            count(manager, &expected.states),
        );
        assert!(
            deadlocks == expected_deadlocks,
            "{name}: {strategy:?} found {} deadlock(s), BreadthFirst found {}",
            count(manager, &deadlocks),
            count(manager, &expected_deadlocks),
        );
    }
}

/// A transition of a summand group.
struct TransitionSpec {
    /// The values of the read parameters, in the order of [GroupSpec::read].
    read: Vec<Value>,
    /// The values written to the write parameters, in the order of [GroupSpec::write].
    write: Vec<Value>,
    /// The action label, which is stored in a trailing position that `meta` does not cover.
    label: Value,
}

/// A summand group, described explicitly by its read and write parameters and its transitions.
struct GroupSpec {
    read: Vec<usize>,
    write: Vec<usize>,
    transitions: Vec<TransitionSpec>,
}

/// Shorthand for a [TransitionSpec].
fn transition(read: &[Value], write: &[Value], label: Value) -> TransitionSpec {
    TransitionSpec {
        read: read.to_vec(),
        write: write.to_vec(),
        label,
    }
}

/// Builds a [SymbolicLts] over `num_parameters` parameters with the given `initial` state and `groups`,
/// laid out the way `SymbolicLpsGroup` does: relation vectors hold the read/write positions given by the
/// meta, followed by a single action label position that is not covered by the meta.
fn summand_lts<B: LddBackend>(
    manager: &B,
    num_parameters: usize,
    initial: &[Value],
    groups: &[GroupSpec],
) -> TestLts<B> {
    manager.reserve_levels(1 + 2 * num_parameters);

    let parameters = (0..num_parameters)
        .map(|i| DataVariable::new(ATermString::new(format!("p{i}"))))
        .collect::<Vec<_>>();

    let groups = groups
        .iter()
        .map(|group| {
            let BackendRelationMeta {
                read_positions,
                write_positions,
                ..
            } = manager.relation_meta(&group.read, &group.write).expect("meta");

            let vectors: Vec<Vec<Value>> = group
                .transitions
                .iter()
                .map(|t| {
                    let mut vector = vec![0; read_positions.len() + write_positions.len() + 1];
                    for (&position, &value) in read_positions.iter().zip(&t.read) {
                        vector[position] = value;
                    }
                    for (&position, &value) in write_positions.iter().zip(&t.write) {
                        vector[position] = value;
                    }
                    *vector.last_mut().unwrap() = t.label;
                    vector
                })
                .collect();

            SummandGroup::new(
                manager,
                &parameters,
                group.read.iter().map(|&i| parameters[i].clone()).collect(),
                group.write.iter().map(|&i| parameters[i].clone()).collect(),
                from_iter(manager, vectors.iter()).unwrap(),
            )
            .expect("parameters exist")
        })
        .collect();

    let initial = from_iter(manager, std::iter::once(&initial.to_vec())).unwrap();
    let value = DataExpression::from_string("1").unwrap();

    SymbolicLts::new(
        Mcrl2DataSpecification::default(),
        parameters,
        initial.clone(),
        initial,
        groups,
        (0..NUM_LABELS).map(LtsMultiAction::from_index).collect(),
        vec![vec![value; NUM_VALUES]; num_parameters],
    )
}

/// The type of LTS that the random generator produces.
type TestLts<B> = SymbolicLts<LtsMultiAction<LtsAction>, B>;

/// The number of action labels and parameter values used by the specified groups below.
const NUM_LABELS: usize = 3;
const NUM_VALUES: usize = 3;

/// Runs [assert_is_reachable_set] on the line `0 -> 1 -> 2` with the given state set. These tests check the
/// oracle itself, which does not depend on the backend.
fn check_line_states(states: &[Vec<Value>]) {
    let manager = oxidd_backend();
    let group = GroupSpec {
        read: vec![0],
        write: vec![0],
        transitions: vec![transition(&[0], &[1], 0), transition(&[1], &[2], 0)],
    };

    let mut lts = summand_lts(&manager, 1, &[0], &[group]);
    lts.set_states(from_iter(&manager, states.iter()).unwrap());
    assert_is_reachable_set("line", &manager, &lts, None);
}

#[test]
#[cfg_attr(miri, ignore)] // Oxidd does not work with miri
fn test_oracle_accepts_reachable_states() {
    check_line_states(&[vec![0], vec![1], vec![2]]);
}

#[test]
#[cfg_attr(miri, ignore)] // Oxidd does not work with miri
#[should_panic(expected = "not a valid state space")]
fn test_oracle_rejects_missing_states() {
    // State 1 has a successor, state 2, that is not in the state set.
    check_line_states(&[vec![0], vec![1]]);
}

#[test]
#[cfg_attr(miri, ignore)] // Oxidd does not work with miri
#[should_panic(expected = "reachable states")]
fn test_oracle_rejects_spurious_states() {
    // State 3 is closed under the transitions, but not reachable from the initial state.
    check_line_states(&[vec![0], vec![1], vec![2], vec![3]]);
}

fn check_reachability_degenerate_groups<B: LddBackend>(manager: &B) {
    // A group without read and write parameters: its relation only holds the trailing action label, so
    // it is a self-loop on every state that must neither add states nor be reported as a deadlock.
    let unconditional = || GroupSpec {
        read: vec![],
        write: vec![],
        transitions: vec![transition(&[], &[], 0)],
    };
    // Write-only: fires on every state. The transitions differ only in the value written and the label.
    let write_only = || GroupSpec {
        read: vec![],
        write: vec![0],
        transitions: vec![transition(&[], &[1], 1), transition(&[], &[2], 2)],
    };
    // Read-only: a guard that never changes the state.
    let read_only = || GroupSpec {
        read: vec![0],
        write: vec![],
        transitions: vec![transition(&[2], &[], 1)],
    };
    // Reads and writes disjoint parameters.
    let disjoint = || GroupSpec {
        read: vec![0],
        write: vec![2],
        transitions: vec![transition(&[1], &[1], 0), transition(&[2], &[2], 1)],
    };
    // Reads and writes the same parameter. The same read/write pair occurs with several labels, so that
    // the trailing position must be ignored by the product and only deduplicated by the relation.
    let read_write = || GroupSpec {
        read: vec![1],
        write: vec![1],
        transitions: (0..2)
            .flat_map(|v| (0..3).map(move |label| transition(&[v], &[v + 1], label)))
            .collect(),
    };
    // Reads two parameters and writes one of them, the other being read-only.
    let overlapping = || GroupSpec {
        read: vec![1, 2],
        write: vec![2],
        transitions: vec![transition(&[2, 0], &[1], 0), transition(&[1, 1], &[2], 1)],
    };
    // A group that never fires.
    let empty = || GroupSpec {
        read: vec![0],
        write: vec![1],
        transitions: vec![],
    };

    let check = |name: &str, groups: &[GroupSpec]| {
        let mut lts = summand_lts(manager, 3, &[0, 0, 0], groups);
        assert_strategies_correct(name, manager, &mut lts);
    };

    check(
        "all",
        &[
            unconditional(),
            write_only(),
            read_only(),
            disjoint(),
            read_write(),
            overlapping(),
            empty(),
        ],
    );

    // Without the groups that fire in every state there are deadlocks, and every subset of the
    // remaining groups is a different mix of the `meta` branches.
    let optional: [fn() -> GroupSpec; 6] = [read_only, disjoint, read_write, overlapping, empty, unconditional];
    for mask in 1..(1u32 << optional.len()) {
        let groups = optional
            .iter()
            .enumerate()
            .filter(|(i, _)| mask & (1 << i) != 0)
            .map(|(_, group)| group())
            .collect::<Vec<_>>();
        check(&format!("mask {mask:#b}"), &groups);
    }
}

fn check_reachability_detect_deadlocks<B: LddBackend>(manager: &B) {
    for strategy in strategies(manager) {
        let lts = line_lts(manager);

        let options = ReachabilityOptions {
            strategy,
            detect_deadlocks: true,
            cached: false,
        };
        let result = reachability_with_options(manager, &lts, &options, &Timing::new())
            .expect("Reachability should work correctly");

        // States 0, 1, 2 are reachable and only state 2 has no outgoing transition.
        assert_eq!(count(manager, &result.states), 3, "{strategy:?}");
        let deadlocks = result.deadlocks.expect("detect_deadlocks was requested");
        assert_eq!(count(manager, &deadlocks), 1, "{strategy:?}");
    }
}

/// An LTS without transition groups (e.g. an LPS without summands) only reaches its initial state,
/// under every strategy and with or without deadlock detection.
fn check_reachability_without_groups<B: LddBackend>(manager: &B) {
    for strategy in strategies(manager) {
        for detect_deadlocks in [false, true] {
            let mut lts = line_lts(manager);
            lts.groups.clear();

            let options = ReachabilityOptions {
                strategy,
                detect_deadlocks,
                cached: false,
            };
            let result =
                reachability_with_options(manager, &lts, &options, &Timing::new()).expect("reachability succeeds");
            assert_eq!(
                count(manager, &result.states),
                1,
                "{strategy:?}/deadlocks={detect_deadlocks}"
            );
        }
    }
}
