//! The examples of Groote and Mousavi, *Modeling and Analysis of Communicating Systems*, Ch. 10
//! and 15, as FSAlib formalises them in `FSAlibTests/MCRL2Linearization.lean`,
//! `MCRL2LinearParallel.lean` and `MCRL2CommunicationExpr.lean`. Every case must be linearised
//! and, with the toolset available, be strongly bisimilar to the toolset's linearisation (see
//! `run_linearisation_test_case`). The unit tests of the phases check the intermediate results
//! that FSAlib computes for the same examples.
//!
//! The three-party communication `comm({a|b|c -> d}, a(1)|b(1)|c(2))` of FSAlib's tests is not
//! here, since `mcrl22lps` loses its only step (see `bug/mcrl22lps_three_party_communication.md`);
//! the unit test `test_three_party_communication_with_unequal_arguments` covers it.

mod common;

use test_case::test_case;

use merc_linearisation::LinearisationError;
use merc_linearisation::LineariseOptions;

use common::Expected;
use common::Outcome;
use common::linearise_text;
use common::run_linearisation_test_case;

// Ex. 10.2.2: the right operand X + Y gets a fresh equation.
#[test_case("book_10_2_2", "act a, b; proc X = a . (X + Y); Y = b . Y; init X;", Expected::Success ; "example_10_2_2")]
// tau guards.
#[test_case("book_tau_loop", "proc X = tau . X; init X;", Expected::Success ; "tau_loop")]
// Unguarded after unfolding, although neither equation is unguarded in itself.
#[test_case("book_unguarded", "act a; proc X = Y; Y = X; init X;", Expected::Failure ; "unguarded")]
// Termination (the erratum of FSAlib's `terminate_lps_step_none`): X = a terminates after a,
// rather than becoming a . delta.
#[test_case("book_terminate", "act a; proc X = a; init X;", Expected::Success ; "terminate")]
// Ex. 10.2.13 without time: neither component terminates.
#[test_case("book_10_2_13", "act throw, catch; proc X = throw . X; Y = catch . Y; init X || Y;", Expected::Success ; "example_10_2_13")]
// A terminating component in parallel with one that does not terminate: no termination.
#[test_case("book_once_loop", "act a, b; proc X = a; Y = b . Y; init X || Y;", Expected::Success ; "once_loop")]
// Two terminating components terminate together.
#[test_case("book_once_once", "act a, b; proc X = a; Y = b; init X || Y;", Expected::Success ; "once_once")]
// Keiren's note: a|b -> c on a(e₂)|b(e₄), with equal and with different arguments.
#[test_case("book_comm_note_equal", "act a, b, c: Nat; init comm({a | b -> c}, a(2) | b(2));", Expected::Success ; "comm_note_equal")]
#[test_case("book_comm_note_different", "act a, b, c: Nat; init comm({a | b -> c}, a(2) | b(4));", Expected::Success ; "comm_note_different")]
// Keiren's note: a|b -> c on a(e₁)|a(e₂)|b(e₃)|b(e₄), with open arguments.
#[test_case("book_comm_note_four", "act a, b, c: Nat; proc P(e1, e2, e3, e4: Nat) = a(e1) | a(e2) | b(e3) | b(e4) . delta; init comm({a | b -> c}, P(1, 2, 1, 3));", Expected::Success ; "comm_note_four")]
// Keiren's note: two communications on a(e₁)|b(e₂)|c(e₃)|d(e₄).
#[test_case("book_comm_note_two", "act a, b, c, d, f, h: Nat; proc P(e1, e2, e3, e4: Nat) = a(e1) | b(e2) | c(e3) | d(e4) . delta; init comm({a | b -> f, c | d -> h}, P(1, 1, 2, 3));", Expected::Success ; "comm_note_two")]
#[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
fn book(name: &str, text: &str, expected: Expected) {
    run_linearisation_test_case(name, text, expected);
}

/// Ex. 10.2.3, `X = (a . X) . b + c`, `Y = X . delta`, is guarded but not regular: `X` counts the
/// `a`s that it must match with `b`s, which needs a stack (the book's Ex. 10.2.7). So it is
/// rejected, where `mcrl22lps --lin-method=regular2` does not terminate. The book's `a . X . b`
/// is `(a . X) . b`; mCRL2's `.` associates to the right.
#[test]
#[cfg_attr(miri, ignore)]
fn test_book_example_10_2_3_is_not_regular() {
    let outcome = linearise_text(
        "act a, b, c; proc X = (a . X) . b + c; Y = X . delta; init Y;",
        &LineariseOptions::default(),
    );
    assert!(
        matches!(
            outcome,
            Outcome::NotLinearised(_, LinearisationError::NotRegular { .. })
        ),
        "{outcome}"
    );
}
