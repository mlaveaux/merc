use merc_lps::LinearProcessSpecification;
use merc_lps::transformations::remove_false_summands;
use merc_lps::transformations::remove_unused_global_variables;
use merc_lps::transformations::remove_unused_summation_variables;
use merc_lps::transformations::rewrite_conditions;
use merc_sabre::RewriteEngine;

use crate::LineariseOptions;
use crate::utilities::ConditionRewriter;
use crate::utilities::Simplifier;

/// Phase 12 of the linearisation: the transformations of `merc_lps` that only change the form of
/// the result, as `mcrl22lps` applies them by default.
///
/// - [rewrite_conditions] rewrites every condition by `rewriter`, and removes the summands whose
///   condition is then `false`; without rewriting, [remove_false_summands] removes those whose
///   condition the simplifier made `false`.
/// - With [LineariseOptions::remove_unused_summation_variables],
///   [remove_unused_summation_variables] removes the summation variables that do not occur in
///   their summand.
/// - [remove_unused_global_variables] removes the global variables, and the don't-care
///   variables of Phase 9, that no longer occur.
///
/// Each of them is also a transformation of its own, which `merc-lps` applies to any LPS. The
/// result is strongly bisimilar to `lps`.
pub fn cleanup<R: RewriteEngine>(
    lps: LinearProcessSpecification,
    options: &LineariseOptions,
    simplifier: Simplifier,
    rewriter: &mut ConditionRewriter<R>,
) -> LinearProcessSpecification {
    let lps = match rewriter.engine() {
        Some(engine) => rewrite_conditions(lps, engine),
        None if simplifier == Simplifier::Syntactic => remove_false_summands(lps),
        None => lps,
    };
    let lps = if options.remove_unused_summation_variables {
        remove_unused_summation_variables(lps)
    } else {
        lps
    };
    remove_unused_global_variables(lps)
}
