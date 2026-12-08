//! Hand-written tests of Phases 4 and 10: the operators `||`, `comm`, `hide`, `rename`, `allow` and
//! `block` above the sequential processes. Every case must be linearised and, with the toolset available, be strongly bisimilar
//! to the toolset's linearisation (see `run_linearisation_test_case`).

mod common;

use merc_linearisation::LinearisationError;
use merc_linearisation::LineariseOptions;
use test_case::test_case;

use common::Expected;
use common::Outcome;
use common::linearise_text;
use common::run_linearisation_test_case;

#[test_case("operator_hide", "act a, b; proc P = a . b . P; init hide({a}, P);" ; "hide")]
#[test_case("operator_hide_to_tau", "act a, b; init hide({a}, a | b . a);" ; "hide_to_tau")]
#[test_case("operator_hide_sum", "act a: Bool; init hide({a}, sum x: Bool . a(x) . delta);" ; "hide_sum")]
#[test_case("operator_rename", "act a, b: Bool; proc P(x: Bool) = a(x) . P(!x); init rename({a -> b}, P(true));" ; "rename")]
#[test_case("operator_rename_multi_action", "act a, b, c; init rename({c -> a}, c | b . c);" ; "rename_multi_action")]
#[test_case("operator_allow", "act a, b, c; proc P = a . P + b | c . P + c . P; init allow({a, b | c}, P);" ; "allow")]
#[test_case("operator_block", "act a, b; proc P = a . P + b . P; init block({b}, P);" ; "block")]
#[test_case("operator_allow_terminate", "act a, b; init allow({a}, a . b + a);" ; "allow_terminate")]
#[test_case("operator_nested", "act a, b, c; proc P(n: Nat) = (n < 3) -> a . P(n + 1) + b . c; init hide({b}, allow({a, b}, rename({c -> a}, P(0))));" ; "nested")]
#[test_case("operator_parallel_equation", "act a: Nat; b; proc P(n: Nat) = hide({b}, Q(n)); Q(n: Nat) = (n < 2) -> a(n) . b . Q(n + 1); init P(0);" ; "parallel_equation")]
#[test_case("operator_merge", "act a, b; proc P = a . P; Q = b . Q; init P || Q;" ; "merge")]
#[test_case("operator_merge_data", "act a: Nat; b: Bool; proc P(n: Nat) = (n < 2) -> a(n) . P(n + 1); Q(x: Bool) = b(x) . Q(!x); init P(0) || Q(true);" ; "merge_data")]
#[test_case("operator_merge_same_process", "act a: Nat; proc P(n: Nat) = (n < 2) -> a(n) . P(n + 1); init P(0) || P(1);" ; "merge_same_process")]
#[test_case("operator_merge_terminate", "act a, b; init a || b . a;" ; "merge_terminate")]
#[test_case("operator_merge_one_terminates", "act a, b; proc Q = b . Q; init a || Q;" ; "merge_one_terminates")]
#[test_case("operator_merge_sum", "act a, b: Bool; proc P = sum x: Bool . a(x) . P; Q = sum x: Bool . b(x) . Q; init P || Q;" ; "merge_sum")]
#[test_case("operator_comm", "act s, r, c: Nat; proc S(n: Nat) = (n < 3) -> s(n) . S(n + 1); R = sum m: Nat . (m < 3) -> r(m) . R; init allow({c}, comm({s | r -> c}, S(0) || R));" ; "comm")]
#[test_case("operator_comm_block", "act s, r, c: Bool; proc S = s(true) . S; R = sum m: Bool . r(m) . R; init block({s, r}, comm({s | r -> c}, S || R));" ; "comm_block")]
#[test_case("operator_comm_open", "act s, r, c: Bool; proc S = sum x: Bool . s(x) . S; R = sum y: Bool . r(y) . R; init comm({s | r -> c}, S || R);" ; "comm_open")]
#[test_case("operator_comm_three", "act a, b, d, c; proc P = a . P; Q = b . Q; T = d . T; init allow({c}, comm({a | b | d -> c}, P || Q || T));" ; "comm_three")]
#[test_case("operator_comm_self", "act a; init comm({a | a -> a}, a || a);" ; "comm_self")]
#[test_case("operator_comm_multi_action", "act a, b, c; init comm({a | b -> c}, a | b | a);" ; "comm_multi_action")]
#[test_case("operator_comm_hide", "act s, r, c, d; proc S = s . d . S; R = r . R; init hide({c}, allow({c, d}, comm({s | r -> c}, S || R)));" ; "comm_hide")]
#[test_case("operator_parallel_equations", "act a, b, c; proc P = Q || R; Q = a . b . Q; R = b . R; Top = allow({a, c}, comm({b | b -> c}, P)); init Top;" ; "parallel_equations")]
#[test_case("operator_allow_rename_merge", "act a, b; init allow({a | b}, rename({a -> b}, a) || a);" ; "allow_rename_merge")]
#[test_case("operator_allow_comm_merge", "act a, b, c; init allow({c | a}, comm({a | b -> c}, a || b || a));" ; "allow_comm_merge")]
#[test_case("operator_block_rename_merge", "act a, b; init block({b}, rename({a -> b}, a || b . a) || a);" ; "block_rename_merge")]
#[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
fn operator(name: &str, text: &str) {
    for options in [LineariseOptions::default(), LineariseOptions::naive()] {
        let outcome = linearise_text(text, &options);
        assert!(matches!(outcome, Outcome::Linearised(_)), "{outcome}");
    }
    run_linearisation_test_case(name, text, Expected::Success);
}

/// The error of linearising `text`.
fn error(text: &str) -> LinearisationError {
    match linearise_text(text, &LineariseOptions::default()) {
        Outcome::NotLinearised(_, error) => error,
        outcome => panic!("expected a linearisation error, got {outcome}"),
    }
}

#[test]
#[cfg_attr(miri, ignore)]
fn test_parallel_in_sequential_context() {
    assert_eq!(
        error("act a, b; proc P = hide({a}, a . P); init b . P;"),
        LinearisationError::ParallelInSequentialContext {
            process: "init".to_string()
        }
    );
    assert_eq!(
        error("act a, b; proc P = a . P; init hide({a}, b . hide({b}, P));"),
        LinearisationError::ParallelInSequentialContext {
            process: "init".to_string()
        }
    );
    assert_eq!(
        error("act a, b, c; init (a || b) . c;"),
        LinearisationError::ParallelInSequentialContext {
            process: "init".to_string()
        }
    );
    assert_eq!(
        error("act a, b; proc P = a . P; Q = b . (P || P); init Q;"),
        LinearisationError::ParallelInSequentialContext {
            process: "Q".to_string()
        }
    );
}

#[test]
#[cfg_attr(miri, ignore)]
fn test_unguarded_parallel_recursion() {
    assert_eq!(
        error("act a; proc P = hide({a}, Q); Q = allow({a}, P); init P;"),
        LinearisationError::Unguarded {
            cycle: vec!["P".to_string(), "Q".to_string()]
        }
    );
}
