//! Compares the linearisation of example specifications with the mCRL2 toolset, up to strong
//! bisimilarity of their state spaces, see `run_linearisation_test_case`. The models are the
//! examples that the FFI explorer is compared on, and the models of the toolset's ticket
//! regressions that run `mcrl22lps` or `alphabet-reduce` (copied from mCRL2's
//! `tests/regression/tickets`, at mCRL2 commit `730e4f7168`).
//!
//! Every model is also run in the *pass-through* mode, which checks the harness and the binary
//! `.lps` format without the linearisation.

mod common;

use test_case::test_case;

use common::pass_through_example;
use common::run_example;

#[test_case("examples/mCRL2/academic/abp/abp.mcrl2" ; "abp")]
#[test_case("examples/mCRL2/academic/allow/allow.mcrl2" ; "allow")]
#[test_case("examples/mCRL2/academic/block/block.mcrl2" ; "block")]
#[test_case("examples/mCRL2/academic/cabp/cabp.mcrl2" ; "cabp")]
#[test_case("examples/mCRL2/academic/dining/dining3.mcrl2" ; "dining3")]
#[test_case("examples/mCRL2/academic/onebit/onebit.mcrl2" ; "onebit")]
#[test_case("examples/mCRL2/academic/par/par.mcrl2" ; "par")]
#[test_case("crates/language/linearisation/tests/mcrl2_tickets/ticket_283_1.mcrl2" ; "ticket_283_1")]
#[test_case("crates/language/linearisation/tests/mcrl2_tickets/ticket_325_1.mcrl2" ; "ticket_325_1")]
#[test_case("crates/language/linearisation/tests/mcrl2_tickets/ticket_904_1.mcrl2" ; "ticket_904_1")]
#[test_case("crates/language/linearisation/tests/mcrl2_tickets/ticket_1114_1.mcrl2" ; "ticket_1114_1")]
#[test_case("crates/language/linearisation/tests/mcrl2_tickets/ticket_1114_2.mcrl2" ; "ticket_1114_2")]
#[test_case("crates/language/linearisation/tests/mcrl2_tickets/ticket_1206_1.mcrl2" ; "ticket_1206_1")]
#[test_case("crates/language/linearisation/tests/mcrl2_tickets/ticket_1218_1.mcrl2" ; "ticket_1218_1")]
#[test_case("crates/language/linearisation/tests/mcrl2_tickets/ticket_1241_1.mcrl2" ; "ticket_1241_1")]
#[test_case("crates/language/linearisation/tests/mcrl2_tickets/ticket_1249_1.mcrl2" ; "ticket_1249_1")]
#[cfg_attr(miri, ignore)]
fn mcrl2_example(path: &str) {
    pass_through_example(path);
    run_example(path);
}
