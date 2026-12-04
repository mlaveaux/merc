//! The relations of the transition groups during one exploration run, see [`LearnedRelations`].

use std::fmt;
#[cfg(feature = "metrics")]
use std::sync::atomic::AtomicU64;
#[cfg(feature = "metrics")]
use std::sync::atomic::Ordering;
#[cfg(feature = "metrics")]
use std::time::Duration;
#[cfg(feature = "metrics")]
use std::time::Instant;

#[cfg(feature = "metrics")]
use log::info;
#[cfg(feature = "metrics")]
use merc_io::LargeFormatter;

use oxidd::Function;
use oxidd::Manager;
use oxidd::ManagerRef;
use oxidd::ldd::LDDFunction;
use oxidd::ldd::LDDManagerRef;
use oxidd_rules_ldd::LDDTerminal;
use parking_lot::Mutex;

use merc_utilities::MercError;

use crate::GroupLearner;
use crate::SymbolicLPS;
use crate::TransitionGroup;
use crate::ldd::LddManager;

/// The relations of the transition groups of a [`SymbolicLPS`] during one exploration run, learned
/// with its [`GroupLearner`] if it has one.
///
/// This is the only place where transitions are learned, for every strategy. Every method takes
/// `&self` and can be called from every worker, also concurrently.
pub(super) struct LearnedRelations<'a, T> {
    /// The relational product meta of every group.
    metas: Vec<LDDFunction>,
    state: State<'a, T>,
}

enum State<'a, T> {
    /// There is no learner: the relations of the groups as given, read without a lock.
    Fixed(Vec<LDDFunction>),

    /// The relations are learned with `learner`.
    Learning {
        learner: &'a T,

        /// Whether the domains are cached: then only the projections that were not learned from
        /// before are learned.
        cached: bool,

        groups: Vec<GroupState>,
    },
}

/// The learning state of one group.
struct GroupState {
    /// The projection meta that selects the read indices of the group from a full state.
    projection: LDDFunction,

    /// The relation and its domain, the projected states whose transitions are in the relation.
    /// They grow together. The domain stays empty when the domains are not cached.
    learned: Mutex<(LDDFunction, LDDFunction)>,

    #[cfg(feature = "metrics")]
    stats: LearnStats,
}

/// What learning did for one group since the counters were last printed, see
/// [`LearnedRelations::print_learn_stats`].
#[cfg(feature = "metrics")]
#[derive(Default)]
struct LearnStats {
    /// The projected sets offered to [`LearnedRelations::learn_projected`].
    projected: AtomicU64,

    /// Of those, the ones contained in the domain, so that nothing was learned.
    known: AtomicU64,

    /// Of those, the ones that grew the relation; the others only grew the domain.
    grew: AtomicU64,

    /// The time spent computing the projections, minus the domain when it is cached, see
    /// [`LearnedRelations::record_projection`].
    project_ns: AtomicU64,

    /// The time spent subtracting the domain.
    diff_ns: AtomicU64,

    /// The time spent in the learner.
    learn_ns: AtomicU64,

    /// The time spent uniting the learned transitions into the relation and the domain.
    union_ns: AtomicU64,
}

#[cfg(feature = "metrics")]
impl LearnStats {
    /// Returns the counters and resets them: projected, known, grew and the four times.
    fn take(&self) -> [u64; 7] {
        [
            &self.projected,
            &self.known,
            &self.grew,
            &self.project_ns,
            &self.diff_ns,
            &self.learn_ns,
            &self.union_ns,
        ]
        .map(|counter| counter.swap(0, Ordering::Relaxed))
    }
}

/// Adds the time since `start` to `counter`.
#[cfg(feature = "metrics")]
fn add_elapsed(counter: &AtomicU64, start: Instant) {
    counter.fetch_add(start.elapsed().as_nanos() as u64, Ordering::Relaxed);
}

impl<'a, T: GroupLearner> LearnedRelations<'a, T> {
    /// Starts from the relations of the groups of `lts`, learning with `learner` if there is one.
    ///
    /// When `cached` is set, a group remembers the projections of the states it has already learned
    /// from (its *domain*) and only learns the successors of the projections it has not seen before.
    /// Since the relation is projected on the read parameters, a state whose read projection is
    /// already in the domain cannot contribute a transition that is not in the relation yet, so this
    /// does not change the learned relation; it only trades memory for enumeration work.
    pub fn new<L: SymbolicLPS>(
        storage: &LDDManagerRef,
        lts: &L,
        learner: Option<&'a T>,
        cached: bool,
    ) -> Result<Self, MercError> {
        let groups = lts.transition_groups();
        let metas = groups.iter().map(|group| group.meta().clone()).collect();

        let state = match learner {
            None => State::Fixed(groups.iter().map(|group| group.relation().clone()).collect()),
            Some(learner) => State::Learning {
                learner,
                cached,
                groups: groups
                    .iter()
                    .map(|group| -> Result<GroupState, MercError> {
                        let (projection, domain) = storage.with_manager_shared(|m| -> Result<_, MercError> {
                            Ok((
                                LDDFunction::projection_meta(m, group.read_indices())?,
                                LDDFunction::empty_set(m),
                            ))
                        })?;
                        Ok(GroupState {
                            projection,
                            learned: Mutex::new((group.relation().clone(), domain)),
                            #[cfg(feature = "metrics")]
                            stats: LearnStats::default(),
                        })
                    })
                    .collect::<Result<_, _>>()?,
            },
        };

        Ok(Self { metas, state })
    }

    /// Returns the relations learned so far as fixed relations, which learn nothing more and are
    /// read without a lock. Learning continues in `self`.
    pub fn freeze(&self) -> Self {
        Self {
            metas: self.metas.clone(),
            state: State::Fixed((0..self.metas.len()).map(|group| self.relation(group)).collect()),
        }
    }

    /// Returns whether the relations are learned, i.e. whether there is a learner.
    pub fn is_learning(&self) -> bool {
        matches!(self.state, State::Learning { .. })
    }

    /// Returns whether the domains are cached. Without a learner nothing is learned, so this is
    /// trivially `true`.
    pub fn is_cached(&self) -> bool {
        match &self.state {
            State::Fixed(_) => true,
            State::Learning { cached, .. } => *cached,
        }
    }

    /// Returns the current relation of `group`.
    pub fn relation(&self, group: usize) -> LDDFunction {
        match &self.state {
            State::Fixed(relations) => relations[group].clone(),
            State::Learning { groups, .. } => groups[group].learned.lock().0.clone(),
        }
    }

    /// Returns the relational product meta of `group`.
    pub fn meta(&self, group: usize) -> &LDDFunction {
        &self.metas[group]
    }

    /// Returns the projection meta that selects the read indices of `group` from a full state, or
    /// `None` when nothing is learned.
    pub fn projection(&self, group: usize) -> Option<&LDDFunction> {
        match &self.state {
            State::Fixed(_) => None,
            State::Learning { groups, .. } => Some(&groups[group].projection),
        }
    }

    /// Learns the transitions of `group` from the full states `states`, see [`Self::learn_projected`].
    pub fn learn(&self, group: usize, states: &LDDFunction) -> Result<bool, MercError> {
        let Some(projection) = self.projection(group) else {
            return Ok(false);
        };
        states.with_manager_shared(|manager, states| {
            #[cfg(feature = "metrics")]
            let start = Instant::now();
            let projected = LDDFunction::project_edge(manager, states, projection.as_edge(manager))?;
            #[cfg(feature = "metrics")]
            self.record_projection(group, start.elapsed());
            self.learn_projected(manager, group, &projected)
        })
    }

    /// Adds `elapsed`, the time spent projecting a set for `group`, to its statistics.
    #[cfg(feature = "metrics")]
    pub fn record_projection(&self, group: usize, elapsed: Duration) {
        if let State::Learning { groups, .. } = &self.state {
            groups[group]
                .stats
                .project_ns
                .fetch_add(elapsed.as_nanos() as u64, Ordering::Relaxed);
        }
    }

    /// Prints what learning did since the last call, in total and for the groups that took the most
    /// time, and resets the counters.
    #[cfg(feature = "metrics")]
    pub fn print_learn_stats(&self) {
        let State::Learning { groups, .. } = &self.state else {
            return;
        };

        let mut per_group: Vec<(usize, [u64; 7])> = groups.iter().map(|state| state.stats.take()).enumerate().collect();
        let mut total = [0u64; 7];
        for (_, stats) in &per_group {
            for (sum, value) in total.iter_mut().zip(stats) {
                *sum += value;
            }
        }

        let line = |stats: &[u64; 7]| {
            format!(
                "projected {}, known {}, grew {}; ms: project {}, diff {}, learn {}, union {}",
                LargeFormatter(stats[0]),
                LargeFormatter(stats[1]),
                LargeFormatter(stats[2]),
                stats[3] / 1_000_000,
                stats[4] / 1_000_000,
                stats[5] / 1_000_000,
                stats[6] / 1_000_000,
            )
        };
        info!("learning: {}", line(&total));

        per_group.sort_by_key(|(_, stats)| std::cmp::Reverse(stats[3..].iter().sum::<u64>()));
        for (group, stats) in per_group.iter().take(5).filter(|(_, stats)| stats[0] > 0) {
            info!("learning group {group}: {}", line(stats));
        }
    }

    /// Learns the transitions of `group` from the projected states `projected` (over the read
    /// indices of the group) and unites them into its relation. With caching, only the projected
    /// states that are not in the domain are learned. Returns whether the relation grew; without a
    /// learner this does nothing and returns `false`. The set operations use `manager`, which must
    /// be the manager of `projected`.
    pub fn learn_projected(
        &self,
        manager: &LddManager<'_>,
        group: usize,
        projected: &LDDFunction,
    ) -> Result<bool, MercError> {
        let State::Learning {
            learner,
            cached,
            groups,
        } = &self.state
        else {
            return Ok(false);
        };

        let state = &groups[group];
        #[cfg(feature = "metrics")]
        state.stats.projected.fetch_add(1, Ordering::Relaxed);

        // The new projected states to learn, which for caching is only the not
        // yet seen values.
        #[cfg(feature = "metrics")]
        let start = Instant::now();
        let new = if *cached {
            let domain = state.learned.lock().1.clone();
            LDDFunction::diff_edge(manager, 0, projected.as_edge(manager), domain.as_edge(manager))?
        } else {
            projected.clone()
        };
        #[cfg(feature = "metrics")]
        add_elapsed(&state.stats.diff_ns, start);

        if manager.get_node(new.as_edge(manager)).is_terminal(&LDDTerminal::Empty) {
            #[cfg(feature = "metrics")]
            state.stats.known.fetch_add(1, Ordering::Relaxed);
            return Ok(false);
        }

        #[cfg(feature = "metrics")]
        let start = Instant::now();
        let transitions = learner.learn(group, &new)?;
        #[cfg(feature = "metrics")]
        add_elapsed(&state.stats.learn_ns, start);

        #[cfg(feature = "metrics")]
        let start = Instant::now();

        // No lock is held during an LDD operation, which can wait for the pool. When another
        // worker extended the relation in the meantime, unite again with its result. The domain is
        // only extended once the learner succeeded, so a failed call hides no states.
        loop {
            let (relation, domain) = state.learned.lock().clone();
            let grown_relation =
                LDDFunction::union_edge(manager, 0, relation.as_edge(manager), transitions.as_edge(manager))?;
            let grown_domain = if *cached {
                LDDFunction::union_edge(manager, 0, domain.as_edge(manager), new.as_edge(manager))?
            } else {
                domain.clone()
            };

            let mut learned = state.learned.lock();
            if learned.0 == relation && learned.1 == domain {
                let grew = grown_relation != relation;
                *learned = (grown_relation, grown_domain);
                #[cfg(feature = "metrics")]
                {
                    add_elapsed(&state.stats.union_ns, start);
                    if grew {
                        state.stats.grew.fetch_add(1, Ordering::Relaxed);
                    }
                }
                return Ok(grew);
            }
        }
    }

    /// Returns the groups of `lts` with the relations as they are now.
    pub fn into_groups<L: SymbolicLPS>(self, lts: &L) -> Vec<ExploredGroup> {
        let relations: Vec<LDDFunction> = match self.state {
            State::Fixed(relations) => relations,
            State::Learning { groups, .. } => groups.into_iter().map(|state| state.learned.into_inner().0).collect(),
        };

        lts.transition_groups()
            .iter()
            .zip(relations)
            .zip(self.metas)
            .map(|((group, relation), meta)| ExploredGroup {
                relation,
                meta,
                read_indices: group.read_indices().to_vec(),
                write_indices: group.write_indices().to_vec(),
                action_label_index: group.action_label_index(),
            })
            .collect()
    }
}

/// A transition group of a [`SymbolicLPS`] with the relation that exploration learned for it, see
/// [`crate::ReachabilityResult::groups`].
#[derive(Clone)]
pub struct ExploredGroup {
    relation: LDDFunction,
    meta: LDDFunction,
    read_indices: Vec<u32>,
    write_indices: Vec<u32>,
    action_label_index: Option<usize>,
}

impl TransitionGroup for ExploredGroup {
    fn relation(&self) -> &LDDFunction {
        &self.relation
    }

    fn read_indices(&self) -> &[u32] {
        &self.read_indices
    }

    fn write_indices(&self) -> &[u32] {
        &self.write_indices
    }

    fn action_label_index(&self) -> Option<usize> {
        self.action_label_index
    }

    fn meta(&self) -> &LDDFunction {
        &self.meta
    }
}

// `LDDFunction` does not implement `Debug`, so this cannot be derived.
impl fmt::Debug for ExploredGroup {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?} -> {:?}", self.read_indices, self.write_indices)
    }
}
