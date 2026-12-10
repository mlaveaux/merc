use merc_aterm::ATermString;
use merc_data::DataExpression;
use merc_data::DataVariable;
use merc_data::Mcrl2DataSpecification;
use merc_data::is_closed;
use merc_lps::Action;
use merc_lps::ActionLabel;
use merc_lps::ActionSummand;
use merc_lps::MultiAction;
use merc_lps::transformations::RepresentativeGenerator;

use crate::LineariseOptions;
use crate::linear::ControlEncoding;
use crate::linear::LinearProcess;
use crate::linear::ParameterLayout;
use crate::linear::TERMINATE;
use crate::normal_form::RegularSpecification;
use crate::normal_form::StateId;
use crate::utilities::Naming;
use crate::utilities::Simplifier;
use crate::utilities::sorted;

/// The linear process of `spec`, whose control state is encoded by `control`.
///
/// - The parameters are the control parameters, followed by the parameters of the equations. With
///   [LineariseOptions::share_parameters], equations share a parameter when it has the same name
///   and sort.
/// - A summand of the equation in control state `k` is guarded by `control.is_in(k)`. It moves to
///   the control state of its next process instance and assigns that equation's parameters. With
///   [LineariseOptions::reset_parameters], it resets every other parameter to a representative
///   value of its sort, so that stale values do not enlarge the state space.
/// - Successful termination is made explicit, as `mcrl22lps` does: a summand after which the
///   process terminates moves to a control state that can only do the action `Terminate`, after
///   which the process deadlocks.
///
/// The termination encoding is the toolset's, not FSAlib's, which keeps successful termination as
/// terminating summands (`LPE.terminatingSummands`); FSAlib plans to relate the two through an
/// encoding of termination as a `Terminate` step.
///
/// Phase 9 of the linearisation.
///
/// # Preconditions
///
/// `spec` is regular and consistent ([RegularSpecification::is_consistent]), the summation
/// variables of a summand are distinct, and `control` has fresh names.
///
/// # Postconditions
///
/// The result is well formed ([LinearProcess::is_well_formed]), and strongly bisimilar to the
/// termination encoding of `spec`.
pub fn to_linear_process(
    spec: &RegularSpecification,
    control: &ControlEncoding,
    data_specification: &Mcrl2DataSpecification,
    options: &LineariseOptions,
    names: &mut Naming,
    simplifier: Simplifier,
) -> LinearProcess {
    debug_assert!(spec.is_consistent(), "the regular specification is not consistent");
    let layout = ParameterLayout::new(
        control.control_parameters(),
        spec.equations
            .iter()
            .map(|equation| (equation.name.as_str(), equation.parameters.as_slice())),
        options.share_parameters,
        names,
    );
    let parameters = layout.parameters.clone();

    let control_count = control.control_parameters().len();
    let mut representatives = RepresentativeGenerator::new(data_specification);

    // The initial value of every parameter other than the control parameters: the initial value
    // of the first equation's parameter that it stores, and otherwise a representative of its
    // sort, or none when the sort has none.
    let mut initial: Vec<Option<DataExpression>> = parameters[control_count..]
        .iter()
        .map(|parameter| representatives.representative(&parameter.sort().protect()))
        .collect();
    for (position, value) in layout.positions[0].iter().zip(&spec.initial) {
        initial[*position - control_count] = Some(value.clone());
    }
    // The value that a parameter is reset to: its initial value when that is closed, so that a
    // parameter that is constant stays constant for constant elimination, and otherwise a
    // representative of its sort. Either is a fixed value, which identifies the states that only
    // differ in a parameter that is not used.
    let resets: Vec<Option<DataExpression>> = initial
        .iter()
        .zip(&parameters[control_count..])
        .map(|(value, parameter)| match value {
            Some(value) if is_closed(value) => Some(value.clone()),
            _ => representatives.representative(&parameter.sort().protect()),
        })
        .collect();
    // The value of every parameter after a summand that moves to `state`, before the values of
    // that state's equation are filled in: its reset value if `reset`, and unchanged otherwise.
    let goto = |state: StateId, reset: bool| -> Vec<Option<DataExpression>> {
        control
            .goto(state)
            .into_iter()
            .map(Some)
            .chain(resets.iter().map(|value| if reset { value.clone() } else { None }))
            .collect()
    };
    let reset = options.reset_parameters;

    // The control state that can only terminate, and the one after termination.
    let terminating = StateId::new(spec.equations.len());
    let terminated = StateId::new(spec.equations.len() + 1);
    let mut terminates = false;
    let mut action_summands = Vec::new();
    for (state, equation) in spec.equations.iter().enumerate() {
        let state = StateId::new(state);
        for summand in &equation.summands {
            // Rename the summation variables apart from the parameters.
            let mut sigma = layout.renamings[state].clone();
            let summation_variables: Vec<DataVariable> = summand
                .summation_variables
                .iter()
                .map(|variable| {
                    if layout.contains_name(variable.name()) {
                        let fresh = names.variable(variable, &equation.name);
                        sigma.insert(variable.clone(), fresh.clone().into());
                        fresh
                    } else {
                        variable.clone()
                    }
                })
                .collect();

            let condition = sigma.apply(&summand.condition, names);
            let condition = simplifier.and(&control.is_in(state), &condition);
            let actions = summand
                .action
                .actions
                .iter()
                .map(|action| sigma.apply_action(action, names))
                .collect();

            let next_state = match &summand.next {
                Some(call) => {
                    let mut values = goto(call.process, reset);
                    for (position, argument) in layout.positions[call.process].iter().zip(&call.arguments) {
                        values[*position] = Some(sigma.apply(argument, names));
                    }
                    values
                }
                None => {
                    terminates = true;
                    goto(terminating, reset)
                }
            };

            action_summands.push(ActionSummand::new(
                summation_variables,
                condition,
                sorted(MultiAction::untimed(actions)),
                unchanged_unassigned(next_state, &parameters),
            ));
        }
    }

    let terminate = terminates.then(|| {
        let label = ActionLabel::new(ATermString::new(TERMINATE), Vec::new());
        action_summands.push(ActionSummand::new(
            Vec::new(),
            control.is_in(terminating),
            MultiAction::untimed(vec![Action::new(label.clone(), Vec::new())]),
            unchanged_unassigned(goto(terminated, reset), &parameters),
        ));
        label
    });

    // The initial state is that of the first equation, with its initial values. Every parameter
    // needs a value here.
    let mut dont_care = Vec::new();
    let initial_state = control
        .goto(StateId::new(0))
        .into_iter()
        .map(Some)
        .chain(initial)
        .zip(&parameters)
        .map(|(value, parameter)| {
            value.unwrap_or_else(|| {
                let variable = names.dont_care(parameter);
                dont_care.push(variable.clone());
                variable.into()
            })
        })
        .collect();

    LinearProcess::new(parameters, action_summands, initial_state, dont_care, terminate)
}

/// `values` without the assignments of parameters to themselves.
fn unchanged_unassigned(
    values: Vec<Option<DataExpression>>,
    parameters: &[DataVariable],
) -> Vec<Option<DataExpression>> {
    values
        .into_iter()
        .zip(parameters)
        .map(|(value, parameter)| value.filter(|value| *value != DataExpression::from(parameter.clone())))
        .collect()
}
