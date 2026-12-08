//! Random process specifications (see `common::random`) are linearised, with every optimisation
//! and with none, and both linear processes must be strongly bisimilar to the specification, all
//! three explored by the reference explorer of `merc_linearisation`. This needs no toolset. In a
//! debug build it also checks every pre- and postcondition that the phases assert.

mod common;

use merc_linearisation::LineariseOptions;
use merc_utilities::random_test;

use common::Outcome;
use common::compare_with_reference;
use common::linearise_text;
use common::random::RandomSpecification;

/// The number of states after which the reference explorer stops: a linear process with many
/// summands is slow to explore, since every state evaluates every summand.
const MAX_STATES: usize = 1000;

#[test]
#[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
fn test_random_specifications_agree_with_the_reference_explorer() {
    let mut compared = 0;
    let iterations = 40;
    random_test(iterations, |rng| {
        let text = RandomSpecification::new(rng).generate();
        let (Outcome::Linearised(lps), Outcome::Linearised(naive)) = (
            linearise_text(&text, &LineariseOptions::default()),
            linearise_text(&text, &LineariseOptions::naive()),
        ) else {
            panic!(
                "a random specification is not linearised:\n{text}\n\n{}",
                linearise_text(&text, &LineariseOptions::default())
            );
        };
        // The naive linear process keeps stale parameter values, so it may have more states than
        // the bound where the specification has fewer; it is compared when it has fewer.
        if compare_with_reference(&text, &[("optimised", &lps)], MAX_STATES) {
            compared += 1;
            compare_with_reference(&text, &[("naive", &naive)], MAX_STATES);
        }
    });

    // Every generated specification is explorable, unless its state space is too large.
    assert!(
        compared * 10 >= iterations * 9,
        "only {compared} of {iterations} random specifications were compared"
    );
}
