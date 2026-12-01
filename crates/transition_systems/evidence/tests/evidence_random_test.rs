mod common;

use common::check_random_evidence;
use common::explore_bes;
use common::explore_with_data;
use common::random_bes;
use merc_utilities::random_test;

/// The evidence of random BESs is sound, and agrees with a direct solution, using the reference
/// explorer for both phases.
#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri
fn test_random_evidence_is_sound() {
    random_test(10000, |rng| {
        check_random_evidence(&random_bes(rng), explore_bes);
    });
}

/// The same as [test_random_evidence_is_sound], using [merc_evidence::explore_pbes] for both
/// phases, so that its owners, sinks, subformula vertices and priorities are checked against the
/// reference explorer.
#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri
fn test_random_evidence_is_sound_explore_pbes() {
    random_test(2000, |rng| {
        check_random_evidence(&random_bes(rng), explore_with_data);
    });
}
