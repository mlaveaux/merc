use merc_enumerate::QuantifierKind;
use merc_enumerate::simplify_one_point;
use merc_lps::ActionSummand;
use merc_sabre::RewriteEngine;
use merc_sabre::is_first_order;
use merc_utilities::Boolean;

use crate::linear::LinearProcess;
use crate::utilities::ConditionRewriter;
use crate::utilities::Naming;
use crate::utilities::Substitution;
use crate::utilities::sorted;

/// Eliminates every summation variable `d` of a summand whose condition has a conjunct `d == e`,
/// by the one-point rule of `merc_enumerate` (see [simplify_one_point]): `d` is replaced by `e`
/// in the action and the next state, and the summands whose condition becomes `false` are
/// dropped. The conditions of `comm` are such equalities between the arguments of the
/// communicating actions, and eliminating them before the next `||` gives that operator fewer
/// summation variables to combine, as `mcrl22lps` does unless `-m` (`--no-sumelm`) is given.
///
/// Only the condition is rewritten, as it already is in normal form. The action and the next
/// state are substituted without rewriting, so their form stays as it was, as in mCRL2's
/// `sumelm`. A summand whose condition is not first order, which the rewriter cannot rewrite
/// (see [ConditionRewriter::rewrite]), is kept as it is, and so is every summand when rewriting
/// is disabled.
///
/// Phase 10 of the linearisation, after `comm`.
///
/// # Preconditions
///
/// `process` is well formed, and its conditions are in normal form for the rewriter of
/// `rewriter`.
///
/// # Postconditions
///
/// The result is well formed and strongly bisimilar to `process`: the value of an eliminated
/// variable is the only one for which the condition can hold, so the summand has the same
/// transitions.
pub fn eliminate_sums<R: RewriteEngine>(
    mut process: LinearProcess,
    rewriter: &mut ConditionRewriter<R>,
    names: &mut Naming,
) -> LinearProcess {
    debug_assert!(process.is_well_formed(), "the process is not well formed");
    let Some(engine) = rewriter.engine() else {
        return process;
    };
    process.action_summands.retain_mut(|summand| {
        if summand.summation_variables.is_empty() || !is_first_order(&summand.condition) {
            return true;
        }
        eliminate(summand, engine, names);
        !summand.condition.is_false()
    });
    debug_assert!(process.is_well_formed(), "sum elimination broke the process");
    process
}

/// Eliminates the summation variables of `summand` whose value its condition determines.
fn eliminate<R: RewriteEngine>(summand: &mut ActionSummand, engine: &mut R, names: &mut Naming) {
    let mut condition = summand.condition.clone();
    let (remaining, eliminated) = simplify_one_point(
        engine,
        QuantifierKind::Exists,
        &summand.summation_variables,
        &mut condition,
        &mut [],
    );
    if eliminated.is_empty() {
        return;
    }

    let (variables, values): (Vec<_>, Vec<_>) = eliminated.into_iter().unzip();
    let sigma = Substitution::from_pairs(&variables, values);
    summand.summation_variables = remaining;
    summand.condition = condition;
    // Substituting the arguments can change the order of the actions.
    summand.action = sorted(sigma.apply_multi_action(&summand.action, names));
    for value in summand.next_state.iter_mut().flatten() {
        *value = sigma.apply(value, names);
    }
}

#[cfg(test)]
mod tests {
    use merc_lps::LinearProcessSpecification;
    use merc_sabre::InnermostRewriter;
    use merc_sabre::RewriteSpecification;

    use crate::LineariseOptions;
    use crate::Lineariser;
    use crate::test_utilities::specification;

    /// The linearisation of `text`, with or without sum elimination.
    fn linearise(text: &str, eliminate: bool) -> LinearProcessSpecification {
        let spec = specification(text);
        let rewriter = InnermostRewriter::new(&RewriteSpecification::from_data_specification(&spec.data_specification));
        let options = LineariseOptions {
            eliminate_sums: eliminate,
            ..LineariseOptions::default()
        };
        Lineariser::new(rewriter, options)
            .linearise(&spec)
            .expect("the specification is linearised")
    }

    /// The summation variables of every summand of `lps`.
    fn sums(lps: &LinearProcessSpecification) -> Vec<usize> {
        lps.action_summands
            .iter()
            .map(|summand| summand.summation_variables.len())
            .collect()
    }

    /// The communication `s(n) | r(m)` has the condition `n == m`, after which `m` is replaced by
    /// `n`, also in the action and the next state.
    #[test]
    #[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
    fn test_communicating_arguments_are_eliminated() {
        let text = "act s, r, c: Nat; \
            proc P(k: Nat) = sum n: Nat. (n < 3) -> s(n) . P(n); \
            Q(l: Nat) = sum m: Nat. r(m) . Q(m); \
            init allow({c}, comm({s | r -> c}, P(0) || Q(0)));";
        assert_eq!(sums(&linearise(text, false)), [2]);
        let lps = linearise(text, true);
        assert_eq!(sums(&lps), [1], "{lps}");
        let summand = &lps.action_summands[0];
        let n = summand.summation_variables[0].name().to_string();
        assert_eq!(summand.action.to_string(), format!("c({n})"), "{lps}");
        assert!(
            summand.next_state.iter().flatten().all(|value| value.to_string() == n),
            "{lps}"
        );
    }
}
