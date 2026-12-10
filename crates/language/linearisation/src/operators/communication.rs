use itertools::Itertools;
use merc_aterm::ATermString;
use merc_aterm::StructuralOrd;
use merc_data::DataExpression;
use merc_lps::Action;
use merc_lps::ActionLabel;
use merc_lps::ActionSummand;
use merc_lps::MultiAction;
use merc_sabre::RewriteEngine;

use crate::CommunicationExpression;
use crate::linear::LinearProcess;
use crate::operators::MultiActionFilter;
use crate::utilities::ConditionRewriter;
use crate::utilities::Name;
use crate::utilities::Simplifier;
use crate::utilities::compare_names;
use crate::utilities::is_sorted;
use crate::utilities::sorted;

/// `comm(communications, process)`: replaces, in every multi-action, the actions that communicate
/// by the result of their communication, without the summands that `filter` removes, as mCRL2's
/// `linearise_communication.h`.
///
/// A communication `a₁ | … | aₙ -> c` applies to actions with the names `a₁, …, aₙ` and equal
/// arguments, and replaces them by `c` with those arguments. Every communication is applied as
/// often as possible, and its results do not communicate again. Since the arguments are open
/// terms, a summand becomes one summand for every way in which the communications can apply,
/// with the condition that the communicating arguments are equal and that no communication
/// applies to the remaining actions. These conditions are rewritten by `rewriter` while the ways
/// are chosen, so that a choice whose condition is `false` is not extended.
///
/// The result is that of FSAlib's `commExpr`, which is proved correct against the book's
/// Def. 15.2.13: the condition that no communication applies is the negation of every match, as
/// FSAlib's `⋀ₘ ¬χ(m)`, not of every pair, as in `mcrl22lps`, which loses multi-actions such as
/// `a(1)|b(1)|c(2)` under `a|b|c -> d`. The clauses differ, since FSAlib applies a communication
/// to the rest of every match recursively, but for every valuation the same multi-actions
/// remain.
///
/// Phase 10 of the linearisation, for `comm`, and for `allow` and `block` above it when `filter`
/// is given.
///
/// # Preconditions
///
/// `process` is well formed, so every multi-action is sorted (see [is_sorted]), which the search
/// for the actions of a communication requires. No action name occurs in the left-hand sides of
/// two communications, and no result occurs in the left-hand side of another communication, so
/// that the results do not communicate again; type checking guarantees both. This is FSAlib's
/// `Comm.Independent`, except that a result may occur in its own left-hand side, as in
/// `a | a -> a`, which the toolset accepts. These are checked in debug builds. The rewriter of `rewriter` knows the sorts and
/// functions of the conditions of `process`.
///
/// # Postconditions
///
/// The result is well formed. It is strongly bisimilar to `comm(communications, process)`, and,
/// with `filter`, to that process filtered by `filter`.
pub fn communication<R: RewriteEngine>(
    process: LinearProcess,
    communications: &[CommunicationExpression],
    filter: Option<&MultiActionFilter>,
    simplifier: Simplifier,
    rewriter: &mut ConditionRewriter<R>,
) -> LinearProcess {
    debug_assert!(
        left_hand_sides_are_disjoint(communications),
        "an action occurs in the left-hand sides of two communications"
    );
    debug_assert!(
        results_do_not_communicate(communications),
        "the result of a communication occurs in the left-hand side of another"
    );
    let rules: Vec<Rule> = communications.iter().map(Rule::new).collect();

    let mut action_summands = Vec::new();
    for summand in &process.action_summands {
        debug_assert!(is_sorted(&summand.action), "the multi-action is not sorted");
        let mut communicator = Communicator {
            actions: &summand.action.actions,
            rules: &rules,
            filter,
            simplifier,
            rewriter,
            results: Vec::new(),
        };
        let positions: Vec<usize> = (0..summand.action.actions.len()).collect();
        communicator.choose(&positions, &mut Vec::new(), &mut Vec::new(), summand.condition.clone());

        // Equal actions at different positions communicate in the same way, which gives the same
        // result more than once. `unique` only removes those; the order stays that of the results.
        action_summands.extend(
            communicator
                .results
                .into_iter()
                .map(|(actions, condition)| (sorted(MultiAction::untimed(actions)), condition))
                .filter(|(action, _)| filter.is_none_or(|filter| filter.keep(action)))
                .unique()
                .map(|(action, condition)| {
                    ActionSummand::new(
                        summand.summation_variables.clone(),
                        condition,
                        action,
                        summand.next_state.clone(),
                    )
                }),
        );
    }

    debug_assert!(
        action_summands
            .iter()
            .all(|summand| filter.is_none_or(|filter| filter.keep(&summand.action))),
        "a summand that the filter removes was built"
    );
    process.with_action_summands(action_summands)
}

/// Returns true iff no action name occurs in the left-hand sides of two of `communications`.
fn left_hand_sides_are_disjoint(communications: &[CommunicationExpression]) -> bool {
    communications
        .iter()
        .flat_map(|communication| communication.from.0.iter().unique())
        .all_unique()
}

/// Returns true iff the result of no communication of `communications` occurs in the left-hand
/// side of another one.
fn results_do_not_communicate(communications: &[CommunicationExpression]) -> bool {
    communications.iter().enumerate().all(|(index, communication)| {
        communications
            .iter()
            .enumerate()
            .all(|(other, rule)| other == index || !rule.from.0.contains(&communication.to))
    })
}

/// A communication `from -> to`, with the names of `from` sorted as [Name]s, which is the order
/// of the names of a sorted multi-action, so that [Communicator::matches] finds the actions of
/// `from` in one pass over the actions.
struct Rule {
    from: Vec<Name>,
    to: ATermString,
}

impl Rule {
    /// The rule of `communication`.
    fn new(communication: &CommunicationExpression) -> Self {
        let rule = Rule {
            from: communication
                .from
                .0
                .iter()
                .cloned()
                .map(StructuralOrd)
                .sorted()
                .collect(),
            to: communication.to.clone(),
        };
        debug_assert!(rule.from.is_sorted(), "the left-hand side is not sorted");
        rule
    }
}

/// The ways in which the communications apply to one sorted multi-action.
struct Communicator<'a, 'r, R> {
    /// The actions of the multi-action, sorted (see [is_sorted]).
    actions: &'a [Action],
    rules: &'a [Rule],
    filter: Option<&'a MultiActionFilter>,
    simplifier: Simplifier,
    rewriter: &'a mut ConditionRewriter<'r, R>,
    /// The multi-actions found so far, with the conditions under which they are the result,
    /// which include the condition of the summand.
    results: Vec<(Vec<Action>, DataExpression)>,
}

impl<R: RewriteEngine> Communicator<'_, '_, R> {
    /// Adds a result for every way to apply the communications to the actions at `remaining`,
    /// given the actions `produced` by communications so far, the actions at `alone` that take
    /// part in no communication, and the condition of these choices.
    ///
    /// `remaining` and `alone` are increasing, and every position of `alone` is before those of
    /// `remaining`.
    fn choose(
        &mut self,
        remaining: &[usize],
        produced: &mut Vec<Action>,
        alone: &mut Vec<usize>,
        condition: DataExpression,
    ) {
        debug_assert!(
            remaining.is_sorted() && alone.is_sorted() && is_before(alone, remaining),
            "the positions are not increasing"
        );
        let Some((&first, rest)) = remaining.split_first() else {
            self.finish(produced, alone, condition);
            return;
        };
        let action = &self.actions[first];

        // The action at first takes part in no communication.
        if self.may_contain(&action.label.name) {
            alone.push(first);
            self.choose(rest, produced, alone, condition.clone());
            alone.pop();
        }

        // The action at first communicates with actions after it.
        for rule in self.rules {
            let Some(index) = rule.from.iter().position(|name| name.0 == action.label.name) else {
                continue;
            };
            if !self.may_contain(&rule.to) {
                continue;
            }

            let mut others = rule.from.clone();
            others.remove(index);
            for group in self.matches(&others, rest) {
                let Some(equal) = self.equal_arguments(first, &group) else {
                    continue;
                };
                let condition = self.rewriter.rewrite(self.simplifier.and(&condition, &equal));
                if self.simplifier.is_false(&condition) || self.rewriter.is_false(&condition) {
                    continue;
                }

                let remaining: Vec<usize> = rest
                    .iter()
                    .copied()
                    .filter(|position| !group.contains(position))
                    .collect();
                produced.push(Action::new(
                    ActionLabel::new(rule.to.clone(), action.label.sorts.clone()),
                    action.arguments.clone(),
                ));
                self.choose(&remaining, produced, alone, condition);
                produced.pop();
            }
        }
    }

    /// Adds the result of the choices of [Communicator::choose] when no actions remain, under the
    /// condition that no communication applies to the actions at `alone`.
    fn finish(&mut self, produced: &[Action], alone: &[usize], mut condition: DataExpression) {
        for rule in self.rules {
            for group in self.matches(&rule.from, alone) {
                let (first, others) = group.split_first().expect("a communication has actions");
                if let Some(equal) = self.equal_arguments(*first, others) {
                    condition = self.simplifier.and(&condition, &self.simplifier.not(&equal));
                }
            }
        }
        let condition = self.rewriter.rewrite(condition);
        if self.simplifier.is_false(&condition) || self.rewriter.is_false(&condition) {
            return;
        }

        let actions = produced
            .iter()
            .cloned()
            .chain(alone.iter().map(|position| self.actions[*position].clone()))
            .collect();
        self.results.push((actions, condition));
    }

    /// Every increasing list of positions in `positions` whose actions have exactly the names
    /// `names`.
    ///
    /// Requires that `names` is sorted, that `positions` is increasing, and that the actions at
    /// `positions` are sorted by name in the order of [Name]: the search takes the names in order
    /// and only looks after the position of the previous one. This is checked in debug builds.
    fn matches(&self, names: &[Name], positions: &[usize]) -> Vec<Vec<usize>> {
        debug_assert!(names.is_sorted(), "the names are not sorted");
        debug_assert!(positions.is_sorted(), "the positions are not increasing");
        debug_assert!(
            positions
                .iter()
                .map(|position| &self.actions[*position].label.name)
                .is_sorted_by(|lhs, rhs| compare_names(lhs, rhs).is_le()),
            "the actions are not sorted in the order of the names"
        );
        let mut result = Vec::new();
        self.extend_match(names, positions, &mut Vec::new(), &mut result);
        result
    }

    /// Adds to `result` every extension of `chosen` by the positions in `positions` that have the
    /// names `names`, in order. Since the actions are sorted by name, the positions of a later
    /// name follow those of an earlier one.
    ///
    /// Requires that `names` is sorted and `positions` is increasing, which is checked in debug
    /// builds.
    fn extend_match(&self, names: &[Name], positions: &[usize], chosen: &mut Vec<usize>, result: &mut Vec<Vec<usize>>) {
        debug_assert!(
            names.is_sorted() && positions.is_sorted(),
            "the names are not sorted or the positions are not increasing"
        );
        let Some((name, names)) = names.split_first() else {
            result.push(chosen.clone());
            return;
        };
        for (index, position) in positions.iter().enumerate() {
            if self.actions[*position].label.name == name.0 {
                chosen.push(*position);
                self.extend_match(names, &positions[index + 1..], chosen, result);
                chosen.pop();
            }
        }
    }

    /// The condition that the arguments of the actions at `others` are equal to those of the
    /// action at `first`, or `None` when their sorts differ, so that they are never equal.
    fn equal_arguments(&self, first: usize, others: &[usize]) -> Option<DataExpression> {
        let first = &self.actions[first];
        let mut condition = DataExpression::bool_literal(true);
        for other in others.iter().map(|position| &self.actions[*position]) {
            if other.label.sorts != first.label.sorts || other.arguments.len() != first.arguments.len() {
                return None;
            }
            for ((sort, lhs), rhs) in first.label.sorts.iter().zip(&first.arguments).zip(&other.arguments) {
                condition = self.simplifier.and(&condition, &self.simplifier.equal(sort, lhs, rhs));
            }
        }
        Some(condition)
    }

    /// Returns false only if the filter removes every multi-action with an action named `name`.
    fn may_contain(&self, name: &ATermString) -> bool {
        self.filter.is_none_or(|filter| filter.may_contain(name))
    }
}

/// Returns true iff every position of `before` is smaller than every position of `after`.
///
/// Requires that `before` and `after` are increasing, which is checked in debug builds.
fn is_before(before: &[usize], after: &[usize]) -> bool {
    debug_assert!(
        before.is_sorted() && after.is_sorted(),
        "the positions are not increasing"
    );
    before
        .last()
        .zip(after.first())
        .is_none_or(|(last, first)| last < first)
}

#[cfg(test)]
mod tests {
    use merc_aterm::ATermString;
    use merc_data::DataExpression;
    use merc_data::DataVariable;
    use merc_data::SortExpression;
    use merc_lps::Action;
    use merc_lps::ActionLabel;
    use merc_lps::MultiAction;
    use merc_sabre::NaiveRewriter;

    use super::communication;
    use crate::CommunicationExpression;
    use crate::MultiActionName;
    use crate::operators::MultiActionFilter;
    use crate::operators::tests::names;
    use crate::operators::tests::process;
    use crate::utilities::ConditionRewriter;
    use crate::utilities::Simplifier;
    use crate::utilities::sorted;

    fn comm(from: &[&str], to: &str) -> CommunicationExpression {
        CommunicationExpression {
            from: MultiActionName(from.iter().map(|name| ATermString::new(*name)).collect()),
            to: ATermString::new(to),
        }
    }

    #[test]
    fn test_communication_without_data() {
        let result = communication(
            process(&[&["a", "b"], &["a", "a", "b", "b"], &["a"]]),
            &[comm(&["b", "a"], "c")],
            None,
            Simplifier::Syntactic,
            &mut ConditionRewriter::<NaiveRewriter>::disabled(),
        );
        assert_eq!(names(&result), [vec!["c"], vec!["c", "c"], vec!["a"]]);
    }

    #[test]
    fn test_inline_allow_prunes_communications() {
        let allowed = [MultiActionName(vec![ATermString::new("c")])];
        let result = communication(
            process(&[&["a", "b"], &["a"]]),
            &[comm(&["a", "b"], "c")],
            Some(&MultiActionFilter::allow(&allowed)),
            Simplifier::Syntactic,
            &mut ConditionRewriter::<NaiveRewriter>::disabled(),
        );
        assert_eq!(names(&result), [vec!["c"]]);
    }

    #[test]
    fn test_communication_with_open_arguments() {
        let bool_ = SortExpression::bool();
        let action = |name: &str, variable: &str| {
            Action::new(
                ActionLabel::new(ATermString::new(name), vec![bool_.clone()]),
                vec![DataVariable::with_sort(variable, bool_.copy()).into()],
            )
        };
        let mut process = process(&[&[]]);
        process.action_summands[0].action.actions = vec![action("a", "x"), action("b", "y")];
        process.action_summands[0].action = sorted(process.action_summands[0].action.clone());

        let result = communication(
            process,
            &[comm(&["a", "b"], "c")],
            None,
            Simplifier::Syntactic,
            &mut ConditionRewriter::<NaiveRewriter>::disabled(),
        );

        // Either the actions do not communicate, when x != y, or they do, when x == y.
        assert_eq!(names(&result), [vec!["a", "b"], vec!["c"]]);
        let x: DataExpression = DataVariable::with_sort("x", bool_.copy()).into();
        let y: DataExpression = DataVariable::with_sort("y", bool_.copy()).into();
        let equal = DataExpression::equal(&bool_, &x, &y);
        assert_eq!(result.action_summands[0].condition, DataExpression::negation(&equal));
        assert_eq!(result.action_summands[1].condition, equal);
    }

    /// `a(x) | b(x) | c(y)` does not communicate when `x != y`. The guard of `mcrl22lps`, a
    /// disjunction over the pairs of actions in a match, is `false` here, so that it loses this
    /// summand (confirmed with `mcrl22lps` on `a(1) | b(1) | c(2)` at `730e4f7168`); the guard
    /// here is the negation of the match, as in FSAlib's `MultiAction.comm`.
    #[test]
    fn test_three_party_communication_with_unequal_arguments() {
        let bool_ = SortExpression::bool();
        let variable = |name: &str| -> DataExpression { DataVariable::with_sort(name, bool_.copy()).into() };
        let action = |name: &str, argument: &str| {
            Action::new(
                ActionLabel::new(ATermString::new(name), vec![bool_.clone()]),
                vec![variable(argument)],
            )
        };
        let mut process = process(&[&[]]);
        process.action_summands[0].action = sorted(MultiAction::untimed(vec![
            action("a", "x"),
            action("b", "x"),
            action("c", "y"),
        ]));

        let result = communication(
            process,
            &[comm(&["a", "b", "c"], "d")],
            None,
            Simplifier::Syntactic,
            &mut ConditionRewriter::<NaiveRewriter>::disabled(),
        );

        assert_eq!(names(&result), [vec!["a", "b", "c"], vec!["d"]]);
        let equal = DataExpression::equal(&bool_, &variable("x"), &variable("y"));
        assert_eq!(result.action_summands[0].condition, DataExpression::negation(&equal));
        assert_eq!(result.action_summands[1].condition, equal);
    }
}
