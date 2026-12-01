#![doc = include_str!("../README.md")]
mod evidence;
mod explore;

pub use evidence::Evidence;
pub use evidence::EvidenceGuide;
pub use evidence::EvidenceTransition;
pub use evidence::Retained;
pub use evidence::evidence_lts;
pub use evidence::solve_with_evidence;
pub use explore::PbesContext;
pub use explore::PbesExplorer;
pub use explore::PbesGame;
pub use explore::PbesSummand;
pub use explore::PbesVertex;
pub use explore::PbesVertexLabel;
pub use explore::RhsTransform;
pub use explore::explore_pbes;
