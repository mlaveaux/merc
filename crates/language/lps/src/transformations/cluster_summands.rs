use std::cmp::Ordering;

use log::debug;
use merc_aterm::ATermRef;
use merc_aterm::structural_cmp;
use merc_data::DataExpression;
use merc_data::DataVariable;
use merc_data::SortExpression;
use merc_data::is_bool_literal;
use merc_enumerate::FreshVariableGenerator;
use merc_sabre::is_first_order;
use merc_sabre::utilities::SliceSubstitution;
use merc_sabre::utilities::apply_substitution;

use crate::Action;
use crate::ActionLabel;
use crate::ActionSummand;
use crate::LinearProcessSpecification;
use crate::MultiAction;
use crate::transformations::map_summand::action_summand_expressions;
use crate::transformations::map_summand::map_action_summand;
use crate::transformations::representative_generator::RepresentativeGenerator;

/// Merges the action summands with the same action labels into one summand, as the binary
/// clustering of `mcrl22lps --cluster --binary`. Returns, for every action summand of the
/// result, the indices of the action summands of `lps` that it merges.
///
/// A group of `n >= 2` summands gets `k = ceil(log2 n)` fresh summation variables of sort `Bool`,
/// the selectors. The `i`-th summand of the group is the valuation of the selectors that encodes
/// `i` in binary, and its condition, action arguments and next values become the leaves of
/// complete `if` trees over the selectors. The leaves beyond `n` have the condition `false`, so
/// every transition comes from exactly one valuation. The `j`-th summation variable of sort `S`
/// of every summand of the group becomes one shared variable.
///
/// Timed summands, and summands with an expression that the rewriters do not support (see
/// [is_first_order]), are not merged, since renaming their summation variables would need a
/// capture-avoiding substitution.
///
/// # Preconditions
///
/// No summation variable has the name of a process parameter, see
/// [resolve_name_clashes](crate::transformations::resolve_name_clashes).
///
/// # Postconditions
///
/// The result is strongly bisimilar to `lps`, and every state has the same transitions.
pub fn cluster_summands(mut lps: LinearProcessSpecification) -> (LinearProcessSpecification, Vec<Vec<usize>>) {
    debug_assert!(
        !lps.has_name_clashes(),
        "Clustering requires the name clashes to be resolved"
    );

    let mut generator = FreshVariableGenerator::new("e", lps.variable_names());
    let summands = std::mem::take(&mut lps.action_summands);
    let data_specification = lps.data_specification.clone();
    let mut representatives = RepresentativeGenerator::new(&data_specification);
    let (summands, groups) = cluster_action_summands(
        summands,
        &lps.process_parameters,
        |variable| generator.generate(variable.sort()),
        |sort| representatives.representative(sort),
    );
    lps.action_summands = summands;
    (lps, groups)
}

/// The clustering of [cluster_summands] on the action summands of a process with the given
/// `parameters`, for a caller that has its own representation of a process, such as the
/// linearisation before its parallel composition. `fresh` gives a variable of the sort of its
/// argument whose name occurs nowhere in the process, for the selectors and the shared summation
/// variables, and `representative` a closed value of a sort, which fixes a shared summation
/// variable that a merged summand does not use. Returns the summands and, for every one of them, the indices of the summands of
/// `summands` that it merges.
///
/// # Preconditions
///
/// No summation variable has the name of a parameter.
pub fn cluster_action_summands<F, G>(
    summands: Vec<ActionSummand>,
    parameters: &[DataVariable],
    mut fresh: F,
    mut representative: G,
) -> (Vec<ActionSummand>, Vec<Vec<usize>>)
where
    F: FnMut(&DataVariable) -> DataVariable,
    G: FnMut(&SortExpression) -> Option<DataExpression>,
{
    // The groups, in the order of their first summand.
    let mut groups: Vec<(Option<Vec<ActionLabel>>, Vec<usize>)> = Vec::new();
    for (index, summand) in summands.iter().enumerate() {
        let key = cluster_key(summand);
        match groups.iter_mut().find(|(other, _)| key.is_some() && *other == key) {
            Some((_, members)) => members.push(index),
            None => groups.push((key, vec![index])),
        }
    }

    let clustered: Vec<ActionSummand> = groups
        .iter()
        .map(|(_, members)| match members.as_slice() {
            [index] => summands[*index].clone(),
            _ => {
                let group: Vec<&ActionSummand> = members.iter().map(|index| &summands[*index]).collect();
                cluster(&group, parameters, &mut fresh, &mut representative)
            }
        })
        .collect();

    debug!(
        "Clustering merged {} action summands into {} summand(s), {} action summands remain",
        groups
            .iter()
            .map(|(_, members)| members.len())
            .filter(|len| *len > 1)
            .sum::<usize>(),
        groups.iter().filter(|(_, members)| members.len() > 1).count(),
        clustered.len()
    );
    (clustered, groups.into_iter().map(|(_, members)| members).collect())
}

/// The action labels of `summand` in a canonical order, or `None` when it is not merged.
fn cluster_key(summand: &ActionSummand) -> Option<Vec<ActionLabel>> {
    if summand.action.time.is_some() || !action_summand_expressions(summand).all(is_first_order) {
        return None;
    }
    let mut labels: Vec<ActionLabel> = summand
        .action
        .actions
        .iter()
        .map(|action| action.label.clone())
        .collect();
    labels.sort_by(compare_labels);
    Some(labels)
}

/// Compares two action labels by name, then structurally by their sorts, so that the order does
/// not depend on the addresses of the terms.
fn compare_labels(lhs: &ActionLabel, rhs: &ActionLabel) -> Ordering {
    lhs.name.value().cmp(rhs.name.value()).then_with(|| {
        lhs.sorts
            .iter()
            .zip(&rhs.sorts)
            .map(|(lhs, rhs)| structural_cmp(&ATermRef::from(lhs.copy()), &ATermRef::from(rhs.copy())))
            .find(|ordering| ordering.is_ne())
            .unwrap_or_else(|| lhs.sorts.len().cmp(&rhs.sorts.len()))
    })
}

/// The summand that merges the summands of `group`, which have the same action labels, with
/// selectors and shared variables named by `fresh`.
fn cluster<F, G>(
    group: &[&ActionSummand],
    parameters: &[DataVariable],
    fresh: &mut F,
    representative: &mut G,
) -> ActionSummand
where
    F: FnMut(&DataVariable) -> DataVariable,
    G: FnMut(&SortExpression) -> Option<DataExpression>,
{
    debug_assert!(group.len() >= 2, "a cluster merges at least two summands");
    let bits = usize::BITS - (group.len() - 1).leading_zeros();
    let selectors: Vec<DataVariable> = (0..bits)
        .map(|_| fresh(&DataVariable::with_sort("e", SortExpression::bool().copy())))
        .collect();

    let (shared, group) = share_summation_variables(group, fresh);

    // The actions of every summand, ordered by label, so that the same position has the same label.
    let actions: Vec<Vec<&Action>> = group
        .iter()
        .map(|summand| {
            let mut actions: Vec<&Action> = summand.action.actions.iter().collect();
            actions.sort_by(|lhs, rhs| compare_labels(&lhs.label, &rhs.label));
            actions
        })
        .collect();

    let condition = tree(
        &selectors,
        &group
            .iter()
            .map(|summand| pinned_condition(summand, &shared, representative))
            .collect::<Vec<_>>(),
        &DataExpression::bool_literal(false),
        &condition_node,
    );

    let first = &actions[0];
    let action = MultiAction::untimed(
        first
            .iter()
            .enumerate()
            .map(|(position, action)| {
                let arguments = action
                    .label
                    .sorts
                    .iter()
                    .enumerate()
                    .map(|(argument, sort)| {
                        let leaves: Vec<DataExpression> = actions
                            .iter()
                            .map(|actions| actions[position].arguments[argument].clone())
                            .collect();
                        let padding = leaves.last().expect("a group is not empty").clone();
                        tree(&selectors, &leaves, &padding, &if_node(sort))
                    })
                    .collect();
                Action::new(action.label.clone(), arguments)
            })
            .collect(),
    );

    let next_state = parameters
        .iter()
        .enumerate()
        .map(|(position, parameter)| {
            if group.iter().all(|summand| summand.next_state[position].is_none()) {
                return None;
            }
            let leaves: Vec<DataExpression> = group
                .iter()
                .map(|summand| {
                    summand.next_state[position]
                        .clone()
                        .unwrap_or_else(|| parameter.clone().into())
                })
                .collect();
            let padding = leaves.last().expect("a group is not empty").clone();
            let sort = parameter.sort().protect();
            Some(tree(&selectors, &leaves, &padding, &if_node(&sort)))
        })
        .collect();

    let mut summation_variables = selectors;
    summation_variables.extend(shared);
    ActionSummand::new(summation_variables, condition, action, next_state)
}

/// The condition of `summand` with every shared summation variable that it does not use fixed to
/// one value: `!x` for a variable of sort `Bool`, and `x == r` for the value `r` that
/// `representative` gives for another sort. Without it, every value of such a variable would give
/// the same transition again. A variable of a sort without a representative stays free, which only
/// duplicates transitions.
fn pinned_condition<G>(summand: &ActionSummand, shared: &[DataVariable], representative: &mut G) -> DataExpression
where
    G: FnMut(&SortExpression) -> Option<DataExpression>,
{
    shared
        .iter()
        .filter(|variable| !summand.summation_variables.contains(variable))
        .fold(summand.condition.clone(), |condition, variable| {
            let sort = variable.sort().protect();
            let value: DataExpression = variable.clone().into();
            let pin = if sort == SortExpression::bool() {
                Some(DataExpression::negation(&value))
            } else {
                representative(&sort).map(|r| DataExpression::equal(&sort, &value, &r))
            };
            match pin {
                Some(pin) => DataExpression::and(&condition, &pin),
                None => condition,
            }
        })
}

/// The shared summation variables of `group`, and its summands with their summation variables
/// renamed to them: the `j`-th variable of sort `S` of every summand becomes the `j`-th shared
/// variable of sort `S`, named after the first summand that has it, or by `fresh` when another
/// shared variable has that name.
fn share_summation_variables<F>(group: &[&ActionSummand], fresh: &mut F) -> (Vec<DataVariable>, Vec<ActionSummand>)
where
    F: FnMut(&DataVariable) -> DataVariable,
{
    let mut shared: Vec<DataVariable> = Vec::new();
    let mut renamed = Vec::with_capacity(group.len());
    for summand in group {
        let mut used = vec![false; shared.len()];
        let mut old = Vec::new();
        let mut new = Vec::new();
        let mut targets = Vec::with_capacity(summand.summation_variables.len());
        for variable in &summand.summation_variables {
            let position = shared
                .iter()
                .enumerate()
                .position(|(position, other)| !used[position] && other.sort() == variable.sort());
            let target = match position {
                Some(position) => {
                    used[position] = true;
                    shared[position].clone()
                }
                None => {
                    let target = if shared.iter().any(|other| other.name() == variable.name()) {
                        fresh(variable)
                    } else {
                        variable.clone()
                    };
                    shared.push(target.clone());
                    used.push(true);
                    target
                }
            };
            if target != *variable {
                old.push(variable.clone());
                new.push(DataExpression::from(target.clone()));
            }
            targets.push(target);
        }

        let mut summand = (*summand).clone();
        summand.summation_variables = targets;
        if !old.is_empty() {
            let sigma = SliceSubstitution::new(&old, &new);
            map_action_summand(&mut summand, &mut |expression| apply_substitution(expression, &sigma));
        }
        renamed.push(summand);
    }
    (shared, renamed)
}

/// The complete tree over `selectors` whose `i`-th leaf is `leaves[i]`, and `padding` beyond the
/// leaves, with the nodes that `node` builds from a selector and its two branches. The first
/// selector is the most significant bit, and equal branches are not distinguished.
fn tree<N>(selectors: &[DataVariable], leaves: &[DataExpression], padding: &DataExpression, node: &N) -> DataExpression
where
    N: Fn(&DataVariable, &DataExpression, &DataExpression) -> DataExpression,
{
    debug_assert!(leaves.len() <= 1 << selectors.len(), "too few selectors for the leaves");
    match selectors.split_first() {
        None => leaves.first().unwrap_or(padding).clone(),
        Some((selector, rest)) => {
            let half = 1 << rest.len();
            let (low, high) = leaves.split_at(half.min(leaves.len()));
            let otherwise = tree(rest, low, padding, node);
            let then = tree(rest, high, padding, node);
            if then == otherwise {
                then
            } else {
                node(selector, &then, &otherwise)
            }
        }
    }
}

/// The node `if(selector, then, otherwise)` of sort `sort`.
fn if_node(sort: &SortExpression) -> impl Fn(&DataVariable, &DataExpression, &DataExpression) -> DataExpression + '_ {
    move |selector, then, otherwise| DataExpression::if_then_else(sort, &selector.clone().into(), then, otherwise)
}

/// The node of a condition: `(selector && then) || (!selector && otherwise)`, without the
/// disjuncts whose branch is `false`. Unlike `if(selector, then, otherwise)`, it rewrites to
/// `false` by the equations of the Boolean connectives as soon as both branches do, so that an
/// explorer that binds the selectors one at a time prunes after every one of them.
fn condition_node(selector: &DataVariable, then: &DataExpression, otherwise: &DataExpression) -> DataExpression {
    let selector: DataExpression = selector.clone().into();
    let positive = DataExpression::and(&selector, then);
    let negative = DataExpression::and(&DataExpression::negation(&selector), otherwise);
    match (is_bool_literal(then, false), is_bool_literal(otherwise, false)) {
        (_, true) => positive,
        (true, false) => negative,
        (false, false) => DataExpression::or(&positive, &negative),
    }
}
