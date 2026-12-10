// The algorithm-level tests of mCRL2's `libraries/lps/test/linearise_communication_test.cpp` at
// `730e4f7168`, ported. mCRL2's licence is BSL-1.0, the same as merc's.
//
// mCRL2 checks the number of results of `apply_communication_algorithm` with inline `allow`,
// before and after filtering by the allow set. `communication` applies the filter while it builds
// its results, so its number of results is the second of the two. The arguments are constants of
// a sort `D` without equations, or of `Bool`, so that the equality of different constants is not
// decided, as in mCRL2's test.

use merc_aterm::ATermString;
use merc_data::BasicSort;
use merc_data::DataExpression;
use merc_data::DataFunctionSymbol;
use merc_data::SortExpression;
use merc_lps::Action;
use merc_lps::ActionLabel;
use merc_lps::MultiAction;
use merc_sabre::NaiveRewriter;

use crate::CommunicationExpression;
use crate::MultiActionName;
use crate::operators::MultiActionFilter;
use crate::operators::communication;
use crate::operators::tests::process;
use crate::utilities::ConditionRewriter;
use crate::utilities::Simplifier;
use crate::utilities::sorted;

/// The multi-action of the tests: the actions `a19` of `test_multact_19*`.
const MULTACT_19: &str = "a1_r(d1)|a1_s(d2)|a4_r(d3)|a4_s(d4)|a5_r(d5)|a5_s(d6)|a9_r(d7)|a9_s(d8)|a11_r(d9)|a11_s(d10)|a13_r(d9)|a13_s(d11)|\
     a56_r(d12)|a56_s(d13)|a57_r(d9)|a57_s(d14)|a64_r(d15)|a64_s(d47)|a82_r";

/// The multi-action of `test_multact_41*`, without its last action.
const MULTACT_41: &str = "a22_r(d16)|a22_s(true)|a23_r(d17)|a23_s(true)|a24_r(d18)|a24_s(true)|a25_r(d19)|a25_s(true)|a26_r(d20)|\
     a26_s(true)|a27_r(d21)|a27_s(true)|a28_r(d22)|a28_s(true)|a29_r(d23)|a29_s(true)|a30_r(d24)|a30_s(true)|a31_r(d25)|\
     a31_s(true)|a32_r(d26)|a32_s(d27)|a33_r(d28)|a33_s(d29)|a34_r(d30)|a34_s(d31)|a35_r(d32)|a35_s(d33)|a36_r(d34)|\
     a36_s(d35)|a37_r(d36)|a37_s(d37)|a38_r(d38)|a38_s(d39)|a39_r(d40)|a39_s(d41)|a40_r(d42)|a40_s(d43)|a41_r(d44)|a41_s(d45)";

/// `allow_set_large` of the mCRL2 test.
const ALLOW_SET_LARGE: &str = "b1, b2, b3, a1 | a4 | a5 | a9 | a10 | a11 | a13 | a56 | a57 | a64, a1 | a4 | a5 | a9 | a11 | a13 | a56 | a57 | a64,\
  a1 | a4 | a5 | a9 | a11 | a13 | a64, a1 | a8 | a64, a1 | a8 | a64 | a63, a1 | a11 | a64, a1 | a12 | a64, a1 | a20 | a64,\
  a1 | a64, a1 | a64 | a63, a1 | a64 | a63 | a65, a2, a3, a4 | a5 | a9 | a20 | a64, a4 | a5 | a9 | a40 | a54 | a64 | a72,\
  a4 | a5 | a13 | a20 | a64, a4 | a5 | a13 | a39 | a52 | a64 | a71, a4 | a9 | a20 | a64, a4 | a9 | a54 | a64 | a70,\
  a4 | a20 | a64, a4 | a20 | a64 | a73, a4 | a39 | a52 | a64, a4 | a39 | a52 | a64 | a71, a4 | a52 | a64, a4 | a52 | a64 | a68,\
  a5 | a13 | a20 | a64, a5 | a13 | a52 | a64 | a69, a5 | a20 | a64, a5 | a20 | a64 | a74, a5 | a40 | a54 | a64,\
  a5 | a40 | a54 | a64 | a72, a5 | a54 | a64, a5 | a54 | a64 | a68, a6, a7, a8 | a20 | a52 | a64 | a63 | a76,\
  a8 | a20 | a54 | a64 | a63 | a76, a8 | a20 | a64 | a63, a8 | a20 | a64 | a63 | a76, a9 | a20 | a64, a9 | a52 | a64,\
  a13 | a20 | a64, a13 | a54 | a64, a14, a15, a16, a17, a18, a19, a20, a20 | a52 | a54 | a64 | a63 | a65,\
  a20 | a52 | a64 | a63 | a65, a20 | a54 | a64 | a63 | a65, a20 | a64, a20 | a64 | a63 | a65, a20 | a64 | a66 | a67,\
  a20 | a64 | a74, a21, a22 | a23 | a24 | a25 | a26 | a27 | a28 | a29 | a30 | a31 | a32 | a33 | a34 | a35 | a36 | a37 | a38 | a39 | a40 | a41,\
  a22 | a32, a23 | a33, a27 | a37, a28 | a38, a29 | a39, a30 | a40, a31 | a41, a39 | a52 | a64, a40 | a54 | a64,\
  a42, a43, a44, a45, a46, a47, a48, a49, a50, a51, a52 | a64, a52 | a64 | a68, a52 | a64 | a71, a53, a54 | a64,\
  a54 | a64 | a68, a54 | a64 | a72, a55, a58, a59, a60, a61, a62, a64, a64 | a63, a64 | a63 | a65, a64 | a66 | a67,\
  a75, a77, a78, a79, a80, a81, a82, a83, b4, b5";

/// The constants of sort `Bool` in the data specification of the mCRL2 test; the others have sort
/// `D`.
const BOOL_CONSTANTS: std::ops::RangeInclusive<u32> = 16..=25;

/// The argument `text`: `true`, or a constant `dN`.
fn argument(text: &str) -> DataExpression {
    if text == "true" {
        return DataExpression::bool_literal(true);
    }
    let index: u32 = text
        .strip_prefix('d')
        .and_then(|n| n.parse().ok())
        .expect("a constant dN");
    let sort = if BOOL_CONSTANTS.contains(&index) {
        SortExpression::bool()
    } else {
        BasicSort::new("D").into()
    };
    DataFunctionSymbol::with_sort(text, sort.copy()).into()
}

/// The sort of the argument `text`, as `argument` gives it.
fn argument_sort(text: &str) -> SortExpression {
    let index = text.strip_prefix('d').and_then(|n| n.parse::<u32>().ok());
    if text == "true" || index.is_some_and(|index| BOOL_CONSTANTS.contains(&index)) {
        SortExpression::bool()
    } else {
        BasicSort::new("D").into()
    }
}

/// The multi-action `text`, in mCRL2's syntax with at most one argument per action.
fn multi_action(text: &str) -> MultiAction {
    sorted(MultiAction::untimed(
        text.split('|')
            .map(|action| match action.trim().split_once('(') {
                Some((name, argument_text)) => {
                    let argument_text = argument_text.trim_end_matches(')');
                    Action::new(
                        ActionLabel::new(ATermString::new(name), vec![argument_sort(argument_text)]),
                        vec![argument(argument_text)],
                    )
                }
                None => Action::new(
                    ActionLabel::new(ATermString::new(action.trim()), Vec::new()),
                    Vec::new(),
                ),
            })
            .collect(),
    ))
}

/// The allow set `text`, a comma-separated list of multisets of names.
fn allow_set(text: &str) -> Vec<MultiActionName> {
    text.split(',')
        .map(|names| MultiActionName(names.split('|').map(|name| ATermString::new(name.trim())).collect()))
        .collect()
}

/// `comm_set_large` of the mCRL2 test: `ai_r | ai_s -> ai` for every `i` from 1 to 83.
fn comm_set_large() -> Vec<CommunicationExpression> {
    (1..=83)
        .map(|i| CommunicationExpression {
            from: MultiActionName(vec![
                ATermString::new(format!("a{i}_r")),
                ATermString::new(format!("a{i}_s")),
            ]),
            to: ATermString::new(format!("a{i}")),
        })
        .collect()
}

/// The number of results of `comm(comm_set_large, multi_action)` under `allow(allowed, …)`.
fn count(multi_action_text: &str, allowed: &str) -> usize {
    let mut input = process(&[&[]]);
    input.action_summands[0].action = multi_action(multi_action_text);
    let filter = MultiActionFilter::allow(&allow_set(allowed));
    communication(
        input,
        &comm_set_large(),
        Some(&filter),
        Simplifier::Syntactic,
        &mut ConditionRewriter::<NaiveRewriter>::disabled(),
    )
    .action_summands
    .len()
}

#[test]
fn test_multact_19_pruning() {
    assert_eq!(count(MULTACT_19, ALLOW_SET_LARGE), 0);
}

#[test]
fn test_multact_19a() {
    assert_eq!(count(MULTACT_19, "a1|a4|a5|a9|a11|a13|a56|a57|a64|a82_r"), 1);
}

#[test]
fn test_multact_19b() {
    assert_eq!(
        count(
            MULTACT_19,
            "a1|a4|a5|a9|a11|a13|a56|a57|a64|a82_r, a1|a4_r|a4_s|a5|a9|a11|a13|a56|a57|a64|a82_r"
        ),
        2
    );
}

#[test]
fn test_multact_19c() {
    assert_eq!(count(MULTACT_19, "a1|a4|a5|a9|a11|a13|a56|a57|a64|a82"), 0);
}

#[test]
fn test_multact_41a() {
    assert_eq!(count(&format!("{MULTACT_41}|b4"), ALLOW_SET_LARGE), 0);
}

#[test]
fn test_multact_41b() {
    assert_eq!(count(&format!("{MULTACT_41}|a83_s(d46)"), ALLOW_SET_LARGE), 0);
}
