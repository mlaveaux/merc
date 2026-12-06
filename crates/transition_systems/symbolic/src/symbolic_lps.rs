use std::fmt;

use merc_data::DataVariable;
use merc_utilities::MercError;

use crate::DependencyGraph;
use crate::LddBackend;
use crate::LddOf;
use crate::LddOps;
use crate::OxiddBackend;
use crate::Relation;
use crate::Value;

/// A generic trait for symbolic LDD-based state-space exploration.
///
/// Any type with an initial state and transition groups can be explored via [crate::reachability].
/// The relations of the groups are either given up front ([`TransitionGroup::relation`]), or learned
/// during exploration with the [`GroupLearner`] of [`Self::group_learner`]. Exploration keeps the
/// learned relations itself and returns them in [`crate::ReachabilityResult::groups`], so the
/// relations of the LTS are never changed by exploring it.
pub trait SymbolicLPS {
    /// The LDD implementation that the sets and relations of this LTS live in.
    type Backend: LddBackend;

    /// The transition group type backing this LTS.
    type Group: TransitionGroup<Self::Backend>;

    /// The learner returned by [`Self::group_learner`]; [`NoLearner`] when the relations are fixed.
    type Learner<'a>: GroupLearner<Self::Backend> + Sync
    where
        Self: 'a;

    /// Returns the LDD representing the initial state(s).
    fn initial_state(&self) -> &LddOf<Self::Backend>;

    /// Returns the transition groups.
    fn transition_groups(&self) -> &[Self::Group];

    /// Returns a learner for the transition groups, or `None` when [`TransitionGroup::relation`] is
    /// already the complete relation of every group.
    ///
    /// Called once per exploration run; the learner keeps its per-run state (such as an enumeration
    /// context per worker) for that run. It can be used from every worker of `storage`, also
    /// concurrently and from inside an operation such as saturation.
    fn group_learner<'a>(&'a self, storage: &'a Self::Backend) -> Option<Self::Learner<'a>>;

    /// Computes the dependency graph from the read/write indices of each transition group.
    fn dependency_graph(&self) -> DependencyGraph {
        let relations = self
            .transition_groups()
            .iter()
            .map(|group| {
                Relation::new(
                    group.read_indices().iter().map(|i| *i as usize).collect(),
                    group.write_indices().iter().map(|i| *i as usize).collect(),
                )
            })
            .collect();

        DependencyGraph::new(relations)
    }
}

/// Learns the transitions of the transition groups of a [`SymbolicLPS`] for projected states, see
/// [`SymbolicLPS::group_learner`].
pub trait GroupLearner<B: LddBackend = OxiddBackend> {
    /// Returns the transitions of group `group` from the projected states `projected`, which are
    /// short vectors over the read indices of the group, in the layout of its relation.
    ///
    /// Can be called from inside saturation, on any worker of the backend; `ops` are the operations of the
    /// caller, which are cheapest to use there.
    fn learn(&self, ops: &dyn LddOps<Ldd = B::Ldd>, group: usize, projected: &B::Ldd) -> Result<B::Ldd, MercError>;
}

/// The [`SymbolicLPS::Learner`] of an LTS whose relations are fixed; it has no values, so
/// [`SymbolicLPS::group_learner`] can only return `None`.
pub enum NoLearner {}

impl<B: LddBackend> GroupLearner<B> for NoLearner {
    fn learn(&self, _ops: &dyn LddOps<Ldd = B::Ldd>, _group: usize, _projected: &B::Ldd) -> Result<B::Ldd, MercError> {
        match *self {}
    }
}

/// A single LDD-based transition group for a set of summands (short vector encoding).
pub trait TransitionGroup<B: LddBackend = OxiddBackend>: fmt::Debug {
    /// Returns the transition relation T' -> U' for this summand group, as known before
    /// exploration: the complete relation for a group with a fixed relation, and the empty set for
    /// a group that is learned with a [`GroupLearner`].
    fn relation(&self) -> &B::Ldd;

    /// Returns the read indices for this summand group.
    fn read_indices(&self) -> &[u32];

    /// Returns the write indices for this summand group.
    fn write_indices(&self) -> &[u32];

    /// Returns the action label index for this summand group, if any.
    fn action_label_index(&self) -> Option<usize>;

    /// Returns the meta LDD required to perform the relational product.
    fn meta(&self) -> &B::Ldd;
}

/// A short vector transition relation for a group of summands.
///
/// A short transition vector is part of a transition relation T -> U, where we
/// store T' -> U' with T' being the projection of T on the read parameters and
/// U' the projection of U on the write parameters, as a LDD. Formally,
///
/// (t, u) in (T -> U)  iff  (t', u') in (T' -> U') where t' and u' are the projections
///     of t and u on the read and write parameters respectively.
pub struct SummandGroup<B: LddBackend = OxiddBackend> {
    read_parameters: Vec<DataVariable>,
    read_parameter_indices: Vec<Value>,

    write_parameters: Vec<DataVariable>,
    write_parameter_indices: Vec<Value>,

    relation: B::Ldd,
    meta: B::Ldd,
    action_label_index: usize,
}

impl<B: LddBackend> SummandGroup<B> {
    /// Creates a new summand group.
    ///
    /// Fails if a read or write parameter is not found in `parameters`.
    pub fn new(
        backend: &B,
        parameters: &[DataVariable],
        read_parameters: Vec<DataVariable>,
        write_parameters: Vec<DataVariable>,
        relation: B::Ldd,
    ) -> Result<Self, MercError> {
        // Build (position-in-parameters, variable) pairs, then sort by position so
        // read_parameters[i] always corresponds to read_parameter_indices[i].
        let mut read_pairs: Vec<(Value, DataVariable)> = read_parameters
            .into_iter()
            .map(|var| {
                parameters
                    .iter()
                    .position(|p| p == &var)
                    .ok_or(format!("Cannot find read parameter {var:?}"))
                    .map(|pos| (pos as Value, var))
            })
            .collect::<Result<_, _>>()?;

        let mut write_pairs: Vec<(Value, DataVariable)> = write_parameters
            .into_iter()
            .map(|var| {
                parameters
                    .iter()
                    .position(|p| p == &var)
                    .ok_or(format!("Cannot find write parameter {var:?}"))
                    .map(|pos| (pos as Value, var))
            })
            .collect::<Result<_, _>>()?;

        read_pairs.sort_unstable_by_key(|(idx, _)| *idx);
        write_pairs.sort_unstable_by_key(|(idx, _)| *idx);

        let (read_parameter_indices, read_parameters): (Vec<Value>, Vec<DataVariable>) = read_pairs.into_iter().unzip();
        let (write_parameter_indices, write_parameters): (Vec<Value>, Vec<DataVariable>) =
            write_pairs.into_iter().unzip();

        // The vectors of the relation end with the action label.
        let positions = |indices: &[Value]| indices.iter().map(|i| *i as usize).collect::<Vec<_>>();
        let meta = backend
            .labeled_relation_meta(
                &positions(&read_parameter_indices),
                &positions(&write_parameter_indices),
            )?
            .meta;
        let action_label_index = read_parameters.len() + write_parameters.len();

        Ok(Self {
            read_parameters,
            read_parameter_indices,
            write_parameters,
            write_parameter_indices,
            relation,
            meta,
            action_label_index,
        })
    }

    /// Returns the read parameters for this summand group.
    pub fn read_parameters(&self) -> &[DataVariable] {
        &self.read_parameters
    }

    /// Returns the write parameters for this summand group.
    pub fn write_parameters(&self) -> &[DataVariable] {
        &self.write_parameters
    }
}

impl<B: LddBackend> TransitionGroup<B> for SummandGroup<B> {
    fn relation(&self) -> &B::Ldd {
        &self.relation
    }

    fn meta(&self) -> &B::Ldd {
        &self.meta
    }

    fn read_indices(&self) -> &[u32] {
        &self.read_parameter_indices
    }

    fn write_indices(&self) -> &[u32] {
        &self.write_parameter_indices
    }

    fn action_label_index(&self) -> Option<usize> {
        Some(self.action_label_index)
    }
}

impl<B: LddBackend> fmt::Debug for SummandGroup<B> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:?} -> {:?}",
            self.read_parameter_indices, self.write_parameter_indices
        )
    }
}
