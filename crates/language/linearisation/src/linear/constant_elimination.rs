use ahash::AHashSet;
use merc_data::DataExpression;
use merc_lps::ActionSummand;
use merc_sabre::RewriteEngine;

use crate::linear::LinearProcess;
use crate::utilities::ConditionRewriter;
use crate::utilities::Naming;
use crate::utilities::Simplifier;
use crate::utilities::Substitution;
use crate::utilities::free_variables;
use crate::utilities::sort_actions;

/// `process` without the parameters that keep their initial value in every reachable state,
/// which are replaced by that value, as `mcrl22lps` does unless `--no-constelm` is given.
///
/// A parameter is constant when its initial value is closed, and every summand whose condition
/// is not `false` leaves it unchanged or assigns it a value that equals its initial value, both
/// once the constant parameters are replaced by their values. The constant parameters are the
/// greatest such set, which is found by removing the parameters that are assigned another value
/// until none is left. Values are compared after rewriting by `rewriter`, or syntactically when
/// rewriting is disabled, so that a parameter may be kept although it is constant, but never
/// removed when it is not.
///
/// Replacing the constants lets `rewriter` decide conditions that compare a constant with other
/// data, which is what makes the conditions of `||` and `comm` false in a composition of
/// instances such as `P(0) || P(4)`. Summands whose condition becomes `false` are dropped.
///
/// Part of Phase 9 of the linearisation, with [LineariseOptions::eliminate_constant_parameters](crate::LineariseOptions::eliminate_constant_parameters).
///
/// # Preconditions
///
/// `process` is well formed and has no deadlock summands.
///
/// # Postconditions
///
/// The result is well formed and strongly bisimilar to `process`, and none of its parameters is
/// constant in the sense above.
pub fn eliminate_constant_parameters<R: RewriteEngine>(
    process: LinearProcess,
    names: &mut Naming,
    simplifier: Simplifier,
    rewriter: &mut ConditionRewriter<R>,
) -> LinearProcess {
    debug_assert!(
        process.deadlock_summands.is_empty(),
        "the process has deadlock summands"
    );

    // The candidates, with their initial values in normal form.
    let mut constant: Vec<Option<DataExpression>> = process
        .initial_state
        .iter()
        .map(|value| {
            let mut free = AHashSet::new();
            free_variables(value, &mut free);
            free.is_empty().then(|| rewriter.rewrite(value.clone()))
        })
        .collect();

    loop {
        let sigma = substitution(&process, &constant);
        let mut changed = false;
        for summand in &process.action_summands {
            let condition = rewriter.rewrite(sigma.apply(&summand.condition, names));
            if simplifier.is_false(&condition) || rewriter.is_false(&condition) {
                continue;
            }
            for (position, value) in summand.next_state.iter().enumerate() {
                let (Some(value), Some(initial)) = (value, &constant[position]) else {
                    continue;
                };
                if rewriter.rewrite(sigma.apply(value, names)) != *initial {
                    constant[position] = None;
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }

    if constant.iter().all(Option::is_none) {
        return process;
    }

    let sigma = substitution(&process, &constant);
    let keep = |position: &usize| constant[*position].is_none();
    let action_summands = process
        .action_summands
        .iter()
        .filter_map(|summand| {
            let condition = rewriter.rewrite(sigma.apply(&summand.condition, names));
            if simplifier.is_false(&condition) || rewriter.is_false(&condition) {
                return None;
            }
            let mut action = sigma.apply_multi_action(&summand.action, names);
            // The order of the actions depends on their arguments.
            sort_actions(&mut action);
            let next_state = summand
                .next_state
                .iter()
                .enumerate()
                .filter(|(position, _)| keep(position))
                .map(|(_, value)| value.as_ref().map(|value| sigma.apply(value, names)))
                .collect();
            Some(ActionSummand::new(
                summand.summation_variables.clone(),
                condition,
                action,
                next_state,
            ))
        })
        .collect();

    let retained = |values: Vec<DataExpression>| -> Vec<DataExpression> {
        values
            .into_iter()
            .enumerate()
            .filter(|(position, _)| keep(position))
            .map(|(_, value)| value)
            .collect()
    };
    LinearProcess::new(
        process
            .parameters
            .iter()
            .enumerate()
            .filter(|(position, _)| keep(position))
            .map(|(_, parameter)| parameter.clone())
            .collect(),
        action_summands,
        retained(process.initial_state.clone()),
        process.dont_care.clone(),
        process.terminate.clone(),
    )
}

/// The substitution of every parameter of `process` whose entry in `constant` is a value by that
/// value.
fn substitution(process: &LinearProcess, constant: &[Option<DataExpression>]) -> Substitution {
    let (parameters, values): (Vec<_>, Vec<_>) = process
        .parameters
        .iter()
        .zip(constant)
        .filter_map(|(parameter, value)| value.clone().map(|value| (parameter, value)))
        .unzip();
    Substitution::from_pairs(parameters, values)
}

#[cfg(test)]
mod tests {
    use merc_lps::LinearProcessSpecification;
    use merc_sabre::InnermostRewriter;
    use merc_sabre::RewriteSpecification;

    use crate::LineariseOptions;
    use crate::Lineariser;
    use crate::test_utilities::specification;

    /// The linearisation of `text`, with or without constant elimination.
    fn linearise(text: &str, eliminate: bool) -> LinearProcessSpecification {
        let spec = specification(text);
        let rewriter = InnermostRewriter::new(&RewriteSpecification::from_data_specification(&spec.data_specification));
        let options = LineariseOptions {
            eliminate_constant_parameters: eliminate,
            ..LineariseOptions::default()
        };
        Lineariser::new(rewriter, options)
            .linearise(&spec)
            .expect("the specification is linearised")
    }

    /// The names of the parameters of `lps`.
    fn parameters(lps: &LinearProcessSpecification) -> Vec<String> {
        lps.process_parameters
            .iter()
            .map(|parameter| parameter.name().to_string())
            .collect()
    }

    /// `n` never changes, and neither does the control parameter `s_P`, since `P` has one
    /// control state.
    #[test]
    #[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
    fn test_unchanged_parameter_is_eliminated() {
        let text = "act a: Nat; proc P(n: Nat) = a(n) . P(n); init P(3);";
        assert_eq!(parameters(&linearise(text, false)), ["s_P", "n"]);
        let lps = linearise(text, true);
        assert!(lps.process_parameters.is_empty(), "{lps}");
        assert_eq!(lps.action_summands[0].action.to_string(), "a(3)");
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_changing_parameter_is_kept() {
        let text = "act a: Nat; proc P(n: Nat) = (n < 2) -> a(n) . P(n + 1); init P(0);";
        assert_eq!(parameters(&linearise(text, true)), ["n"]);
    }

    /// `m` only changes in a summand whose condition is `false` when `n` is replaced by its
    /// constant value, so both are constant.
    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_summands_that_cannot_occur_are_ignored() {
        let text = "act a, b; proc P(n, m: Nat) = (n == 1) -> a . P(n, m + 1) + b . P(n, m); init P(0, 0);";
        assert_eq!(parameters(&linearise(text, false)), ["s_P", "n", "m"]);
        let lps = linearise(text, true);
        assert!(lps.process_parameters.is_empty(), "{lps}");
        assert_eq!(lps.action_summands.len(), 1);
    }

    /// The initial value of a global variable is not closed, so the parameter is kept.
    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_open_initial_value_is_kept() {
        let text = "act a: Nat; glob g: Nat; proc P(n: Nat) = a(n) . P(n); init P(g);";
        assert_eq!(parameters(&linearise(text, true)), ["n"]);
    }
}
