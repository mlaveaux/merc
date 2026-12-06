use crate::LddBackend;
use crate::OxiddBackend;
use crate::SummandGroup;
use crate::SymbolicLPS;
use crate::SymbolicLTS;
use merc_data::DataExpression;
use merc_data::DataVariable;
use merc_data::Mcrl2DataSpecification;
use merc_lts::TransitionLabel;

/// Represents a symbolic LTS encoded by a disjunctive transition relation and a set of states.
pub struct SymbolicLts<L: TransitionLabel, B: LddBackend = OxiddBackend> {
    data_specification: Mcrl2DataSpecification,

    /// The process parameters, in the order used to index the LDD vectors.
    process_parameters: Vec<DataVariable>,
    states: B::Ldd,

    /// A singleton LDD representing the initial state.
    initial_state: B::Ldd,
    summand_groups: Vec<SummandGroup<B>>,

    /// The action labels of the LTS, their position corresponds to the LDD values.
    action_labels: Vec<L>,

    /// The possible values for each process parameter, their position
    /// corresponds to the LDD values.
    parameter_values: Vec<Vec<DataExpression>>,
}

impl<L: TransitionLabel, B: LddBackend> SymbolicLts<L, B> {
    /// Creates a new symbolic LTS.
    ///
    /// `states` is the known state space (pass `initial_state.clone()` when the full set is not
    /// yet known, or provide the reachable set computed by [crate::reachability]).
    ///
    /// # Panics
    ///
    /// Panics if `parameter_values` does not have exactly one entry per process parameter.
    pub fn new(
        data_specification: Mcrl2DataSpecification,
        process_parameters: Vec<DataVariable>,
        states: B::Ldd,
        initial_state: B::Ldd,
        summand_groups: Vec<SummandGroup<B>>,
        action_labels: Vec<L>,
        parameter_values: Vec<Vec<DataExpression>>,
    ) -> Self {
        assert_eq!(
            parameter_values.len(),
            process_parameters.len(),
            "parameter_values must have one entry per process parameter"
        );

        Self {
            data_specification,
            process_parameters,
            states,
            initial_state,
            summand_groups,
            action_labels,
            parameter_values,
        }
    }

    /// Returns the data specification of the LTS.
    pub fn data_specification(&self) -> &Mcrl2DataSpecification {
        &self.data_specification
    }

    /// Returns the process parameters, in the order used to index the LDD vectors.
    pub fn process_parameters(&self) -> &[DataVariable] {
        &self.process_parameters
    }

    pub fn parameter_values(&self) -> &[Vec<DataExpression>] {
        &self.parameter_values
    }

    /// Replaces the state set with `states`, typically the reachable set from
    /// [crate::reachability].
    pub fn set_states(&mut self, states: B::Ldd) {
        self.states = states;
    }
}

impl<L: TransitionLabel, B: LddBackend> SymbolicLPS for SymbolicLts<L, B> {
    type Backend = B;
    type Group = SummandGroup<B>;
    type Learner<'a>
        = crate::NoLearner
    where
        Self: 'a;

    fn initial_state(&self) -> &B::Ldd {
        &self.initial_state
    }

    fn transition_groups(&self) -> &[Self::Group] {
        &self.summand_groups
    }

    fn group_learner<'a>(&'a self, _storage: &'a B) -> Option<crate::NoLearner> {
        None
    }
}

impl<L: TransitionLabel, B: LddBackend> SymbolicLTS for SymbolicLts<L, B> {
    type Label = L;

    fn states(&self) -> &B::Ldd {
        &self.states
    }

    fn action_labels(&self) -> &[L] {
        &self.action_labels
    }

    fn parameter_values(&self) -> &[Vec<DataExpression>] {
        &self.parameter_values
    }
}
