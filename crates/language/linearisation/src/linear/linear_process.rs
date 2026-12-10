use ahash::AHashSet;
use itertools::Itertools;
use merc_data::DataExpression;
use merc_data::DataVariable;
use merc_lps::ActionLabel;
use merc_lps::ActionSummand;
use merc_lps::DeadlockSummand;

use crate::utilities::is_sorted;

/// The name of the action that signals successful termination, as in `mcrl22lps`.
pub const TERMINATE: &str = "Terminate";

/// One linear process, without the specification around it: the result of Phases 9 to 11 for a
/// component, and of Phase 10 for the operators above it.
#[derive(Clone, Debug)]
pub struct LinearProcess {
    pub parameters: Vec<DataVariable>,
    pub action_summands: Vec<ActionSummand>,
    pub deadlock_summands: Vec<DeadlockSummand>,
    pub initial_state: Vec<DataExpression>,
    /// Global variables that stand for the initial value of a parameter whose sort has no
    /// representative value.
    pub dont_care: Vec<DataVariable>,
    /// The label of the action that signals successful termination, if the process can
    /// terminate.
    pub terminate: Option<ActionLabel>,
}

impl LinearProcess {
    /// The linear process with the given parameters, action summands and initial state, and no
    /// deadlock summands.
    ///
    /// # Preconditions
    ///
    /// The result is well formed, see [LinearProcess::is_well_formed].
    pub fn new(
        parameters: Vec<DataVariable>,
        action_summands: Vec<ActionSummand>,
        initial_state: Vec<DataExpression>,
        dont_care: Vec<DataVariable>,
        terminate: Option<ActionLabel>,
    ) -> Self {
        let process = Self {
            parameters,
            action_summands,
            deadlock_summands: Vec::new(),
            initial_state,
            dont_care,
            terminate,
        };
        debug_assert!(process.is_well_formed(), "the linear process is not well formed");
        process
    }

    /// This process with `action_summands` instead of its action summands.
    ///
    /// # Preconditions
    ///
    /// The result is well formed, see [LinearProcess::is_well_formed].
    pub fn with_action_summands(self, action_summands: Vec<ActionSummand>) -> Self {
        let process = Self {
            action_summands,
            ..self
        };
        debug_assert!(process.is_well_formed(), "the linear process is not well formed");
        process
    }

    /// Returns true iff every next state and the initial state have a value for every parameter,
    /// the summation variables of a summand are distinct from each other and from the
    /// parameters, and every multi-action is untimed and sorted.
    pub fn is_well_formed(&self) -> bool {
        let parameters: AHashSet<&str> = self.parameters.iter().map(DataVariable::name).collect();
        self.initial_state.len() == self.parameters.len()
            && parameters.len() == self.parameters.len()
            && self.action_summands.iter().all(|summand| {
                summand.next_state.len() == self.parameters.len()
                    && summand.action.time.is_none()
                    && is_sorted(&summand.action)
                    && summand
                        .summation_variables
                        .iter()
                        .all(|variable| !parameters.contains(variable.name()))
                    && summand.summation_variables.iter().map(DataVariable::name).all_unique()
            })
    }
}
