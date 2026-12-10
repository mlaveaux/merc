use merc_process::ProcessSpecification;
use merc_syntax::UntypedProcessSpecification;

use crate::Mcrl2ProcessSpecification;
use crate::lower_process_specification;
use crate::preprocess::ProcessTable;

/// The lowered specification of the mCRL2 text `text`.
///
/// # Panics
///
/// When `text` does not parse or type check.
pub fn specification(text: &str) -> Mcrl2ProcessSpecification {
    let spec = UntypedProcessSpecification::parse(text).expect("the specification should parse");
    let spec = ProcessSpecification::from_untyped(spec).expect("the specification should type check");
    lower_process_specification(&spec)
}

/// The lowered specification of `text`, and its table of reachable equations (Phase 1).
pub fn table(text: &str) -> (Mcrl2ProcessSpecification, ProcessTable) {
    let spec = specification(text);
    let table = ProcessTable::new(&spec);
    (spec, table)
}
