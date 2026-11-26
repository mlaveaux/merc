#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod error;

pub use error::LinearisationError;

use merc_lps::LinearProcessSpecification;
use merc_process::ProcessSpecification;

/// The options of [linearise].
#[derive(Clone, Debug)]
pub struct LineariseOptions {
    /// The number of distinct sequences of process instances that regularisation may introduce
    /// before the specification is rejected as not regular.
    pub max_regular: usize,

    /// Keep a single `true -> delta` summand, as `mcrl22lps` does, instead of removing every
    /// deadlock summand.
    pub keep_deadlock_summand: bool,
}

impl Default for LineariseOptions {
    fn default() -> Self {
        Self {
            max_regular: 1000,
            keep_deadlock_summand: false,
        }
    }
}

/// Linearises the type checked process specification `spec` into a linear process specification
/// with the same behaviour, up to strong bisimilarity.
///
/// Not implemented yet: every specification is rejected with
/// [`LinearisationError::NotImplemented`].
pub fn linearise(
    _spec: &ProcessSpecification,
    _options: &LineariseOptions,
) -> Result<LinearProcessSpecification, LinearisationError> {
    Err(LinearisationError::NotImplemented)
}
