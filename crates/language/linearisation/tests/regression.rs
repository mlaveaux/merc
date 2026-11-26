//! Compares the linearisation of mCRL2's ticket regressions with the mCRL2 toolset, up to strong
//! bisimilarity of their state spaces, see `run_example`. The models are those of the toolset's
//! ticket regressions that run `mcrl22lps` or `alphabet-reduce`, copied from mCRL2's
//! `tests/regression/tickets` at mCRL2 commit `730e4f7168`.
//!
//! Every model is also run in the *pass-through* mode, which checks the harness and the binary
//! `.lps` format without the linearisation.

mod common;

use test_case::test_case;

use common::pass_through_example;
use common::run_example;

#[test_case("crates/language/linearisation/tests/regression/ticket_283_1.mcrl2" ; "ticket_283_1")]
#[test_case("crates/language/linearisation/tests/regression/ticket_325_1.mcrl2" ; "ticket_325_1")]
#[test_case("crates/language/linearisation/tests/regression/ticket_904_1.mcrl2" ; "ticket_904_1")]
#[test_case("crates/language/linearisation/tests/regression/ticket_1114_1.mcrl2" ; "ticket_1114_1")]
#[test_case("crates/language/linearisation/tests/regression/ticket_1114_2.mcrl2" ; "ticket_1114_2")]
#[test_case("crates/language/linearisation/tests/regression/ticket_1206_1.mcrl2" ; "ticket_1206_1")]
#[test_case("crates/language/linearisation/tests/regression/ticket_1218_1.mcrl2" ; "ticket_1218_1")]
#[test_case("crates/language/linearisation/tests/regression/ticket_1241_1.mcrl2" ; "ticket_1241_1")]
#[test_case("crates/language/linearisation/tests/regression/ticket_1249_1.mcrl2" ; "ticket_1249_1")]
#[cfg_attr(miri, ignore)]
fn regression(path: &str) {
    pass_through_example(path);
    run_example(path);
}
