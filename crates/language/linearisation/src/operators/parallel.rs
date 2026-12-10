use ahash::AHashSet;
use itertools::Itertools;
use merc_data::DataVariable;
use merc_lps::ActionSummand;
use merc_lps::MultiAction;
use merc_sabre::RewriteEngine;

use crate::linear::LinearProcess;
use crate::linear::TERMINATE;
use crate::operators::MultiActionFilter;
use crate::utilities::ConditionRewriter;
use crate::utilities::Naming;
use crate::utilities::Simplifier;
use crate::utilities::Substitution;
use crate::utilities::free_variables;
use crate::utilities::merged;
use crate::utilities::sort_actions;

/// `lhs || rhs`: the parallel composition of two linear processes, without the summands that
/// `filter` removes, as mCRL2's `parallelcomposition`.
///
/// The parameters of the result are those of `lhs` followed by those of `rhs`, which are renamed
/// apart from the variables of `lhs` first. The summands are those of `lhs` with the parameters
/// of `rhs` unchanged, those of `rhs` with the parameters of `lhs` unchanged, and for every pair
/// of summands one that takes both steps at once, with the combined multi-action. Successful
/// termination is a step of both processes: a summand whose multi-action is `Terminate` only
/// takes part in a pair with another such summand, which gives `Terminate` again. So the result
/// terminates only when both processes do. The condition of a pair is rewritten by `rewriter`,
/// and a pair whose condition is `false` is dropped.
///
/// For processes that cannot terminate, this is FSAlib's `LPE.parPlain`, the book's construction,
/// which is proved bisimilar to `lhs || rhs` under `LPE.ParCompatible`; the renaming apart
/// establishes that, which `are_apart` checks. For processes that can terminate, FSAlib's
/// `LPE.parFlags` uses two Boolean flags instead of the toolset's `Terminate`.
///
/// Phase 10 of the linearisation, for `||`, and for `allow` and `block` above it when `filter` is
/// given.
///
/// # Preconditions
///
/// `lhs` and `rhs` are well formed, so every multi-action is sorted (see
/// [is_sorted](crate::utilities::is_sorted)), which [merged] requires. They are untimed and have
/// no deadlock summands, and their variables were chosen by `names`. These are checked in debug
/// builds. The rewriter of `rewriter` knows the sorts and functions of their
/// conditions.
///
/// # Postconditions
///
/// The result is well formed and has no deadlock summands. It is strongly bisimilar to
/// `lhs || rhs`, and, with `filter`, to that process filtered by `filter`.
pub fn merge<R: RewriteEngine>(
    lhs: LinearProcess,
    rhs: LinearProcess,
    filter: Option<&MultiActionFilter>,
    names: &mut Naming,
    simplifier: Simplifier,
    rewriter: &mut ConditionRewriter<R>,
) -> LinearProcess {
    debug_assert!(
        lhs.deadlock_summands.is_empty() && rhs.deadlock_summands.is_empty(),
        "the operands have deadlock summands"
    );
    debug_assert!(
        lhs.is_well_formed() && rhs.is_well_formed(),
        "an operand is not well formed"
    );

    // FSAlib's `LPE.ParCompatible`: no variable that one operand binds occurs in the other. The
    // variables that `lhs` binds are renamed apart from the free variables of `rhs`, and then
    // those that `rhs` binds from every variable that occurs in `lhs`.
    let lhs = rename_apart(lhs, &free(&rhs), names);
    let rhs = rename_apart(rhs, &occurring(&lhs), names);
    debug_assert!(are_apart(&lhs, &rhs), "the operands are not renamed apart");

    let keep = |action: &MultiAction| filter.is_none_or(|filter| filter.keep(action));
    // The steps of one process, in which the other does not take part.
    let step = |summand: &&ActionSummand| !is_termination(&summand.action) && keep(&summand.action);
    let left = lhs.action_summands.iter().filter(step).map(|summand| {
        let mut summand = summand.clone();
        summand.next_state.extend(rhs.parameters.iter().map(|_| None));
        summand
    });
    let right = rhs.action_summands.iter().filter(step).map(|summand| {
        let mut summand = summand.clone();
        summand.next_state.splice(0..0, lhs.parameters.iter().map(|_| None));
        summand
    });

    // The steps of both processes at once. Both terminate together, or neither does.
    let both = lhs
        .action_summands
        .iter()
        .cartesian_product(&rhs.action_summands)
        .filter(|(left, right)| is_termination(&left.action) == is_termination(&right.action))
        .filter_map(|(left, right)| {
            let action = if is_termination(&left.action) {
                left.action.clone()
            } else {
                merged(&left.action, &right.action)
            };
            if !keep(&action) {
                return None;
            }

            let condition = rewriter.rewrite(simplifier.and(&left.condition, &right.condition));
            if simplifier.is_false(&condition) || rewriter.is_false(&condition) {
                return None;
            }

            Some(ActionSummand::new(
                left.summation_variables
                    .iter()
                    .chain(&right.summation_variables)
                    .cloned()
                    .collect(),
                condition,
                action,
                left.next_state.iter().chain(&right.next_state).cloned().collect(),
            ))
        });

    let action_summands: Vec<ActionSummand> = left.chain(right).chain(both).collect();

    debug_assert!(
        action_summands.iter().all(|summand| keep(&summand.action)),
        "a summand that the filter removes was built"
    );
    LinearProcess::new(
        lhs.parameters.into_iter().chain(rhs.parameters).collect(),
        action_summands,
        lhs.initial_state.into_iter().chain(rhs.initial_state).collect(),
        lhs.dont_care.into_iter().chain(rhs.dont_care).collect(),
        lhs.terminate.and(rhs.terminate),
    )
}

/// The parameters and the summation variables of `process`: the variables that it binds.
fn bound(process: &LinearProcess) -> impl Iterator<Item = &DataVariable> {
    process.parameters.iter().chain(
        process
            .action_summands
            .iter()
            .flat_map(|summand| &summand.summation_variables),
    )
}

/// The names of the variables that occur free in the conditions, multi-actions, next states and
/// initial state of `process`, other than its parameters and summation variables.
fn free(process: &LinearProcess) -> AHashSet<String> {
    let mut free = AHashSet::new();
    for expr in process
        .initial_state
        .iter()
        .chain(process.action_summands.iter().flat_map(|summand| {
            std::iter::once(&summand.condition)
                .chain(summand.action.actions.iter().flat_map(|action| &action.arguments))
                .chain(summand.next_state.iter().flatten())
        }))
    {
        free_variables(expr, &mut free);
    }
    let bound: AHashSet<&DataVariable> = bound(process).collect();
    free.iter()
        .filter(|variable| !bound.contains(variable))
        .map(|variable| variable.name().to_string())
        .collect()
}

/// The names of the variables that occur in `process`: those that it binds, and those that occur
/// free in it.
fn occurring(process: &LinearProcess) -> AHashSet<String> {
    let mut names = free(process);
    names.extend(bound(process).map(|variable| variable.name().to_string()));
    names
}

/// Returns true iff the variables that `lhs` binds do not occur in `rhs`, and vice versa: FSAlib's
/// `LPE.ParCompatible` without the termination flags, under which its `LPS.parPlain` is proved
/// bisimilar to the parallel composition.
fn are_apart(lhs: &LinearProcess, rhs: &LinearProcess) -> bool {
    let in_lhs = occurring(lhs);
    let in_rhs = occurring(rhs);
    bound(lhs).all(|variable| !in_rhs.contains(variable.name()))
        && bound(rhs).all(|variable| !in_lhs.contains(variable.name()))
}

/// Returns true iff `action` is the action `Terminate` that signals successful termination.
fn is_termination(action: &MultiAction) -> bool {
    matches!(action.actions.as_slice(), [action] if action.label.name.value() == TERMINATE)
}

/// `process` with every parameter and summation variable whose name is in `avoid` renamed to a
/// fresh variable, which gives the same behaviour.
fn rename_apart(mut process: LinearProcess, avoid: &AHashSet<String>, names: &mut Naming) -> LinearProcess {
    let clashes = |variable: &DataVariable| avoid.contains(variable.name());

    let mut parameters = Substitution::default();
    for parameter in process.parameters.iter_mut().filter(|parameter| clashes(parameter)) {
        let fresh = names.bound(parameter);
        parameters.insert(parameter.clone(), fresh.clone().into());
        *parameter = fresh;
    }

    for summand in &mut process.action_summands {
        let mut sigma = parameters.clone();
        for variable in summand
            .summation_variables
            .iter_mut()
            .filter(|variable| clashes(variable))
        {
            let fresh = names.bound(variable);
            sigma.insert(variable.clone(), fresh.clone().into());
            *variable = fresh;
        }
        if sigma.is_empty() {
            continue;
        }

        summand.condition = sigma.apply(&summand.condition, names);
        for action in &mut summand.action.actions {
            *action = sigma.apply_action(action, names);
        }
        // The order of the actions depends on their arguments.
        sort_actions(&mut summand.action);
        for value in summand.next_state.iter_mut().flatten() {
            *value = sigma.apply(value, names);
        }
    }

    process
}

#[cfg(test)]
mod tests {
    use merc_data::DataExpression;
    use merc_data::DataVariable;
    use merc_data::SortExpression;
    use merc_sabre::NaiveRewriter;

    use super::merge;
    use crate::linear::TERMINATE;
    use crate::operators::MultiActionFilter;
    use crate::operators::tests::names;
    use crate::operators::tests::process;
    use crate::utilities::ConditionRewriter;
    use crate::utilities::Naming;
    use crate::utilities::Simplifier;

    #[test]
    fn test_merge_interleaves_and_synchronises() {
        let merged = merge(
            process(&[&["a"]]),
            process(&[&["b"]]),
            None,
            &mut Naming::avoiding([]),
            Simplifier::Syntactic,
            &mut ConditionRewriter::<NaiveRewriter>::disabled(),
        );
        assert_eq!(names(&merged), [vec!["a"], vec!["b"], vec!["a", "b"]]);
    }

    #[test]
    fn test_termination_is_a_step_of_both_processes() {
        let merged = merge(
            process(&[&["a"], &[TERMINATE]]),
            process(&[&[TERMINATE]]),
            None,
            &mut Naming::avoiding([]),
            Simplifier::Syntactic,
            &mut ConditionRewriter::<NaiveRewriter>::disabled(),
        );
        assert_eq!(names(&merged), [vec!["a"], vec![TERMINATE]]);
    }

    #[test]
    fn test_inline_filter_removes_summands() {
        let filter = MultiActionFilter::block(&[merc_aterm::ATermString::new("a")]);
        let merged = merge(
            process(&[&["a"]]),
            process(&[&["b"]]),
            Some(&filter),
            &mut Naming::avoiding([]),
            Simplifier::Syntactic,
            &mut ConditionRewriter::<NaiveRewriter>::disabled(),
        );
        assert_eq!(names(&merged), [vec!["b"]]);
    }

    #[test]
    fn test_parameters_are_renamed_apart() {
        let n = DataVariable::with_sort("n", SortExpression::bool().copy());
        let with_parameter = || {
            let mut process = process(&[&["a"]]);
            process.parameters = vec![n.clone()];
            process.initial_state = vec![DataExpression::bool_literal(true)];
            process.action_summands[0].next_state = vec![Some(DataExpression::negation(&n.clone().into()))];
            process
        };

        let merged = merge(
            with_parameter(),
            with_parameter(),
            None,
            &mut Naming::avoiding(["n".to_string()]),
            Simplifier::Syntactic,
            &mut ConditionRewriter::<NaiveRewriter>::disabled(),
        );
        assert_eq!(merged.parameters.len(), 2);
        assert_ne!(merged.parameters[0].name(), merged.parameters[1].name());
        // The step of the right process negates its own, renamed, parameter.
        assert_eq!(
            merged.action_summands[1].next_state[1],
            Some(DataExpression::negation(&merged.parameters[1].clone().into()))
        );
        assert!(merged.is_well_formed());
    }
}
