//! Model based tests of the [`LddBackend`] implementations: every operation is compared to the same
//! operation on plain sets of vectors, so the backends are also checked against each other.

use std::collections::BTreeSet;

use rand::RngExt;
use rand::rngs::StdRng;

use merc_utilities::random_test;

use crate::BackendTransitionGroup;
use crate::LDD_CACHE_CAPACITY;
use crate::LDD_NODE_CAPACITY;
use crate::LddBackend;
use crate::OxiddBackend;
use crate::backend_reachability;

use super::Value;

type Model = BTreeSet<Vec<Value>>;

const LENGTH: usize = 4;
const VALUES: Value = 3;

fn oxidd_backend() -> OxiddBackend {
    OxiddBackend::new(oxidd::ldd::new_manager(LDD_NODE_CAPACITY, LDD_CACHE_CAPACITY, 1))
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

fn build<B: LddBackend>(backend: &B, model: &Model) -> B::Ldd {
    let mut set = backend.empty_set();
    for vector in model {
        set = backend.union(&set, &backend.singleton(vector).unwrap()).unwrap();
    }
    set
}

fn read<B: LddBackend>(backend: &B, set: &B::Ldd) -> Model {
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

fn check_set_operations<B: LddBackend>(backend: &B, rng: &mut StdRng) {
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

fn check_relations<B: LddBackend>(backend: &B, rng: &mut StdRng) {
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

fn check_all<B: LddBackend>(backend: &B, iterations: usize) {
    random_test(iterations, |rng| {
        check_set_operations(backend, rng);
        check_relations(backend, rng);
        check_reachability(backend, rng);
    });
}

/// A deterministic instance of the properties above, which is also small enough for miri.
fn check_example<B: LddBackend>(backend: &B) {
    let a = backend.singleton(&[0, 1]).unwrap();
    let b = backend.singleton(&[0, 2]).unwrap();
    let both = backend.union(&a, &b).unwrap();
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
