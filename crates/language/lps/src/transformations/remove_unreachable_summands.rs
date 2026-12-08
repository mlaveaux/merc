use ahash::AHashMap;
use ahash::AHashSet;
use log::info;
use merc_data::BoolConnective;
use merc_data::BoolKind;
use merc_data::DataExpression;
use merc_data::DataExpressionRef;
use merc_data::DataVariable;
use merc_data::SortExpression;
use merc_data::is_bool_literal;
use merc_data::is_closed;
use merc_data::is_data_variable;
use merc_sabre::RewriteEngine;
use merc_sabre::is_first_order;
use merc_sabre::utilities::SliceSubstitution;
use merc_utilities::unique_chain_operands;

use crate::ActionSummand;
use crate::LinearProcessSpecification;

/// Removes the action summands that are never enabled because they require values of the control
/// parameters that cannot occur together. Returns the index that every remaining action summand
/// had before the transformation.
///
/// A control parameter is one whose initial value and every value that a summand assigns to it
/// are closed, such as the control state `s_P` of a component. The constraints of a summand are
/// the conjuncts `p == c` of its condition with `p` a control parameter and `c` closed.
///
/// The analysis is static and pairwise: it computes, for every control parameter, the values it
/// may have, and for every pair of control parameters, the pairs of values that may occur
/// together, as a least fixpoint from the initial state. A summand may apply when every
/// constraint is met by a value of its parameter and every two constraints by a pair of values
/// that may occur together, whatever its other conjuncts; it then adds the values it assigns,
/// and the pairs of the state after it. Every reachable state projects onto these values and
/// pairs, so a summand that never may apply is never enabled, and removing it gives a strongly
/// bisimilar LPS. The cost is polynomial in the numbers of control parameters, values and
/// summands; an unreachable combination of three or more control values that every two of
/// them can have together is not found.
///
/// The control values and the constants of the constraints are rewritten to normal form by
/// `rewriter`, and a constraint `p == c` is unmet by a value `v` only when `v == c` rewrites to
/// `false`. So a value that the rewriter cannot compare, such as an application of a mapping
/// without equations, only keeps a summand.
///
/// # Preconditions
///
/// No summation variable has the name of a process parameter, see
/// [resolve_name_clashes](crate::transformations::resolve_name_clashes), since a conjunct on a
/// summation variable is no constraint on the control state. `rewriter` is built from a data
/// specification that contains the sorts and functions of `lps`.
pub fn remove_unreachable_summands<R: RewriteEngine>(
    mut lps: LinearProcessSpecification,
    rewriter: &mut R,
) -> (LinearProcessSpecification, Vec<usize>) {
    debug_assert!(
        !lps.has_name_clashes(),
        "Removing unreachable summands requires the name clashes to be resolved"
    );
    let Some(control) = Control::new(&lps, rewriter) else {
        let origin = (0..lps.action_summands.len()).collect();
        return (lps, origin);
    };
    let Control {
        summands,
        initial,
        mut equality,
        ..
    } = control;
    let parameters = initial.len();

    // The values of every control parameter, and the pairs `(i, a, j, b)`, with `i < j`, of the
    // indices of values of `i` and `j` that may occur together.
    let mut values: Vec<Vec<DataExpression>> = initial.into_iter().map(|value| vec![value]).collect();
    let mut pairs: AHashSet<(usize, usize, usize, usize)> = AHashSet::new();
    for i in 0..parameters {
        for j in i + 1..parameters {
            pairs.insert((i, 0, j, 0));
        }
    }
    let together = |pairs: &AHashSet<(usize, usize, usize, usize)>, i: usize, a: usize, j: usize, b: usize| {
        if i < j {
            pairs.contains(&(i, a, j, b))
        } else {
            pairs.contains(&(j, b, i, a))
        }
    };

    let mut enabled = vec![false; summands.len()];
    let mut changed = true;
    let mut rounds = 0;
    while changed {
        changed = false;
        rounds += 1;
        for (summand, enabled) in summands.iter().zip(enabled.iter_mut()) {
            let Some(constraints) = &summand.constraints else {
                continue;
            };

            // The values of every constrained parameter that meet all its constraints.
            let mut met: AHashMap<usize, Vec<usize>> = AHashMap::new();
            for (slot, value) in constraints {
                let candidates = met.entry(*slot).or_insert_with(|| (0..values[*slot].len()).collect());
                candidates.retain(|&index| equality.may_equal(*slot, &values[*slot][index], value));
            }
            if met.values().any(Vec::is_empty) {
                continue;
            }
            let constrained: Vec<(usize, &Vec<usize>)> = met.iter().map(|(slot, met)| (*slot, met)).collect();
            let consistent = constrained.iter().enumerate().all(|(position, (i, met_i))| {
                constrained[position + 1..].iter().all(|(j, met_j)| {
                    met_i
                        .iter()
                        .any(|&a| met_j.iter().any(|&b| together(&pairs, *i, a, *j, b)))
                })
            });
            if !consistent {
                continue;
            }
            *enabled = true;

            // The values of every parameter after the summand, as indices.
            let mut after: Vec<Vec<usize>> = Vec::with_capacity(parameters);
            let mut updated = vec![false; parameters];
            for slot in 0..parameters {
                if let Some(value) = summand.update(slot) {
                    let index = match values[slot].iter().position(|other| other == value) {
                        Some(index) => index,
                        None => {
                            values[slot].push(value.clone());
                            changed = true;
                            values[slot].len() - 1
                        }
                    };
                    after.push(vec![index]);
                    updated[slot] = true;
                } else if let Some(met) = met.get(&slot) {
                    after.push(met.clone());
                } else {
                    // The values that may occur together with the constraints.
                    after.push(
                        (0..values[slot].len())
                            .filter(|&value| {
                                constrained
                                    .iter()
                                    .all(|(i, met_i)| met_i.iter().any(|&a| together(&pairs, *i, a, slot, value)))
                            })
                            .collect(),
                    );
                }
            }

            // Only the pairs with an updated parameter are new; the others occurred before.
            for k in 0..parameters {
                for l in k + 1..parameters {
                    if !updated[k] && !updated[l] {
                        continue;
                    }
                    for &a in &after[k] {
                        for &b in &after[l] {
                            changed |= pairs.insert((k, a, l, b));
                        }
                    }
                }
            }
        }
    }

    let removed = enabled.iter().filter(|enabled| !**enabled).count();
    info!(
        "Pairwise analysis of {parameters} control parameter(s) in {rounds} round(s), with {} value pair(s); removed {removed} action summand(s) that are never enabled",
        pairs.len()
    );
    let origin = retain_enabled(&mut lps.action_summands, &enabled);
    (lps, origin)
}

/// The same as [remove_unreachable_summands], but by exploring the combinations of control values
/// from the initial state, as the global control flow graph of mCRL2's stategraph is built. It finds every
/// unreachable combination, but explores up to the product of the values of all control
/// parameters, so it returns `None` and leaves `lps` unchanged beyond `max_states` of them. It is
/// the reference that the tests compare [remove_unreachable_summands] with, and not a
/// transformation of its own.
pub fn remove_unreachable_summands_explicit<R: RewriteEngine>(
    mut lps: LinearProcessSpecification,
    rewriter: &mut R,
    max_states: usize,
) -> (LinearProcessSpecification, Option<Vec<usize>>) {
    debug_assert!(
        !lps.has_name_clashes(),
        "Removing unreachable summands requires the name clashes to be resolved"
    );
    let Some(control) = Control::new(&lps, rewriter) else {
        return (lps, None);
    };
    let Control {
        summands,
        initial,
        mut equality,
        ..
    } = control;

    let mut visited: AHashSet<Vec<DataExpression>> = AHashSet::from_iter([initial.clone()]);
    let mut pending = vec![initial];
    let mut enabled = vec![false; summands.len()];
    while let Some(state) = pending.pop() {
        for (summand, enabled) in summands.iter().zip(enabled.iter_mut()) {
            let applies = summand.constraints.as_ref().is_some_and(|constraints| {
                constraints
                    .iter()
                    .all(|(slot, value)| equality.may_equal(*slot, &state[*slot], value))
            });
            if !applies {
                continue;
            }
            *enabled = true;
            let mut next = state.clone();
            for (slot, value) in &summand.updates {
                next[*slot] = value.clone();
            }
            if !visited.contains(&next) {
                if visited.len() >= max_states {
                    info!("Over {max_states} control states; no summands are removed");
                    return (lps, None);
                }
                visited.insert(next.clone());
                pending.push(next);
            }
        }
    }

    info!("{} control states", visited.len());
    let origin = retain_enabled(&mut lps.action_summands, &enabled);
    (lps, Some(origin))
}

/// Keeps the summands that are `enabled`, and returns their indices.
fn retain_enabled(summands: &mut Vec<ActionSummand>, enabled: &[bool]) -> Vec<usize> {
    let origin: Vec<usize> = (0..summands.len()).filter(|&index| enabled[index]).collect();
    let mut index = 0;
    summands.retain(|_| {
        index += 1;
        enabled[index - 1]
    });
    origin
}

/// The control parameters of an LPS, and its summands as seen by the analysis.
struct Control<'a, R> {
    summands: Vec<Abstract>,
    /// The initial value of every control parameter, by slot, in normal form.
    initial: Vec<DataExpression>,
    equality: Equality<'a, R>,
}

impl<'a, R: RewriteEngine> Control<'a, R> {
    /// The control parameters of `lps`, or `None` when it has none.
    ///
    /// The control parameters are the greatest set of parameters with a closed initial value such
    /// that every value that a summand assigns to one of them is closed once the constraints of
    /// that summand on the set are substituted, as the `target` of a `source` of mCRL2's
    /// stategraph, which uses them for its dead variable analysis: `s == 3 -> P(s = s + 1)` assigns
    /// `4`.
    fn new(lps: &LinearProcessSpecification, rewriter: &'a mut R) -> Option<Self> {
        let mut candidate: Vec<bool> = lps
            .initial_state
            .iter()
            .map(|value| is_closed(value) && is_first_order(value))
            .collect();
        loop {
            let control: Vec<usize> = (0..candidate.len()).filter(|&position| candidate[position]).collect();
            if control.is_empty() {
                return None;
            }
            let index: AHashMap<&DataVariable, usize> = control
                .iter()
                .enumerate()
                .map(|(slot, &position)| (&lps.process_parameters[position], slot))
                .collect();

            let mut open = Vec::new();
            let summands: Vec<Abstract> = lps
                .action_summands
                .iter()
                .map(|summand| Abstract::new(summand, &lps.process_parameters, &control, &index, rewriter, &mut open))
                .collect();
            if !open.is_empty() {
                for slot in open {
                    candidate[control[slot]] = false;
                }
                continue;
            }

            let initial = control
                .iter()
                .map(|&position| rewriter.rewrite(&lps.initial_state[position]))
                .collect();
            let sorts = control
                .iter()
                .map(|&position| lps.process_parameters[position].sort().protect())
                .collect();
            return Some(Control {
                summands,
                initial,
                equality: Equality {
                    rewriter,
                    sorts,
                    cache: AHashMap::new(),
                },
            });
        }
    }
}

/// A summand as seen by the analysis.
struct Abstract {
    /// The control parameters, by slot, with the value in normal form that the condition requires;
    /// `None` when the condition is `false`, so that it never applies.
    constraints: Option<Vec<(usize, DataExpression)>>,
    /// The control parameters, by slot, with the value in normal form that the summand assigns.
    updates: Vec<(usize, DataExpression)>,
}

impl Abstract {
    /// The constraints and updates of `summand` for the control parameters `control`, with their
    /// values in normal form. A next value is rewritten with the constraints substituted; the
    /// slots whose next value is then not closed are added to `open`.
    fn new<R: RewriteEngine>(
        summand: &ActionSummand,
        parameters: &[DataVariable],
        control: &[usize],
        index: &AHashMap<&DataVariable, usize>,
        rewriter: &mut R,
        open: &mut Vec<usize>,
    ) -> Self {
        let constraints: Option<Vec<(usize, DataExpression)>> =
            (!is_bool_literal(&summand.condition, false)).then(|| {
                unique_chain_operands(summand.condition.copy(), BoolConnective::And)
                    .into_iter()
                    .filter_map(|conjunct| constraint(&conjunct, index))
                    .map(|(slot, value)| (slot, rewriter.rewrite(&value)))
                    .collect()
            });

        // The constraints as a substitution; a second constraint on the same parameter is left out,
        // since a summand with two different ones never applies.
        let mut variables: Vec<DataVariable> = Vec::new();
        let mut values: Vec<DataExpression> = Vec::new();
        for (slot, value) in constraints.iter().flatten() {
            let variable = &parameters[control[*slot]];
            if !variables.contains(variable) {
                variables.push(variable.clone());
                values.push(value.clone());
            }
        }
        let sigma = SliceSubstitution::new(&variables, &values);

        let mut updates = Vec::new();
        for (slot, &position) in control.iter().enumerate() {
            let Some(value) = &summand.next_state[position] else {
                continue;
            };
            let value = is_first_order(value).then(|| rewriter.rewrite_with(value, &sigma));
            match value {
                Some(value) if is_closed(&value) => updates.push((slot, value)),
                _ => open.push(slot),
            }
        }
        Abstract { constraints, updates }
    }

    /// The value that this summand assigns to the control parameter `slot`.
    fn update(&self, slot: usize) -> Option<&DataExpression> {
        self.updates
            .iter()
            .find(|(other, _)| *other == slot)
            .map(|(_, value)| value)
    }
}

/// Decides whether two control values of a slot may be equal, by rewriting their equality.
struct Equality<'a, R> {
    rewriter: &'a mut R,
    /// The sort of every control parameter, by slot.
    sorts: Vec<SortExpression>,
    cache: AHashMap<(DataExpression, DataExpression), bool>,
}

impl<R: RewriteEngine> Equality<'_, R> {
    /// Returns false iff `lhs == rhs` rewrites to `false`.
    fn may_equal(&mut self, slot: usize, lhs: &DataExpression, rhs: &DataExpression) -> bool {
        if lhs == rhs {
            return true;
        }
        let key = (lhs.clone(), rhs.clone());
        if let Some(result) = self.cache.get(&key) {
            return *result;
        }
        let equal = DataExpression::equal(&self.sorts[slot], lhs, rhs);
        let result = !is_bool_literal(&self.rewriter.rewrite(&equal), false);
        self.cache.insert(key, result);
        result
    }
}

/// The slot and value of `conjunct` when it is `p == c` or `c == p` for a control parameter `p`
/// and a closed `c`.
fn constraint(
    conjunct: &DataExpressionRef<'_>,
    index: &AHashMap<&DataVariable, usize>,
) -> Option<(usize, DataExpression)> {
    let BoolKind::Equal(lhs, rhs) = conjunct.bool_kind() else {
        return None;
    };
    let side = |variable: &DataExpressionRef<'_>, value: &DataExpressionRef<'_>| {
        if !is_data_variable(variable) || !is_closed(value) {
            return None;
        }
        let variable = DataVariable::from(variable.protect());
        index.get(&variable).map(|slot| (*slot, value.protect()))
    };
    side(&lhs, &rhs).or_else(|| side(&rhs, &lhs))
}
