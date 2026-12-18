mod desugar;
mod lower;

pub use desugar::StructuredSorts;
pub(crate) use desugar::*;
pub(crate) use lower::*;
