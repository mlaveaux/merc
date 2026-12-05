//! The relations of the transition groups during one exploration run, see [`LearnedRelations`].

use std::fmt;

use oxidd::ldd::LDDManagerRef;
use parking_lot::Mutex;

use merc_utilities::MercError;

use crate::GroupLearner;
use crate::LddBackend;
use crate::LddOps;
use crate::SymbolicLPS;
use crate::TransitionGroup;

/// The relations of the transition groups of a [`SymbolicLPS`] during one exploration run, learned
/// with its [`GroupLearner`] if it has one.
///
/// This is the only place where transitions are learned, for every strategy. Every method takes
/// `&self` and can be called from every worker, also concurrently.
pub(super) struct LearnedRelations<'a, B: LddBackend, T> {
    /// The relational product meta of every group.
    metas: Vec<B::Ldd>,
    state: State<'a, B, T>,
}

enum State<'a, B: LddBackend, T> {
    /// There is no learner: the relations of the groups as given, read without a lock.
    Fixed(Vec<B::Ldd>),

    /// The relations are learned with `learner`.
    Learning {
        learner: &'a T,

        /// Whether the domains are cached: then only the projections that were not learned from
        /// before are learned.
        cached: bool,

        groups: Vec<GroupState<B>>,
    },
}

/// The learning state of one group.
struct GroupState<B: LddBackend> {
    /// The projection meta that selects the read indices of the group from a full state.
    projection: B::Ldd,

    /// The relation and its domain, the projected states whose transitions are in the relation.
    /// They grow together. The domain stays empty when the domains are not cached.
    learned: Mutex<(B::Ldd, B::Ldd)>,
}

impl<'a, B: LddBackend, T: GroupLearner<B>> LearnedRelations<'a, B, T> {
    /// Starts from the relations of the groups of `lts`, learning with `learner` if there is one.
    ///
    /// When `cached` is set, a group remembers the projections of the states it has already learned
    /// from (its *domain*) and only learns the successors of the projections it has not seen before.
    /// Since the relation is projected on the read parameters, a state whose read projection is
    /// already in the domain cannot contribute a transition that is not in the relation yet, so this
    /// does not change the learned relation; it only trades memory for enumeration work.
    pub fn new<L: SymbolicLPS<Backend = B>>(
        storage: &B,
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
                    .map(|group| -> Result<GroupState<B>, MercError> {
                        let read: Vec<usize> = group.read_indices().iter().map(|i| *i as usize).collect();
                        let projection = storage.projection_meta(&read)?;
                        let domain = storage.empty_set();
                        Ok(GroupState {
                            projection,
                            learned: Mutex::new((group.relation().clone(), domain)),
                        })
                    })
                    .collect::<Result<_, _>>()?,
            },
        };

        Ok(Self { metas, state })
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
    pub fn relation(&self, group: usize) -> B::Ldd {
        match &self.state {
            State::Fixed(relations) => relations[group].clone(),
            State::Learning { groups, .. } => groups[group].learned.lock().0.clone(),
        }
    }

    /// Returns the relational product meta of `group`.
    pub fn meta(&self, group: usize) -> &B::Ldd {
        &self.metas[group]
    }

    /// Returns the projection meta that selects the read indices of `group` from a full state, or
    /// `None` when nothing is learned.
    pub fn projection(&self, group: usize) -> Option<&B::Ldd> {
        match &self.state {
            State::Fixed(_) => None,
            State::Learning { groups, .. } => Some(&groups[group].projection),
        }
    }

    /// Learns the transitions of `group` from the full states `states`, see [`Self::learn_projected`].
    pub fn learn<O: LddOps<Ldd = B::Ldd> + ?Sized>(
        &self,
        ops: &O,
        group: usize,
        states: &B::Ldd,
    ) -> Result<bool, MercError> {
        let Some(projection) = self.projection(group) else {
            return Ok(false);
        };
        let projected = ops.project(states, projection)?;
        self.learn_projected(ops, group, &projected)
    }

    /// Learns the transitions of `group` from the projected states `projected` (over the read
    /// indices of the group) and unites them into its relation. With caching, only the projected
    /// states that are not in the domain are learned. Returns whether the relation grew; without a
    /// learner this does nothing and returns `false`.
    pub fn learn_projected<O: LddOps<Ldd = B::Ldd> + ?Sized>(
        &self,
        ops: &O,
        group: usize,
        projected: &B::Ldd,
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

        // The new projected states to learn, which for caching is only the not
        // yet seen values.
        let new = if *cached {
            let domain = state.learned.lock().1.clone();
            ops.difference(projected, &domain)?
        } else {
            projected.clone()
        };

        if ops.is_empty(&new) {
            return Ok(false);
        }

        let transitions = learner.learn(ops, group, &new)?;

        // No lock is held during an LDD operation, which can wait for the pool. When another
        // worker extended the relation in the meantime, unite again with its result. The domain is
        // only extended once the learner succeeded, so a failed call hides no states.
        loop {
            let (relation, domain) = state.learned.lock().clone();
            let grown_relation = ops.union(&relation, &transitions)?;
            let grown_domain = if *cached {
                ops.union(&domain, &new)?
            } else {
                domain.clone()
            };

            let mut learned = state.learned.lock();
            if learned.0 == relation && learned.1 == domain {
                let grew = grown_relation != relation;
                *learned = (grown_relation, grown_domain);
                return Ok(grew);
            }
        }
    }

    /// Returns the groups of `lts` with the relations as they are now.
    pub fn into_groups<L: SymbolicLPS<Backend = B>>(self, lts: &L) -> Vec<ExploredGroup<B>> {
        let relations: Vec<B::Ldd> = match self.state {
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

impl<B: LddBackend> Clone for ExploredGroup<B> {
    fn clone(&self) -> Self {
        Self {
            relation: self.relation.clone(),
            meta: self.meta.clone(),
            read_indices: self.read_indices.clone(),
            write_indices: self.write_indices.clone(),
            action_label_index: self.action_label_index,
        }
    }
}

/// A transition group of a [`SymbolicLPS`] with the relation that exploration learned for it, see
/// [`crate::ReachabilityResult::groups`].
pub struct ExploredGroup<B: LddBackend = LDDManagerRef> {
    relation: B::Ldd,
    meta: B::Ldd,
    read_indices: Vec<u32>,
    write_indices: Vec<u32>,
    action_label_index: Option<usize>,
}

impl<B: LddBackend> TransitionGroup<B> for ExploredGroup<B> {
    fn relation(&self) -> &B::Ldd {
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

    fn meta(&self) -> &B::Ldd {
        &self.meta
    }
}

// The LDDs of a backend need not implement `Debug`, so this cannot be derived.
impl<B: LddBackend> fmt::Debug for ExploredGroup<B> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?} -> {:?}", self.read_indices, self.write_indices)
    }
}
