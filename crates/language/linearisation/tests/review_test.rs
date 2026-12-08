//! Adversarial review cases: specifications whose linearisation must be strongly bisimilar to the
//! toolset's (see `run_linearisation_test_case`), for both the default and the naive options.

mod common;

use merc_linearisation::LineariseOptions;
use test_case::test_case;

use common::Expected;
use common::Outcome;
use common::linearise_text;
use common::run_linearisation_test_case;

#[test_case("review_global_shadowed_by_parameter", "act a, b: Nat; glob x: Nat; proc P(x: Nat) = (x < 3) -> a(x) . (b(x) . P(x + 1)); init P(1);" ; "global_shadowed_by_parameter")]
#[test_case("review_parameter_sort_clash", "act a: Nat; b: Bool; proc P(x: Nat) = (x < 2) -> a(x) . Q(x == 0); Q(x: Bool) = b(x) . P(1); init P(0);" ; "parameter_sort_clash")]
#[test_case("review_hide_shadowing_sum", "act a: Nat; b; proc P(n: Nat) = hide({b}, sum n: Nat . (n < 2) -> a(n) . b . delta); init P(5);" ; "hide_shadowing_sum")]
#[test_case("review_rename_merge_then_allow", "act a, b; proc P = a | b . a; init allow({b | b}, rename({a -> b}, P));" ; "rename_merge_then_allow")]
#[test_case("review_hide_then_block", "act a, b; init block({b}, hide({a}, (a | b) . b + a . a));" ; "hide_then_block")]
#[test_case("review_allow_tau_sync", "act a, b; proc P = (a | tau) . b + b; init allow({a}, P);" ; "allow_tau_sync")]
#[test_case("review_parallel_with_args", "act a, b: Nat; proc P(n: Nat, m: Nat) = rename({b -> a}, Q(m, n)); Q(x: Nat, y: Nat) = a(x) . b(y) . a(x + y); init P(1, 2);" ; "parallel_with_args")]
#[test_case("review_sequence_same_process", "act a: Nat; b; proc P(n: Nat) = (n < 2) -> a(n) . Q(n) . Q(n + 1) . P(n + 1); Q(m: Nat) = a(m) . b; init P(0);" ; "sequence_same_process")]
#[test_case("review_duplicate_with_init", "act a; proc P = a . P; init a . P;" ; "duplicate_with_init")]
#[test_case("review_duplicates_differ_by_call", "act a, b; proc P = a . Q; Q = a . P; R = a . S; S = b . R; init P + R;" ; "duplicates_differ_by_call")]
#[test_case("review_lambda_capture", "act a: Nat; proc P(x: Nat) = (x < 2) -> a((lambda y: Nat . x + y)(1)) . P(x + 1); init sum y: Nat . (y == 0) -> P(y);" ; "lambda_capture")]
#[test_case("review_sum_in_tail_scope", "act a, b: Nat; proc P(n: Nat) = sum m: Nat . (m < 2) -> a(m) . (b(m + n) . P(n)); init P(0);" ; "sum_in_tail_scope")]
#[test_case("review_where_capture", "act a: Nat; proc Q(x: Nat) = a(x + y whr y = 1 end) . delta; P(y: Nat) = Q(y); init P(2);" ; "where_capture")]
#[test_case("review_exists_capture", "act a: Nat; proc Q(x: Nat) = (exists y: Nat . y == x && y < 3) -> a(x) . delta; P(y: Nat) = Q(y + 1); init sum y: Nat . (y < 4) -> P(y);" ; "exists_capture")]
#[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
fn review(name: &str, text: &str) {
    for options in [LineariseOptions::default(), LineariseOptions::naive()] {
        let outcome = linearise_text(text, &options);
        assert!(matches!(outcome, Outcome::Linearised(_)), "{outcome}");
    }
    run_linearisation_test_case(name, text, Expected::Success);
}

/// The reserved termination action can not be hidden, renamed or blocked by a specification: the
/// front end, or the linearisation, must reject these, as they do not declare `Terminate`.
#[test_case("act a; init hide({Terminate}, a);" ; "hide_terminate")]
#[test_case("act a; init block({Terminate}, a);" ; "block_terminate")]
#[test_case("act a; init rename({a -> Terminate}, a);" ; "rename_to_terminate")]
#[cfg_attr(miri, ignore)]
fn test_terminate_is_not_an_operand(text: &str) {
    let outcome = linearise_text(text, &LineariseOptions::default());
    assert!(!matches!(outcome, Outcome::Linearised(_)), "{outcome}");
}

/// An instance in assignment notation that leaves a parameter unassigned, outside an equation that
/// has that parameter, is rejected by `mcrl22lps`; it must not be linearised with a free variable.
#[test_case("review_unassigned_parameter_in_other_equation", "act a: Nat; proc P(n: Nat, m: Nat) = a(n + m) . delta; Q(k: Nat) = P(n = k); init Q(1);" ; "other_equation")]
#[test_case("review_unassigned_parameter_in_init", "act a: Nat; proc P(n: Nat, m: Nat) = a(n + m) . delta; init P(n = 1);" ; "init")]
#[cfg_attr(miri, ignore)]
fn test_unassigned_parameter(name: &str, text: &str) {
    run_linearisation_test_case(name, text, Expected::Failure);
}
