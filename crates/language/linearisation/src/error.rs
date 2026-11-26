use thiserror::Error;

/// The reasons why a process specification cannot be linearised.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum LinearisationError {
    /// The linearisation is not implemented yet. Removed once the stages exist.
    #[error("the linearisation is not implemented yet")]
    NotImplemented,
}
