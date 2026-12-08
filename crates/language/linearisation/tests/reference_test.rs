//! The reference explorer of the tests, on small specifications.

mod common;

use itertools::Itertools;
use merc_linearisation::lower_process_specification;
use merc_process::ProcessSpecification;
use merc_sabre::InnermostRewriter;
use merc_sabre::RewriteSpecification;
use merc_syntax::UntypedProcessSpecification;

use common::reference::ReferenceError;
use common::reference::ReferenceLts;
use common::reference::explore;

/// The transition system of `text`, with its labels as text.
fn lts(text: &str) -> Result<ReferenceLts, ReferenceError> {
    let spec = UntypedProcessSpecification::parse(text).expect("the specification should parse");
    let spec = ProcessSpecification::from_untyped(spec).expect("the specification should type check");
    let spec = lower_process_specification(&spec);
    let mut rewriter = InnermostRewriter::new(&RewriteSpecification::from_data_specification(&spec.data_specification));
    explore(&spec, &mut rewriter, 100)
}

/// The labels of the transitions of `lts`, as `a(1)|b`.
fn labels(lts: &ReferenceLts) -> Vec<String> {
    lts.transitions
        .iter()
        .map(|(_, label, _)| {
            if label.is_empty() {
                return "tau".to_string();
            }
            label
                .iter()
                .map(|(name, arguments)| {
                    if arguments.is_empty() {
                        name.clone()
                    } else {
                        format!("{name}({})", arguments.join(", "))
                    }
                })
                .join("|")
        })
        .collect()
}

/// `a . b` terminates after `b`: the terminated state does `Terminate` to a state without
/// transitions.
#[test]
#[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
fn test_termination_is_a_terminate_step() {
    let lts = lts("act a, b; init a . b;").expect("explorable");
    assert_eq!(lts.states, 4);
    assert_eq!(labels(&lts), ["a", "b", "Terminate"]);
}

/// `a || b` interleaves and synchronises, and terminates once, after both.
#[test]
#[cfg_attr(miri, ignore)]
fn test_merge_terminates_after_both() {
    let lts = lts("act a, b; init a || b;").expect("explorable");
    let mut labels = labels(&lts);
    labels.sort();
    assert_eq!(labels, ["Terminate", "a", "a", "a|b", "b", "b"]);
}

/// Communication applies per list of equal arguments, as often as possible.
#[test]
#[cfg_attr(miri, ignore)]
fn test_communication_on_values() {
    let lts =
        lts("act a, b, c: Bool; init comm({a | b -> c}, a(true) | b(true) | a(false) | b(true));").expect("explorable");
    assert_eq!(labels(&lts)[0], "a(false)|b(true)|c(true)");
}

/// A sum ranges over the values of a `struct` sort, also with arguments of a finite sort.
#[test]
#[cfg_attr(miri, ignore)]
fn test_sum_over_finite_sorts() {
    let lts = lts("sort D = struct d1 | d2(Bool); act a: D; init sum x: D . a(x);").expect("explorable");
    assert_eq!(lts.transitions.len(), 4);
}

/// A sum over `Nat` cannot be enumerated.
#[test]
#[cfg_attr(miri, ignore)]
fn test_sum_over_infinite_sort_is_rejected() {
    assert!(matches!(
        lts("act a: Nat; init sum n: Nat . a(n);"),
        Err(ReferenceError::NotEnumerable(_))
    ));
}
