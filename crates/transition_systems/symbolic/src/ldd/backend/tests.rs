//! Model based tests of the [`LddBackend`] implementations: every operation is compared to the same
//! operation on plain sets of vectors, so the backends are also checked against each other.

use std::collections::BTreeSet;

use rand::RngExt;
use rand::rngs::StdRng;

use merc_utilities::random_test;

use crate::BackendTransitionGroup;
use crate::ExplorationStrategy;
use crate::LDD_CACHE_CAPACITY;
use crate::LDD_NODE_CAPACITY;
use crate::LddBackend;
use crate::LddOps;
use crate::NoLearner;
use crate::OxiddBackend;
use crate::ReachabilityOptions;
use crate::SymbolicLPS;
use crate::TransitionGroup;
use crate::backend_reachability;
use crate::reachability_with_options;
use merc_utilities::Timing;

use super::Value;

type Model = BTreeSet<Vec<Value>>;

const LENGTH: usize = 4;
const VALUES: Value = 3;

fn oxidd_backend() -> OxiddBackend {
    oxidd::ldd::new_manager(LDD_NODE_CAPACITY, LDD_CACHE_CAPACITY, 1)
}

#[cfg(feature = "sylvan")]
fn sylvan_backend() -> crate::SylvanBackend {
    // Sylvan is started once per process, so all tests share the table; keep it small.
    crate::SylvanBackend::new(&merc_sylvan::SylvanConfig {
        workers: 2,
        memory_cap: 256 << 20,
        ..Default::default()
    })
}

fn random_vector(rng: &mut StdRng, length: usize) -> Vec<Value> {
    (0..length).map(|_| rng.random_range(0..VALUES)).collect()
}

fn random_model(rng: &mut StdRng, length: usize) -> Model {
    (0..rng.random_range(0..12))
        .map(|_| random_vector(rng, length))
        .collect()
}

fn build<B: LddOps + ?Sized>(backend: &B, model: &Model) -> B::Ldd {
    let mut set = backend.empty_set();
    for vector in model {
        set = backend.union(&set, &backend.singleton(vector).unwrap()).unwrap();
    }
    set
}

fn read<B: LddOps + ?Sized>(backend: &B, set: &B::Ldd) -> Model {
    backend.vectors(set).into_iter().collect()
}

/// The relational product on the model, for the positions `read` and `write` of the state vector,
/// where a relation vector lists, in order of position, `[read, write]` for a position in both, and a
/// single value for a position in only one of them.
fn model_successors(set: &Model, relation: &Model, read: &[usize], write: &[usize]) -> Model {
    let mut result = Model::new();
    for state in set {
        for step in relation {
            let mut offset = 0;
            let mut next = state.clone();
            let mut enabled = true;
            for i in 0..state.len() {
                match (read.contains(&i), write.contains(&i)) {
                    (true, true) => {
                        enabled &= step[offset] == state[i];
                        next[i] = step[offset + 1];
                        offset += 2;
                    }
                    (true, false) => {
                        enabled &= step[offset] == state[i];
                        offset += 1;
                    }
                    (false, true) => {
                        next[i] = step[offset];
                        offset += 1;
                    }
                    (false, false) => {}
                }
            }
            if enabled {
                result.insert(next);
            }
        }
    }
    result
}

fn random_positions(rng: &mut StdRng) -> Vec<usize> {
    (0..LENGTH).filter(|_| rng.random_bool(0.5)).collect()
}

/// The number of positions that a relation over `read` and `write` has.
fn relation_length(read: &[usize], write: &[usize]) -> usize {
    (0..LENGTH)
        .map(|i| usize::from(read.contains(&i)) + usize::from(write.contains(&i)))
        .sum()
}

fn check_set_operations<B: LddOps + ?Sized>(backend: &B, rng: &mut StdRng) {
    let a_model = random_model(rng, LENGTH);
    let b_model = random_model(rng, LENGTH);
    let a = build(backend, &a_model);
    let b = build(backend, &b_model);

    assert_eq!(read(backend, &a), a_model);
    assert_eq!(backend.is_empty(&a), a_model.is_empty());
    assert_eq!(backend.len(&a), a_model.len() as f64);

    let union: Model = a_model.union(&b_model).cloned().collect();
    let intersection: Model = a_model.intersection(&b_model).cloned().collect();
    let difference: Model = a_model.difference(&b_model).cloned().collect();
    assert_eq!(read(backend, &backend.union(&a, &b).unwrap()), union);
    assert_eq!(read(backend, &backend.intersection(&a, &b).unwrap()), intersection);
    assert_eq!(read(backend, &backend.difference(&a, &b).unwrap()), difference);

    // Sets are canonical, so building the same set in a different way gives an equal value.
    assert!(build(backend, &union) == backend.union(&b, &a).unwrap());

    let keep = random_positions(rng);
    let meta = backend.projection_meta(&keep).unwrap();
    let projected: Model = a_model
        .iter()
        .map(|vector| keep.iter().map(|i| vector[*i]).collect())
        .collect();
    assert_eq!(read(backend, &backend.project(&a, &meta).unwrap()), projected);
}

fn check_relations<B: LddOps + ?Sized>(backend: &B, rng: &mut StdRng) {
    let read_positions = random_positions(rng);
    let write_positions = random_positions(rng);
    let length = relation_length(&read_positions, &write_positions);

    let states_model = random_model(rng, LENGTH);
    let universe_model = random_model(rng, LENGTH);
    let relation_model = random_model(rng, length);

    let relation = build(backend, &relation_model);
    let meta = backend.relation_meta(&read_positions, &write_positions).unwrap();
    assert_eq!(meta.read_positions.len(), read_positions.len());
    assert_eq!(meta.write_positions.len(), write_positions.len());

    let states = build(backend, &states_model);
    let successors = backend.relational_successors(&states, &relation, &meta.meta).unwrap();
    assert_eq!(
        read(backend, &successors),
        model_successors(&states_model, &relation_model, &read_positions, &write_positions)
    );

    // The predecessors of `states` in `universe` are the states of `universe` with a successor in `states`.
    let universe = build(backend, &universe_model);
    let predecessors = backend
        .relational_predecessors(&states, &relation, &meta.meta, &universe)
        .unwrap();
    let expected: Model = universe_model
        .iter()
        .filter(|state| {
            let single: Model = std::iter::once((*state).clone()).collect();
            !model_successors(&single, &relation_model, &read_positions, &write_positions).is_disjoint(&states_model)
        })
        .cloned()
        .collect();
    assert_eq!(read(backend, &predecessors), expected);
}

fn check_reachability<B: LddBackend>(backend: &B, rng: &mut StdRng) {
    let initial_model = random_model(rng, LENGTH);
    let mut groups = Vec::new();
    let mut models = Vec::new();
    for _ in 0..rng.random_range(1..4) {
        let read_positions = random_positions(rng);
        let write_positions = random_positions(rng);
        let relation_model = random_model(rng, relation_length(&read_positions, &write_positions));
        let meta = backend.relation_meta(&read_positions, &write_positions).unwrap();
        groups.push(BackendTransitionGroup {
            relation: build(backend, &relation_model),
            meta: meta.meta,
        });
        models.push((relation_model, read_positions, write_positions));
    }

    let (states, iterations) = backend_reachability(backend, &build(backend, &initial_model), &groups).unwrap();

    let mut expected = initial_model;
    let mut todo = expected.clone();
    let mut expected_iterations = 0;
    while !todo.is_empty() {
        let mut next = Model::new();
        for (relation, read_positions, write_positions) in &models {
            next.extend(model_successors(&todo, relation, read_positions, write_positions));
        }
        todo = next.difference(&expected).cloned().collect();
        expected.extend(todo.iter().cloned());
        expected_iterations += 1;
    }

    assert_eq!(read(backend, &states), expected);
    assert_eq!(iterations, expected_iterations);
}

/// The operations inside [`LddBackend::with_ops`], which acquire the manager only once, must agree with the model.
fn check_with_ops<B: LddBackend>(backend: &B, iterations: usize) {
    backend.reserve_levels(2 * LENGTH);
    backend.with_ops(|ops| {
        random_test(iterations, |rng| {
            check_set_operations(ops, rng);
            check_relations(ops, rng);
        })
    });
}

fn check_all<B: LddBackend>(backend: &B, iterations: usize) {
    random_test(iterations, |rng| {
        check_set_operations(backend, rng);
        check_relations(backend, rng);
        check_reachability(backend, rng);

        // The backend may count the nodes itself, which must agree with the traversal of the operations inside
        // `with_ops`, the default for OxiDD.
        let set = build(backend, &random_model(rng, LENGTH));
        assert_eq!(backend.node_count(&set), backend.with_ops(|ops| ops.node_count(&set)));
    });
}

/// A deterministic instance of the properties above, which is also small enough for miri.
fn check_example<B: LddBackend>(backend: &B) {
    let a = backend.singleton(&[0, 1]).unwrap();
    let b = backend.singleton(&[0, 2]).unwrap();
    let both = backend.union(&a, &b).unwrap();

    // Two inner nodes, and both terminals: the empty vector below the last node and the empty set to their right.
    assert_eq!(backend.node_count(&a), 4);
    assert_eq!(backend.vectors(&both), vec![vec![0, 1], vec![0, 2]]);
    assert_eq!(backend.len(&both), 2.0);
    assert!(backend.is_empty(&backend.difference(&a, &a).unwrap()));

    // The step `x1: 1 -> 2`, which reads and writes position 1 and nothing else.
    let meta = backend.relation_meta(&[1], &[1]).unwrap();
    let relation = backend.singleton(&[1, 2]).unwrap();
    let next = backend.relational_successors(&a, &relation, &meta.meta).unwrap();
    assert!(next == b);
    assert!(
        backend
            .relational_predecessors(&b, &relation, &meta.meta, &both)
            .unwrap()
            == a
    );

    let (states, iterations) = backend_reachability(
        backend,
        &a,
        &[BackendTransitionGroup {
            relation,
            meta: meta.meta,
        }],
    )
    .unwrap();
    assert!(states == both);
    assert_eq!(iterations, 2);
}

#[test]
fn test_oxidd_backend_example() {
    check_example(&oxidd_backend());
}

#[test]
#[cfg_attr(miri, ignore)]
fn test_oxidd_ops_context() {
    check_with_ops(&oxidd_backend(), 100);
}

/// The levels must be reserved before the manager is acquired for the operations.
#[test]
fn test_oxidd_ops_context_needs_reserved_levels() {
    let backend = oxidd_backend();
    assert!(backend.with_ops(|ops| ops.singleton(&[1, 2])).is_err());
    backend.reserve_levels(2);
    assert!(backend.with_ops(|ops| ops.singleton(&[1, 2])).is_ok());
}

#[test]
#[cfg_attr(miri, ignore)]
fn test_random_oxidd_backend() {
    check_all(&oxidd_backend(), 100);
}

#[test]
#[cfg_attr(miri, ignore)]
#[cfg(feature = "sylvan")]
fn test_sylvan_backend_example() {
    check_example(&sylvan_backend());
}

#[test]
#[cfg_attr(miri, ignore)]
#[cfg(feature = "sylvan")]
fn test_random_sylvan_backend() {
    check_all(&sylvan_backend(), 100);
}

/// A fixed transition system over any backend, to run the generic explorer on it.
struct FixedLps<B: LddBackend> {
    initial: B::Ldd,
    groups: Vec<FixedGroup<B>>,
}

struct FixedGroup<B: LddBackend> {
    relation: B::Ldd,
    meta: B::Ldd,
    read: Vec<u32>,
    write: Vec<u32>,
}

impl<B: LddBackend> std::fmt::Debug for FixedGroup<B> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?} -> {:?}", self.read, self.write)
    }
}

impl<B: LddBackend> TransitionGroup<B> for FixedGroup<B> {
    fn relation(&self) -> &B::Ldd {
        &self.relation
    }

    fn read_indices(&self) -> &[u32] {
        &self.read
    }

    fn write_indices(&self) -> &[u32] {
        &self.write
    }

    fn action_label_index(&self) -> Option<usize> {
        None
    }

    fn meta(&self) -> &B::Ldd {
        &self.meta
    }
}

impl<B: LddBackend> SymbolicLPS for FixedLps<B> {
    type Backend = B;
    type Group = FixedGroup<B>;
    type Learner<'a>
        = NoLearner
    where
        Self: 'a;

    fn initial_state(&self) -> &B::Ldd {
        &self.initial
    }

    fn transition_groups(&self) -> &[FixedGroup<B>] {
        &self.groups
    }

    fn group_learner<'a>(&'a self, _storage: &'a B) -> Option<NoLearner> {
        None
    }
}

/// Explores random systems with every strategy that does not need saturation, and compares the
/// reachable states and the deadlocks to the model.
fn check_explorer<B: LddBackend>(backend: &B, iterations: usize) {
    random_test(iterations, |rng| {
        let initial_model = random_model(rng, LENGTH);
        let mut groups = Vec::new();
        let mut models = Vec::new();
        for _ in 0..rng.random_range(1..4) {
            let read_positions = random_positions(rng);
            let write_positions = random_positions(rng);
            let relation_model = random_model(rng, relation_length(&read_positions, &write_positions));
            groups.push(FixedGroup {
                relation: build(backend, &relation_model),
                meta: backend.relation_meta(&read_positions, &write_positions).unwrap().meta,
                read: read_positions.iter().map(|i| *i as u32).collect(),
                write: write_positions.iter().map(|i| *i as u32).collect(),
            });
            models.push((relation_model, read_positions, write_positions));
        }
        let lps = FixedLps {
            initial: build(backend, &initial_model),
            groups,
        };

        let mut expected = initial_model;
        let mut todo = expected.clone();
        while !todo.is_empty() {
            let mut next = Model::new();
            for (relation, read_positions, write_positions) in &models {
                next.extend(model_successors(&todo, relation, read_positions, write_positions));
            }
            todo = next.difference(&expected).cloned().collect();
            expected.extend(todo.iter().cloned());
        }
        let deadlocks: Model = expected
            .iter()
            .filter(|state| {
                let single: Model = std::iter::once((*state).clone()).collect();
                models
                    .iter()
                    .all(|(relation, read, write)| model_successors(&single, relation, read, write).is_empty())
            })
            .cloned()
            .collect();

        for strategy in [
            ExplorationStrategy::BreadthFirst,
            ExplorationStrategy::Chaining,
            ExplorationStrategy::Fixpoint,
            ExplorationStrategy::FixpointChaining,
        ] {
            let options = ReachabilityOptions {
                strategy,
                detect_deadlocks: true,
                cached: false,
            };
            let result = reachability_with_options(backend, &lps, &options, &Timing::new()).unwrap();
            assert!(result.complete);
            assert_eq!(read(backend, &result.states), expected, "{strategy:?}");
            assert_eq!(
                read(backend, result.deadlocks.as_ref().unwrap()),
                deadlocks,
                "{strategy:?}"
            );
        }
    });
}

#[test]
#[cfg_attr(miri, ignore)]
fn test_explorer_oxidd_backend() {
    check_explorer(&oxidd_backend(), 50);
}

#[test]
#[cfg_attr(miri, ignore)]
#[cfg(feature = "sylvan")]
fn test_explorer_sylvan_backend() {
    check_explorer(&sylvan_backend(), 50);
}

/// A backend without saturation reports it, instead of giving a wrong answer.
#[test]
#[cfg_attr(miri, ignore)]
#[cfg(feature = "sylvan")]
fn test_saturation_is_unsupported_on_sylvan() {
    let backend = sylvan_backend();
    let lps = FixedLps::<crate::SylvanBackend> {
        initial: backend.singleton(&[0]).unwrap(),
        groups: Vec::new(),
    };
    let options = ReachabilityOptions {
        strategy: ExplorationStrategy::Saturation,
        ..Default::default()
    };
    assert!(reachability_with_options(&backend, &lps, &options, &Timing::new()).is_err());
}

/// Compares the cost of taking the manager lock for every operation with taking it once; run with
/// `--ignored --nocapture`.
#[test]
#[ignore]
fn bench_manager_lock() {
    use oxidd::Function;
    use oxidd::ManagerRef;
    use oxidd::ldd::LDDFunction;

    let manager = oxidd_backend();
    let n = 200_000u32;
    manager.with_manager_exclusive(|m| oxidd::Manager::add_vars(m, 3));

    for threads in [1usize, 8] {
        let per_op = std::time::Instant::now();
        std::thread::scope(|scope| {
            for t in 0..threads {
                let backend = &manager;
                scope.spawn(move || {
                    let mut set = backend.empty_set();
                    for i in 0..n {
                        let single = backend.singleton(&[t as u32, i % 13, i % 1000]).unwrap();
                        set = backend.union(&set, &single).unwrap();
                    }
                    set
                });
            }
        });
        let per_op = per_op.elapsed();

        let once = std::time::Instant::now();
        std::thread::scope(|scope| {
            for t in 0..threads {
                let manager = &manager;
                scope.spawn(move || {
                    manager.with_manager_shared(|m| {
                        let mut set = LDDFunction::empty_set(m);
                        for i in 0..n {
                            let single = LDDFunction::singleton(m, &[t as u32, i % 13, i % 1000]).unwrap();
                            set = LDDFunction::union_edge(m, 0, set.as_edge(m), single.as_edge(m)).unwrap();
                        }
                    })
                });
            }
        });
        let once = once.elapsed();

        let ops_context = std::time::Instant::now();
        std::thread::scope(|scope| {
            for t in 0..threads {
                let backend = &manager;
                scope.spawn(move || {
                    backend.with_ops(|ops| {
                        let mut set = ops.empty_set();
                        for i in 0..n {
                            let single = ops.singleton(&[t as u32, i % 13, i % 1000]).unwrap();
                            set = ops.union(&set, &single).unwrap();
                        }
                    })
                });
            }
        });
        println!(
            "{threads} thread(s), {} ops each: lock per operation {per_op:?}, with_ops {:?}, hand written edge calls {once:?}",
            2 * n,
            ops_context.elapsed()
        );
    }
}

#[cfg(feature = "sylvan")]
#[test]
fn test_sylvan_parallel_map() {
    let backend = sylvan_backend();
    let make = |i: usize| backend.singleton(&[i as Value, 1]);
    for count in [0usize, 1, 5, 33] {
        let expected = (0..count)
            .try_fold(backend.empty_set(), |acc, i| backend.union(&acc, &make(i)?))
            .unwrap();
        let union = backend.parallel_union(count, &make).unwrap();
        assert_eq!(backend.vectors(&union), backend.vectors(&expected));
        // Every index is evaluated, also after one of them is true, since callers rely on the side effects.
        let evaluated = std::sync::atomic::AtomicUsize::new(0);
        let any = backend
            .parallel_any(count, &|i| {
                evaluated.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                Ok(i == 3)
            })
            .unwrap();
        assert_eq!(any, count > 3);
        assert_eq!(evaluated.into_inner(), count);
    }
    assert!(
        backend
            .parallel_union(8, &|i| if i == 4 { Err("fail".into()) } else { make(i) })
            .is_err()
    );
    assert!(
        backend
            .parallel_any(8, &|i| if i == 4 { Err("fail".into()) } else { Ok(false) })
            .is_err()
    );
}

/// Compares a sequential fold with `parallel_union` over the relational products of many relations.
/// The number of workers is taken from `MERC_BENCH_WORKERS` (default 1), since Sylvan starts its workers once.
/// Run with `cargo test --release -p merc_symbolic --features sylvan bench_parallel_map -- --ignored --nocapture`.
#[cfg(feature = "sylvan")]
#[test]
#[ignore]
fn bench_parallel_map() {
    let workers: usize = std::env::var("MERC_BENCH_WORKERS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1);
    let sylvan = crate::SylvanBackend::new(&merc_sylvan::SylvanConfig {
        workers: workers as u32,
        memory_cap: 2 << 30,
        ..Default::default()
    });
    let oxidd = oxidd::ldd::new_manager(1 << 25, 1 << 22, workers as u32);

    bench_backend("sylvan", workers, &sylvan);
    bench_backend("oxidd", workers, &oxidd);
}

#[cfg(feature = "sylvan")]
fn bench_backend<B: LddBackend>(name: &str, workers: usize, backend: &B) {
    use rand::SeedableRng;
    use std::time::Instant;

    const LEN: usize = 12;
    const RELATIONS: usize = 16;
    backend.reserve_levels(4 * LEN);

    let make_set = |seed: u64| {
        let mut rng = StdRng::seed_from_u64(seed);
        let mut set = backend.empty_set();
        for _ in 0..3_000 {
            let v: Vec<Value> = (0..LEN).map(|_| rng.random_range(0..6)).collect();
            set = backend.union(&set, &backend.singleton(&v).unwrap()).unwrap();
        }
        set
    };
    let mut rng = StdRng::seed_from_u64(1);
    let relations: Vec<_> = (0..RELATIONS)
        .map(|_| {
            let a = rng.random_range(0..LEN - 1);
            let b = rng.random_range(a + 1..LEN);
            let meta = backend.relation_meta(&[a, b], &[a, b]).unwrap();
            let mut relation = backend.empty_set();
            for _ in 0..60 {
                let v: Vec<Value> = (0..4).map(|_| rng.random_range(0..6)).collect();
                relation = backend.union(&relation, &backend.singleton(&v).unwrap()).unwrap();
            }
            (relation, meta.meta)
        })
        .collect();

    let (mut seq, mut par) = (0.0, 0.0);
    let reps = 6;
    for rep in 0..reps {
        // Alternate which fresh set gets which mode, so caches do not favour either.
        let (a, b) = (make_set(100 + 2 * rep), make_set(101 + 2 * rep));
        let (for_seq, for_par) = if rep % 2 == 0 { (&a, &b) } else { (&b, &a) };

        let t = Instant::now();
        let s = backend
            .scope(|| {
                backend.with_ops(|ops| {
                    relations.iter().try_fold(ops.empty_set(), |acc, (r, m)| {
                        ops.union(&acc, &ops.relational_successors(for_seq, r, m)?)
                    })
                })
            })
            .unwrap();
        seq += t.elapsed().as_secs_f64();

        let t = Instant::now();
        let p = backend
            .parallel_union(RELATIONS, &|i| {
                backend.relational_successors(for_par, &relations[i].0, &relations[i].1)
            })
            .unwrap();
        par += t.elapsed().as_secs_f64();
        assert!(backend.len(&s) > 0.0 && backend.len(&p) > 0.0);
    }
    let (seq, par) = (seq / reps as f64, par / reps as f64);
    println!(
        "{name:7} workers={workers} sequential={:8.1} ms parallel={:8.1} ms speedup={:.2}x",
        seq * 1e3,
        par * 1e3,
        seq / par
    );
}
