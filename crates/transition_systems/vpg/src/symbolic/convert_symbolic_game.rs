use rustc_hash::FxBuildHasher;
use streaming_iterator::StreamingIterator;

use merc_collections::IndexedSet;
use merc_symbolic::LddBackend;
use merc_symbolic::element_of;
use merc_symbolic::iter;
use merc_utilities::MercError;

use crate::ParityGame;
use crate::ParityGameBuilder;
use crate::Player;
use crate::SymbolicParityGame;
use crate::VertexIndex;

/// Converts a symbolic parity game, restricted to `vertices`, into an explicit
/// [`ParityGame`].
///
/// Returns the explicit game together with the `vertex index → cube` mapping,
/// so a caller (or a test) can translate back to the original symbolic
/// vertices.
pub fn convert_symbolic_parity_game<B: LddBackend>(
    manager: &B,
    game: &SymbolicParityGame<B>,
    vertices: &B::Ldd,
) -> Result<(ParityGame, Vec<Vec<u32>>), MercError> {
    let mut index: IndexedSet<Vec<u32>, FxBuildHasher> = IndexedSet::new();
    let mut cube_iter = iter(manager, vertices);
    while let Some(cube) = cube_iter.next() {
        index.insert(cube.clone());
    }

    let mut builder = ParityGameBuilder::with_capacity(VertexIndex::new(0), index.len());

    for (set_index, cube) in index.iter() {
        let vertex = VertexIndex::new(*set_index);

        let owner = if element_of(manager, cube, game.vertices_owned_by(Player::Even)) {
            Player::Even
        } else {
            Player::Odd
        };

        let priority = game
            .priorities()
            .iter()
            .find(|(_, block)| element_of(manager, cube, block))
            .map(|(&priority, _)| priority)
            .ok_or("convert_symbolic_parity_game: vertex has no priority")?;

        builder.add_vertex(vertex, owner, priority);

        let singleton = manager.singleton(cube)?;
        let successors = manager.intersection(&game.successors(&singleton)?, vertices)?;

        let mut successor_iter = iter(manager, &successors);
        while let Some(successor) = successor_iter.next() {
            let target = index
                .index(successor)
                .ok_or("convert_symbolic_parity_game: successor is not part of the vertex set")?;
            builder.add_edge(vertex, VertexIndex::new(*target));
        }
    }

    let cubes = index.to_vec();
    Ok((builder.finish(false, false), cubes))
}
