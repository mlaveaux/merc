//! The breadth-first, chaining and fixpoint strategies: an outer loop over the frontier, where every
//! iteration applies the transition groups once ([`step`]).

use std::ops::ControlFlow;

use log::debug;
use log::info;
use log::trace;

use merc_io::TimeProgress;
use merc_utilities::MercError;
use merc_utilities::Timing;

use crate::GroupLearner;
use crate::LddBackend;
use crate::LddOf;
use crate::LddOps;
use crate::OpsWork;
use crate::SatCount;
use crate::SymbolicLPS;
use crate::TransitionGroup;

use super::ExplorationStrategy;
use super::Explored;
use super::LearnedRelations;
use super::ReachabilityOptions;
use super::remove_states_with_successor;

/// Performs reachability with the breadth-first, chaining or fixpoint strategies, see
/// [`super::reachability_with_callback`].
pub(super) fn step_reachability<L, T, F>(
    storage: &L::Backend,
    lts: &L,
    relations: &LearnedRelations<'_, L::Backend, T>,
    options: &ReachabilityOptions,
    timing: &Timing,
    mut on_iteration: F,
) -> Result<Explored<L::Backend>, MercError>
where
    L: SymbolicLPS,
    T: GroupLearner<L::Backend> + Sync,
    F: FnMut(usize, &LddOf<L::Backend>) -> ControlFlow<()>,
{
    let mut todo = lts.initial_state().clone();
    let mut states = lts.initial_state().clone();
    let mut deadlocks: Option<LddOf<L::Backend>> = if options.detect_deadlocks {
        Some(storage.empty_set())
    } else {
        None
    };
    let mut iteration = 0;
    let mut complete = true;
    let mut len_cache = <<L::Backend as LddBackend>::LenCache>::default();

    trace!("states = {}", storage.describe(&states));
    let progress = TimeProgress::new(
        |(iteration, num_of_states)| {
            info!("explored {} state(s) after {} iteration(s)", num_of_states, iteration);
        },
        1,
    );

    // The chaining and fixpoint strategies can compute a long fixpoint inside a single step, so the
    // progress above can stay silent for a very long time. This one reports the frontier as it grows.
    let step_progress = TimeProgress::new(
        |(group, num_of_states)| {
            info!("found {} todo state(s) up to transition group {}", num_of_states, group);
        },
        10,
    );

    timing.measure("reachability", || {
        while !storage.is_empty(&todo) {
            debug!(
                "Iteration {}: todo size = {}",
                iteration,
                storage.len_cached(&todo, &mut len_cache)
            );

            let (todo1, step_deadlocks) = step(storage, lts, relations, &todo, options, timing, &step_progress)?;

            trace!("todo1 = {}", storage.describe(&todo1));

            todo = timing.measure("bf_diff", || storage.difference(&todo1, &states))?;
            states = timing.measure("bf_union_states", || storage.union(&states, &todo))?;

            if let Some(accumulated) = &mut deadlocks {
                *accumulated = storage.union(accumulated, &step_deadlocks)?;
            }

            storage.log_statistics();

            if progress.is_due() {
                progress.print((iteration, storage.len_cached(&states, &mut len_cache)));
            }

            iteration += 1;

            if on_iteration(iteration, &states).is_break() {
                // The iteration that is stopped can also be the one that found nothing new.
                complete = storage.is_empty(&todo);
                break;
            }
        }

        Ok(Explored {
            states,
            deadlocks,
            complete,
        })
    })
}

/// Performs a single exploration step from the frontier `todo`.
///
/// Returns `(todo1, deadlocks)`: the states reachable this step (the caller subtracts the already
/// visited states) and, when [ReachabilityOptions::detect_deadlocks] is set, the subset of `todo`
/// with no outgoing transition in any group. The transition relations are learned on the fly.
///
/// For the chaining and fixpoint strategies a single step can be a fixpoint computation that takes
/// arbitrarily long, so `progress` reports `(group, frontier size)` while that fixpoint is computed.
#[allow(clippy::type_complexity)]
fn step<L: SymbolicLPS, T: GroupLearner<L::Backend> + Sync>(
    storage: &L::Backend,
    lts: &L,
    relations: &LearnedRelations<'_, L::Backend, T>,
    todo: &LddOf<L::Backend>,
    options: &ReachabilityOptions,
    timing: &Timing,
    progress: &TimeProgress<(usize, SatCount)>,
) -> Result<(LddOf<L::Backend>, LddOf<L::Backend>), MercError> {
    // The manager is acquired once for the whole step, see [`LddBackend::with_ops`].
    storage.with_ops(StepWork {
        storage,
        lts,
        relations,
        todo,
        options,
        timing,
        progress,
    })
}

/// A single step, see [`step`], that runs with the operations of the backend.
struct StepWork<'a, L: SymbolicLPS, T> {
    storage: &'a L::Backend,
    lts: &'a L,
    relations: &'a LearnedRelations<'a, L::Backend, T>,
    todo: &'a LddOf<L::Backend>,
    options: &'a ReachabilityOptions,
    timing: &'a Timing,
    progress: &'a TimeProgress<(usize, SatCount)>,
}

impl<L: SymbolicLPS, T: GroupLearner<L::Backend> + Sync> OpsWork<L::Backend> for StepWork<'_, L, T> {
    type Output = Result<(LddOf<L::Backend>, LddOf<L::Backend>), MercError>;

    fn run<O: LddOps<Ldd = LddOf<L::Backend>>>(self, ops: &O) -> Self::Output {
        step_with_ops(
            ops,
            self.storage,
            self.lts,
            self.relations,
            self.todo,
            self.options,
            self.timing,
            self.progress,
        )
    }
}

#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn step_with_ops<L: SymbolicLPS, T: GroupLearner<L::Backend> + Sync, O: LddOps<Ldd = LddOf<L::Backend>> + ?Sized>(
    ops: &O,
    storage: &L::Backend,
    lts: &L,
    relations: &LearnedRelations<'_, L::Backend, T>,
    todo: &LddOf<L::Backend>,
    options: &ReachabilityOptions,
    timing: &Timing,
    progress: &TimeProgress<(usize, SatCount)>,
) -> Result<(LddOf<L::Backend>, LddOf<L::Backend>), MercError> {
    // We only print a message when this step takes a significant amount of time.
    progress.reset();

    let chaining = matches!(
        options.strategy,
        ExplorationStrategy::Chaining | ExplorationStrategy::FixpointChaining
    );
    let fixpoint = matches!(
        options.strategy,
        ExplorationStrategy::Fixpoint | ExplorationStrategy::FixpointChaining
    );
    let detect_deadlocks = options.detect_deadlocks;

    // The order in which the groups are applied; it only matters when groups feed each other.
    let groups = lts.transition_groups();
    let order = if chaining {
        chaining_order(groups)
    } else {
        (0..groups.len()).collect()
    };

    if !fixpoint && !chaining && !detect_deadlocks {
        return step_parallel_groups(ops, groups.len(), relations, todo, timing);
    }

    // Potential deadlocks start as the whole frontier; a state is removed as soon as a group is found
    // that takes it to a successor. Only tracked when requested.
    let mut deadlocks = if detect_deadlocks {
        todo.clone()
    } else {
        ops.empty_set()
    };

    if !fixpoint {
        // Regular breadth-first, or chaining where successors found by earlier groups feed later groups.
        let mut todo1 = if chaining { todo.clone() } else { ops.empty_set() };

        for &i in &order {
            trace!("Learning successors for transition group {}:", i);
            let source = if chaining { todo1.clone() } else { todo.clone() };
            timing.measure(&format!("learn_successors_{}", i), || relations.learn(ops, i, &source))?;

            let relation = relations.relation(i);
            let result = timing.measure("bf_relprod", || {
                ops.relational_successors(&source, &relation, relations.meta(i))
            })?;
            todo1 = timing.measure("bf_union_todo", || ops.union(&todo1, &result))?;

            if detect_deadlocks {
                deadlocks = remove_states_with_successor(ops, &todo1, &relation, relations.meta(i), &deadlocks)?;
            }

            // Only chaining accumulates the frontier across groups; for breadth-first every group
            // starts from `todo` again and the per-iteration progress already covers it.
            if chaining && progress.is_due() {
                progress.print((i, storage.len_cached(&todo1, &mut Default::default())));
            }
        }

        Ok((todo1, deadlocks))
    } else {
        // Fixpoint: apply each group to a fixpoint before the next, optionally re-applying earlier
        // groups (chaining) after every group.
        let mut todo1 = todo.clone();

        for (applied, &i) in order.iter().enumerate() {
            trace!("Learning successors for transition group {}:", i);
            timing.measure(&format!("learn_successors_{}", i), || relations.learn(ops, i, &todo1))?;

            // Apply group i repeatedly until it no longer adds new states.
            let relation = relations.relation(i);
            loop {
                let old = todo1.clone();
                let result = ops.relational_successors(&todo1, &relation, relations.meta(i))?;
                todo1 = ops.union(&todo1, &result)?;
                if todo1 == old {
                    break;
                }

                if progress.is_due() {
                    progress.print((i, storage.len_cached(&todo1, &mut Default::default())));
                }
            }

            if detect_deadlocks {
                deadlocks = remove_states_with_successor(ops, &todo1, &relation, relations.meta(i), &deadlocks)?;
            }

            // Apply all previously learned groups repeatedly until a fixpoint.
            if chaining {
                #[allow(clippy::type_complexity)]
                let applied_relations: Vec<(LddOf<L::Backend>, &LddOf<L::Backend>)> = order[..=applied]
                    .iter()
                    .map(|&j| (relations.relation(j), relations.meta(j)))
                    .collect();
                loop {
                    let old = todo1.clone();
                    for (relation, meta) in &applied_relations {
                        let result = ops.relational_successors(&todo1, relation, meta)?;
                        todo1 = ops.union(&todo1, &result)?;
                    }
                    if todo1 == old {
                        break;
                    }

                    if progress.is_due() {
                        progress.print((i, storage.len_cached(&todo1, &mut Default::default())));
                    }
                }
            }
        }

        Ok((todo1, deadlocks))
    }
}

/// Returns the order in which chaining applies the `groups`: by their top, the first position they
/// read or write, from the deepest to the highest, as saturation fires them bottom-up. The sort is
/// stable, so groups with the same top keep their order. Groups that read and write nothing come
/// last; they cannot add states.
///
/// With chaining every group is applied to the states found by the groups before it. A group only
/// changes the positions from its top on, so applying the groups that start deepest first lets the
/// groups above them work on states that are already closed under the changes below.
fn chaining_order<B: LddBackend, G: TransitionGroup<B>>(groups: &[G]) -> Vec<usize> {
    let top = |group: &G| group.read_indices().iter().chain(group.write_indices()).min().copied();
    let mut order: Vec<usize> = (0..groups.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(top(&groups[i])));
    order
}

/// A breadth-first step that applies the groups in parallel. Every group reads the same `todo`, so
/// all groups learn at the same time, each in parallel itself, and then the relational products of
/// all groups and their unions run as a balanced tree of `join`s
/// ([`LddOps::parallel_union`]).
fn step_parallel_groups<B: LddBackend, T: GroupLearner<B> + Sync, O: LddOps<Ldd = B::Ldd> + ?Sized>(
    ops: &O,
    num_groups: usize,
    relations: &LearnedRelations<'_, B, T>,
    todo: &B::Ldd,
    timing: &Timing,
) -> Result<(B::Ldd, B::Ldd), MercError> {
    let empty = ops.empty_set();
    if num_groups == 0 {
        // Without groups no state has a successor.
        return Ok((empty.clone(), empty));
    }

    if relations.is_learning() {
        timing.measure("pg_learn", || {
            ops.parallel_any(num_groups, &|i| relations.learn(ops, i, todo))
        })?;
    }

    // The relational products of all groups and their union, as a balanced tree.
    let todo1 = timing.measure("pg_relprod_union", || {
        ops.parallel_union(num_groups, &|i| {
            ops.relational_successors(todo, &relations.relation(i), relations.meta(i))
        })
    })?;

    Ok((todo1, empty))
}
