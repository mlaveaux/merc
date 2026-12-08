//! The transformations of `merc_lps` that remove process parameters or merge summands, applied
//! to linearisations, keep the behaviour by the reference explorer, and remove what they are meant
//! to remove.

mod common;

use merc_linearisation::LineariseOptions;
use merc_lps::LinearProcessSpecification;
use merc_lps::transformations::cluster_summands;
use merc_lps::transformations::eliminate_constant_parameters;
use merc_lps::transformations::remove_duplicate_summands;
use merc_lps::transformations::remove_unreachable_summands;
use merc_lps::transformations::remove_unreachable_summands_explicit;
use merc_lps::transformations::remove_unused_parameters;
use merc_lps::transformations::resolve_name_clashes;
use merc_sabre::InnermostRewriter;
use merc_sabre::RewriteSpecification;

use common::compare_with_reference;
use common::linearise;
use common::lower_text;

/// The number of states that the reference explorer explores at most.
const MAX_STATES: usize = 1000;

/// The default linearisation of `text`.
fn linearised(text: &str) -> LinearProcessSpecification {
    let spec = lower_text(text).unwrap_or_else(|outcome| panic!("the specification is not lowered: {outcome}"));
    linearise(&spec, &LineariseOptions::default()).expect("the specification is linearised")
}

/// The names of the process parameters of `lps`.
fn parameters(lps: &LinearProcessSpecification) -> Vec<String> {
    lps.process_parameters
        .iter()
        .map(|parameter| parameter.name().to_string())
        .collect()
}

/// `b` is only read to compute its own next value, so it does not influence the behaviour.
#[test]
#[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
fn test_parameter_that_only_feeds_itself_is_removed() {
    let text = "act a: Nat; \
        proc P(n: Nat, b: Bool) = (n < 3) -> a(n) . P(n + 1, !b) + (n == 3) -> a(n) . P(0, b); \
        init P(0, true);";
    let lps = linearised(text);
    assert_eq!(parameters(&lps), ["n", "b"], "{lps}");

    let (result, removed) = remove_unused_parameters(lps);
    assert_eq!(parameters(&result), ["n"], "{result}");
    assert_eq!(removed.len(), 1);
    assert!(compare_with_reference(text, &[("parelm", &result)], MAX_STATES));
}

/// After the communication, `Q` only ever receives `d1`, its initial value, so `m` is constant
/// in the whole LPS, but not in `Q` alone, which is what the elimination per component sees.
#[test]
#[cfg_attr(miri, ignore)]
fn test_parameter_constant_by_communication_is_eliminated() {
    let text = "sort D = struct d1 | d2 | d3; \
        act s, r, c, t: D; \
        proc P = s(d1) . P; \
        Q(m: D) = sum x: D. r(x) . Q(x) + t(m) . Q(m); \
        init allow({c, t}, comm({s | r -> c}, P || Q(d1)));";
    let lps = linearised(text);
    assert!(parameters(&lps).contains(&"m".to_string()), "{lps}");

    let mut rewriter = InnermostRewriter::new(&RewriteSpecification::from_data_specification(&lps.data_specification));
    let (lps, _) = resolve_name_clashes(lps);
    let (result, eliminated) = eliminate_constant_parameters(lps, &mut rewriter);
    assert!(!parameters(&result).contains(&"m".to_string()), "{result}");
    assert_eq!(eliminated.len(), 1, "{result}");
    assert!(compare_with_reference(text, &[("constelm", &result)], MAX_STATES));
}

/// The number of action summands of `lps` for every action label, by name.
fn labels(lps: &LinearProcessSpecification) -> Vec<String> {
    let mut labels: Vec<String> = lps
        .action_summands
        .iter()
        .map(|summand| {
            summand
                .action
                .actions
                .iter()
                .map(|action| action.label.name.to_string())
                .collect::<Vec<_>>()
                .join("|")
        })
        .collect();
    labels.sort();
    labels
}

/// The three `a` summands become one, over two selectors with one valuation that is never
/// enabled, and the `b` summand stays.
#[test]
#[cfg_attr(miri, ignore)]
fn test_summands_with_the_same_labels_are_clustered() {
    let text = "act a: Nat; b; \
        proc P(n: Nat) = (n < 3) -> a(n) . P(n + 1) + (n == 3) -> a(0) . P(0) \
            + (n > 3) -> a(n + 1) . P(n) + b . P(2); \
        init P(0);";
    let (lps, _) = resolve_name_clashes(linearised(text));
    assert_eq!(labels(&lps), ["a", "a", "a", "b"], "{lps}");

    let (result, groups) = cluster_summands(lps);
    assert_eq!(labels(&result), ["a", "b"], "{result}");
    assert_eq!(groups.iter().map(Vec::len).max(), Some(3));
    assert!(compare_with_reference(text, &[("cluster", &result)], MAX_STATES));
}

/// The summation variables of the merged summands are shared per sort, and a summand without a
/// summation variable of some sort leaves the shared one unused.
#[test]
#[cfg_attr(miri, ignore)]
fn test_clustering_shares_summation_variables_per_sort() {
    let text = "sort D = struct d1 | d2; \
        act a: D # Bool; \
        proc P(x: D, y: Bool) = sum d: D. a(d, y) . P(d, y) \
            + sum b: Bool. sum e: D. (b != y) -> a(e, b) . P(x, b) \
            + a(x, true) . P(d2, false); \
        init P(d1, true);";
    let (lps, _) = resolve_name_clashes(linearised(text));
    assert_eq!(labels(&lps), ["a", "a", "a"], "{lps}");

    let (result, _) = cluster_summands(lps);
    assert_eq!(labels(&result), ["a"], "{result}");
    // Two selectors, one shared variable of sort D and one of sort Bool.
    assert_eq!(result.action_summands[0].summation_variables.len(), 4, "{result}");
    assert!(compare_with_reference(text, &[("cluster", &result)], MAX_STATES));
}

/// Two equal alternatives give two equal summands, of which one is removed.
#[test]
#[cfg_attr(miri, ignore)]
fn test_duplicate_summands_are_removed() {
    let text = "act a, b; \
        proc P(n: Nat) = (n < 2) -> a . P(n + 1) + (n < 2) -> a . P(n + 1) + (n == 2) -> b . P(0); \
        init P(0);";
    let lps = linearised(text);
    assert_eq!(labels(&lps), ["a", "a", "b"], "{lps}");

    let (result, origin) = remove_duplicate_summands(lps);
    assert_eq!(labels(&result), ["a", "b"], "{result}");
    assert_eq!(origin.len(), 2);
    assert!(compare_with_reference(text, &[("duplicates", &result)], MAX_STATES));
}

/// `P` and `Q` move together, so `P` in its second state and `Q` in its first is never reached,
/// and the summand of `b|c`, which needs that combination, is never enabled.
#[test]
#[cfg_attr(miri, ignore)]
fn test_summands_of_unreachable_control_states_are_removed() {
    let text = "act a, b, c, d; \
        proc P = a . b . P; Q = c . d . Q; \
        init allow({a|c, b|d, b|c}, P || Q);";
    let (lps, _) = resolve_name_clashes(linearised(text));
    assert_eq!(labels(&lps), ["a|c", "b|c", "b|d"], "{lps}");
    let mut rewriter = InnermostRewriter::new(&RewriteSpecification::from_data_specification(&lps.data_specification));

    let (result, origin) = remove_unreachable_summands(lps, &mut rewriter);
    assert_eq!(labels(&result), ["a|c", "b|d"], "{result}");
    assert_eq!(origin.len(), 2);
    assert!(compare_with_reference(text, &[("unreachable", &result)], MAX_STATES));

    // The exploration finds the same, and removes nothing beyond its bound.
    let (lps, _) = resolve_name_clashes(linearised(text));
    let (result, origin) = remove_unreachable_summands_explicit(lps.clone(), &mut rewriter, 1000);
    assert_eq!(labels(&result), ["a|c", "b|d"], "{result}");
    assert_eq!(origin.map(|origin| origin.len()), Some(2));
    let (result, origin) = remove_unreachable_summands_explicit(lps, &mut rewriter, 1);
    assert!(origin.is_none());
    assert_eq!(result.action_summands.len(), 3);
}

/// The control value `f(0)` is `1` only after rewriting, so the summand on `n == 1` is enabled.
/// Comparing the values syntactically removed it, as on the Peterson models of the corpus, where
/// `n = other(1)` is compared with `1 == n`.
#[test]
#[cfg_attr(miri, ignore)]
fn test_control_values_are_compared_after_rewriting() {
    let text = "map f: Nat -> Nat; var n: Nat; eqn f(n) = n + 1; \
        act a, b; \
        proc P(n: Nat) = (n == 0) -> a . P(f(0)) + (n == 1) -> b . P(0); \
        init P(0);";
    let (lps, _) = resolve_name_clashes(linearised(text));
    assert_eq!(labels(&lps), ["a", "b"], "{lps}");
    assert!(
        lps.action_summands
            .iter()
            .flat_map(|summand| summand.next_state.iter().flatten())
            .any(|value| value.to_string().starts_with("f(")),
        "the next value is not rewritten by the linearisation:
{lps}"
    );
    let mut rewriter = InnermostRewriter::new(&RewriteSpecification::from_data_specification(&lps.data_specification));

    let (result, origin) = remove_unreachable_summands(lps, &mut rewriter);
    assert_eq!(labels(&result), ["a", "b"], "{result}");
    assert_eq!(origin.len(), 2);
    assert!(compare_with_reference(text, &[("unreachable", &result)], MAX_STATES));
}

/// `s` is a control parameter although its next values `s + 1` are not closed, since the
/// constraints `s == 0` and `s == 1` of their summands make them `1` and `2`, as the sources
/// and targets of mCRL2's stategraph. So `s` is never `5`, and the summand of `c` goes.
#[test]
#[cfg_attr(miri, ignore)]
fn test_next_values_are_closed_by_the_constraints() {
    let text = "act a, b, c; \
        proc P(s: Nat) = (s == 0) -> a . P(s + 1) + (s == 1) -> b . P(s + 1) + (s == 5) -> c . P(0); \
        init P(0);";
    let (lps, _) = resolve_name_clashes(linearised(text));
    assert_eq!(labels(&lps), ["a", "b", "c"], "{lps}");
    let mut rewriter = InnermostRewriter::new(&RewriteSpecification::from_data_specification(&lps.data_specification));

    let (result, _) = remove_unreachable_summands(lps, &mut rewriter);
    assert_eq!(labels(&result), ["a", "b"], "{result}");
    assert!(compare_with_reference(text, &[("unreachable", &result)], MAX_STATES));
}
