use merc_symbolic::BddBackend;
use merc_utilities::MercError;

use crate::PG;
use crate::Player;
use crate::Priority;
use crate::VariabilityParityGame;
use crate::VariabilityParityGameBuilder;
use crate::VertexIndex;

/// Makes the given variability parity game total for every configuration, without changing the winner of its vertices.
///
/// # Details
///
/// A vertex whose outgoing edges do not cover all configurations obtains an edge to a new vertex that is won by the
/// opponent of its owner. That edge is enabled for all configurations, also those for which the vertex has other
/// outgoing edges, since taking it is never to the advantage of the owner.
pub fn make_vpg_total<B: BddBackend>(vpg: &VariabilityParityGame<B>) -> Result<VariabilityParityGame<B>, MercError> {
    let backend = vpg.backend();
    // The universe for totality is global true, so the result is total for every configuration.
    let universe = backend.t();

    let mut builder = VariabilityParityGameBuilder::with_capacity(
        vpg.initial_vertex(),
        vpg.num_of_edges() + vpg.num_of_vertices() + 2,
    );

    for vertex in vpg.iter_vertices() {
        builder.add_vertex(vertex, vpg.owner(vertex), vpg.priority(vertex));
    }

    // Owner does not matter, priority must be even for true node and odd for false node.
    let mut true_node = None;
    let mut false_node = None;

    for vertex in vpg.iter_vertices() {
        let mut all_outgoing = backend.f();
        for edge in vpg.outgoing_edges(vertex) {
            // Add the original edge.
            builder.add_edge(vertex, edge.label().clone(), edge.to());

            // Keep track of the overall outgoing configuration.
            all_outgoing = backend.or(&all_outgoing, edge.label())?;
        }

        // Missing configurations are those in the universe not covered by any outgoing edge.
        if !backend.is_true(&all_outgoing) {
            if vpg.owner(vertex) == Player::Odd {
                // Odd player deadlock: add an edge to the true node.
                let node = if let Some(node) = true_node {
                    node
                } else {
                    let node = VertexIndex::new(builder.num_of_vertices());
                    builder.add_vertex(node, Player::Even, Priority::new(0));
                    true_node = Some(node);
                    node
                };
                builder.add_edge(vertex, universe.clone(), node);
            } else {
                // Even player deadlock: add an edge to the false node.
                let node = if let Some(node) = false_node {
                    node
                } else {
                    let node = VertexIndex::new(builder.num_of_vertices());
                    builder.add_vertex(node, Player::Even, Priority::new(1));
                    false_node = Some(node);
                    node
                };
                builder.add_edge(vertex, universe.clone(), node);
            }
        }
    }

    // Add self-loops for sink nodes if they were created
    if let Some(node) = true_node {
        builder.add_edge(node, universe.clone(), node);
    }
    if let Some(node) = false_node {
        builder.add_edge(node, universe.clone(), node);
    }

    Ok(builder.finish(backend, vpg.configuration().clone(), vpg.features().clone(), false))
}
