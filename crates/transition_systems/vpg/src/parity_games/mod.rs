#![forbid(unsafe_code)]

mod display_dot;
mod io;
mod io_pg;
mod io_vpg;
mod parity_game;
mod pg_builder;
mod player;
mod predecessors;
mod random_game;
mod solitaire_game;
mod variability_make_total;
mod variability_parity_game;
mod variability_predecessors;
mod vertex_labels;

pub use display_dot::PgDot;
pub use display_dot::VpgDot;
pub use io::ParityGameFormat;
pub use io::guess_format_from_extension;
pub use io_pg::IOError;
pub use io_pg::read_pg;
pub use io_pg::write_pg;
pub use io_vpg::read_vpg;
pub use io_vpg::write_vpg;
pub use parity_game::AsGraph;
pub use parity_game::Edge;
pub use parity_game::PG;
pub use parity_game::ParityGame;
pub use parity_game::Priority;
pub use parity_game::VertexIndex;
pub use pg_builder::PGBuilder;
pub use pg_builder::ParityGameBuilder;
pub use pg_builder::VariabilityParityGameBuilder;
pub use player::Player;
pub use player::PlayerVec;
pub use predecessors::Pred;
pub use predecessors::Predecessors;
pub use random_game::random_parity_game;
#[cfg(test)]
pub(crate) use random_game::random_variability_parity_game;
#[cfg(test)]
pub use solitaire_game::PrioSubgame;
#[cfg(test)]
pub use solitaire_game::Subgame;
pub use solitaire_game::solve_solitaire_game;
pub use variability_make_total::make_vpg_total;
pub use variability_parity_game::Features;
pub use variability_parity_game::VariabilityParityGame;
pub use variability_predecessors::VariabilityPredecessors;
pub use vertex_labels::VertexLabels;
