use std::ops::ControlFlow;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::Duration;

use log::info;
use parking_lot::Mutex;

use merc_io::TimeProgress;
use merc_utilities::MercError;
use merc_utilities::Timing;

use crate::GroupLearner;
use crate::LddBackend;
use crate::LddOf;
use crate::LddOps;
use crate::OpsWork;
use crate::SaturationEvent;
use crate::SymbolicLPS;
use crate::TransitionGroup;

use super::Explored;
use super::LearnedRelations;
use super::ReachabilityOptions;
use super::remove_states_with_successor;

/// Saturation (van Dijk, Meijer, van de Pol, *Multi-core on-the-fly
/// saturation*, TACAS 2019), with the transition relations learned inside the
/// saturation call.
///
/// Before saturation fires a group's relation on a node at the group's top
/// position, the group learns the transitions of the projections of that node
/// that it has not learned yet, see [`OnTheFly`]. A result that saturation
/// memoized before a relation grew misses the new transitions, so the call is
/// repeated, with a new epoch, until a pass neither changes the states nor
/// learns a transition.
///
/// Saturation runs on the manager's worker pool and learns from every worker
/// through `relations`, which must cache the domains: without it, a group would
/// enumerate the same projections at every node. One iteration of
/// `on_iteration` is one pass.
pub(super) fn saturation_reachability<L, T, F>(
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
    if !storage.supports_saturation() {
        return Err("the LDD backend does not support the saturation strategy".into());
    }

    assert!(
        relations.is_cached(),
        "saturation requires the learned relations to cache their domains"
    );

    let progress = TimeProgress::new(
        |(pass, num_of_states)| {
            info!("explored {} state(s) after {} pass(es)", num_of_states, pass);
        },
        1,
    );

    let (events, event_groups) = saturation_events(storage, lts, relations);

    // The groups without an event read and write nothing. They cannot add states, but their
    // transitions (self-loops) belong to the relation, so they are learned outside saturation.
    let without_event: Vec<usize> = (0..lts.transition_groups().len())
        .filter(|group| !event_groups.iter().any(|event| event.group == *group))
        .collect();

    // The largest set of states that saturation has built so far: its node at the first level, which
    // saturation reports every time a round of firing grows it, see `saturation_pass`. A pass can take
    // long, so a thread of its own reports its size once per second.
    let root: Mutex<Option<LddOf<L::Backend>>> = Mutex::new(None);
    let done = AtomicBool::new(false);

    std::thread::scope(|scope| {
        let reporter = scope.spawn(|| {
            // Counting is incremental: the cache keeps the counts of the nodes that did not change.
            let mut len_cache = <<L::Backend as LddBackend>::LenCache>::default();
            loop {
                std::thread::park_timeout(Duration::from_secs(1));
                if done.load(Ordering::Relaxed) {
                    break;
                }
                if let Some(root) = root.lock().clone() {
                    info!(
                        "explored at least {} state(s)",
                        storage.len_cached(&root, &mut len_cache)
                    );
                }
            }
        });

        let result = timing.measure("reachability", || {
            let mut states = lts.initial_state().clone();
            let mut pass = 0;
            let mut complete = true;
            let mut len_cache = <<L::Backend as LddBackend>::LenCache>::default();

            loop {
                // Such a group projects every state onto the empty vector, so with the cached domain it
                // learns at most once. The manager is acquired once for the whole pass.
                pass += 1;
                let (next, grew) = storage.with_ops(PassWork {
                    relations,
                    without_event: &without_event,
                    events: &events,
                    event_groups: &event_groups,
                    states: &states,
                    root: &root,
                })?;

                let changed = next != states;
                states = next;
                if !changed && !grew && pass > 1 {
                    break;
                }

                if progress.is_due() {
                    progress.print((pass, storage.len_cached(&states, &mut len_cache)));
                }

                storage.log_statistics();

                if on_iteration(pass, &states).is_break() {
                    // Whether `states` is closed is only known after a pass that learns nothing.
                    complete = false;
                    break;
                }
            }

            info!("saturation finished after {pass} pass(es)");

            let deadlocks = if !options.detect_deadlocks {
                None
            } else if !complete {
                // The relations only cover the states that were learned from so far, so every state
                // that was not would show up as a deadlock. Nothing is reported instead.
                Some(storage.empty_set())
            } else {
                // The last pass learned at every group's top position for all reachable states, so the
                // relations are complete for them.
                info!("checking for deadlocks");
                Some(storage.with_ops(DeadlockWork {
                    relations,
                    num_groups: lts.transition_groups().len(),
                    states: &states,
                })?)
            };

            Ok(Explored {
                states,
                deadlocks,
                complete,
            })
        });

        done.store(true, Ordering::Relaxed);
        reporter.thread().unpark();
        result
    })
}

/// One pass of saturation, that runs with the operations of the backend, see [`saturation_pass`].
struct PassWork<'a, B: LddBackend, T> {
    relations: &'a LearnedRelations<'a, B, T>,
    without_event: &'a [usize],
    events: &'a [SaturationEvent<B::Ldd>],
    event_groups: &'a [EventGroup<B>],
    states: &'a B::Ldd,
    root: &'a Mutex<Option<B::Ldd>>,
}

impl<B: LddBackend, T: GroupLearner<B> + Sync> OpsWork<B> for PassWork<'_, B, T> {
    type Output = Result<(B::Ldd, bool), MercError>;

    fn run<O: LddOps<Ldd = B::Ldd>>(self, ops: &O) -> Self::Output {
        let mut grew = false;
        for &group in self.without_event {
            grew |= self.relations.learn(ops, group, self.states)?;
        }
        let (next, grew_saturating) = saturation_pass(
            ops,
            self.relations,
            self.events,
            self.event_groups,
            self.states,
            self.root,
        )?;
        Ok((next, grew || grew_saturating))
    }
}

/// Removes the states with a successor in any group from the reachable `states`, with the operations of the backend.
struct DeadlockWork<'a, B: LddBackend, T> {
    relations: &'a LearnedRelations<'a, B, T>,
    num_groups: usize,
    states: &'a B::Ldd,
}

impl<B: LddBackend, T: GroupLearner<B> + Sync> OpsWork<B> for DeadlockWork<'_, B, T> {
    type Output = Result<B::Ldd, MercError>;

    fn run<O: LddOps<Ldd = B::Ldd>>(self, ops: &O) -> Self::Output {
        let mut candidates = self.states.clone();
        for group in 0..self.num_groups {
            candidates = remove_states_with_successor(
                ops,
                self.states,
                &self.relations.relation(group),
                self.relations.meta(group),
                &candidates,
            )?;
        }
        Ok(candidates)
    }
}

/// Saturates `states` once, learning on the fly. Returns the result and whether a relation grew.
fn saturation_pass<B: LddBackend, T: GroupLearner<B> + Sync, O: LddOps<Ldd = B::Ldd> + ?Sized>(
    ops: &O,
    relations: &LearnedRelations<'_, B, T>,
    events: &[SaturationEvent<B::Ldd>],
    event_groups: &[EventGroup<B>],
    states: &B::Ldd,
    root: &Mutex<Option<B::Ldd>>,
) -> Result<(B::Ldd, bool), MercError> {
    // Saturation asks for the relations from every worker of the backend.
    let on_the_fly = OnTheFly {
        ops,
        relations,
        events: event_groups,
        grew: AtomicBool::new(false),
    };
    // A node at the first level is a set of reachable states, and the reported ones only grow.
    let result = ops.saturate(
        states,
        events,
        &|event, set| on_the_fly.relation_for(event, set),
        Some(&|set| *root.lock() = Some(set.clone())),
    )?;
    Ok((result, on_the_fly.grew.into_inner()))
}

/// The group of a saturation event, and what it learns with.
struct EventGroup<B: LddBackend> {
    /// The index of the group of the event.
    group: usize,

    /// The projection of a set at the event's top position onto the group's read positions, or
    /// `None` when the group reads nothing or nothing is learned.
    projection_at_top: Option<B::Ldd>,
}

/// Returns the saturation events of `lts`'s transition groups, and for every event its group. A
/// group that neither reads nor writes any position is skipped: its relation is the identity, so it
/// cannot add states.
#[allow(clippy::type_complexity)]
fn saturation_events<L: SymbolicLPS, T: GroupLearner<L::Backend>>(
    storage: &L::Backend,
    lts: &L,
    relations: &LearnedRelations<'_, L::Backend, T>,
) -> (Vec<SaturationEvent<LddOf<L::Backend>>>, Vec<EventGroup<L::Backend>>) {
    let graph = lts.dependency_graph();
    lts.transition_groups()
        .iter()
        .zip(graph.relations())
        .enumerate()
        .filter_map(|(group, (transition, relation))| {
            let top = relation.top()?;
            let event = SaturationEvent {
                meta: transition.meta().clone(),
                top,
            };
            let projection_at_top = relations
                .projection(group)
                .filter(|_| !transition.read_indices().is_empty())
                .map(|projection| descend(storage, projection, top));
            Some((
                event,
                EventGroup {
                    group,
                    projection_at_top,
                },
            ))
        })
        .unzip()
}

/// Returns `ldd` descended `levels` times along its first `down` edges, which for a projection meta
/// LDD is the projection from position `levels` on.
fn descend<B: LddBackend>(storage: &B, ldd: &B::Ldd, levels: usize) -> B::Ldd {
    let mut result = ldd.clone();
    for _ in 0..levels {
        let (_, down, _) = storage
            .node(&result)
            .expect("a meta LDD covers every position up to its last one");
        result = down;
    }
    result
}

/// Provides the relations of the saturation events to [`LddBackend::saturate`], learning the
/// relations of their groups for the nodes the events are about to fire on, see
/// [`Self::relation_for`]. It is `Sync` when the group learner is.
struct OnTheFly<'r, 'a, B: LddBackend, T, O: ?Sized> {
    ops: &'r O,
    relations: &'r LearnedRelations<'a, B, T>,
    events: &'r [EventGroup<B>],

    /// Whether a relation grew during the call.
    grew: AtomicBool,
}

impl<B: LddBackend, T: GroupLearner<B>, O: LddOps<Ldd = B::Ldd> + ?Sized> OnTheFly<'_, '_, B, T, O> {
    /// Learns the transitions of `event`'s group for the vectors of `set`, which start at the
    /// event's top position, and returns the group's relation. Called by saturation right before
    /// the event fires on `set`; an error stops saturation.
    fn relation_for(&self, event: usize, set: &B::Ldd) -> Result<B::Ldd, MercError> {
        let state = &self.events[event];

        if self.relations.is_learning() && self.try_learn(state, set)? {
            self.grew.store(true, Ordering::Relaxed);
        }
        Ok(self.relations.relation(state.group))
    }

    /// Learns the transitions of the group of `state` for the vectors of `set`, which start at the
    /// event's top position. Returns whether the relation grew.
    fn try_learn(&self, state: &EventGroup<B>, set: &B::Ldd) -> Result<bool, MercError> {
        let projected = match &state.projection_at_top {
            Some(projection) => self.ops.project(set, projection)?,
            None if self.ops.is_empty(set) => return Ok(false),
            None => self.ops.empty_vector(),
        };
        self.relations.learn_projected(self.ops, state.group, &projected)
    }
}
