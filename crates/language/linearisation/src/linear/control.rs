use merc_data::DataExpression;
use merc_data::DataVariable;
use merc_data::SortExpression;
use merc_lowering::lower_pos_literal;
use merc_typecheck::NumberEncoding;

use crate::ControlState;
use crate::normal_form::StateId;
use crate::utilities::Naming;

/// The parameters of a linear process that hold its control state, and the terms that test and
/// set them, in Phase 9. The control states are the equations of the regular specification,
/// numbered from zero, followed by the states for termination.
pub struct ControlEncoding {
    kind: ControlState,
    parameters: Vec<DataVariable>,
    encoding: NumberEncoding,
}

impl ControlEncoding {
    /// The encoding `kind` of the control state of the process `process`, whose parameters have
    /// fresh names from `names`, and whose number literals are in `encoding`.
    pub fn new(kind: ControlState, process: &str, names: &mut Naming, encoding: NumberEncoding) -> Self {
        let parameters = match kind {
            ControlState::Counter => vec![names.control(process, SortExpression::pos())],
        };
        Self {
            kind,
            parameters,
            encoding,
        }
    }

    /// The parameters that hold the control state; their names do not occur in the
    /// specification.
    pub fn control_parameters(&self) -> &[DataVariable] {
        &self.parameters
    }

    /// The condition that the control state is `state`. It is true for exactly one `state`.
    pub fn is_in(&self, state: StateId) -> DataExpression {
        match self.kind {
            ControlState::Counter => DataExpression::equal(
                &SortExpression::pos(),
                &self.parameters[0].clone().into(),
                &self.literal(state),
            ),
        }
    }

    /// The values of the control parameters in `state`, parallel to
    /// [ControlEncoding::control_parameters]; [ControlEncoding::is_in] holds for exactly `state`
    /// after these values are assigned.
    pub fn goto(&self, state: StateId) -> Vec<DataExpression> {
        match self.kind {
            ControlState::Counter => vec![self.literal(state)],
        }
    }

    /// The `Pos` literal `state + 1` of the counter.
    fn literal(&self, state: StateId) -> DataExpression {
        lower_pos_literal(state.value() as u64 + 1, self.encoding)
    }
}
