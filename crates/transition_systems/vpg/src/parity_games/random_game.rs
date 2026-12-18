use rand::Rng;
use rand::RngExt;

use crate::ParityGame;
use crate::ParityGameBuilder;
use crate::Player;
use crate::Priority;
use crate::VertexIndex;

#[cfg(test)]
use merc_symbolic::BddBackend;
#[cfg(test)]
use merc_symbolic::random_bdd;
#[cfg(test)]
use merc_utilities::MercError;

#[cfg(test)]
use crate::Features;
#[cfg(test)]
use crate::PG;
#[cfg(test)]
use crate::VariabilityParityGame;
#[cfg(test)]
use crate::make_vpg_total;

/// Creates a random parity game with the given number of vertices, priorities, and outdegree.
pub fn random_parity_game<R: Rng>(
    rng: &mut R,
    make_total: bool,
    num_of_vertices: usize,
    num_of_priorities: usize,
    outdegree: usize,
) -> ParityGame {
    assert!(num_of_vertices > 0, "Parity game must have at least one vertex");
    assert!(num_of_priorities > 0, "Parity game must have at least one priority");

    let mut builder = ParityGameBuilder::new(VertexIndex::new(0));

    for v in 0..num_of_vertices {
        let priority = Priority::new(rng.random_range(0..num_of_priorities));
        let owner = Player::from_index(rng.random_range(0..2));
        builder.add_vertex(VertexIndex::new(v), owner, priority);
    }

    // For each vertex, generate 0..outdegree outgoing edges.
    for v in 0..num_of_vertices {
        for _ in 0..rng.random_range(0..outdegree) {
            let to = rng.random_range(0..num_of_vertices);
            builder.add_edge(VertexIndex::new(v), VertexIndex::new(to));
        }
    }

    builder.finish(make_total, true)
}

/// Creates a random variability parity game with the given number of vertices, priorities, and
/// outdegree.
#[cfg(test)]
pub(crate) fn random_variability_parity_game<B: BddBackend, R: Rng>(
    backend: &B,
    rng: &mut R,
    make_total: bool,
    num_of_vertices: usize,
    num_of_priorities: usize,
    outdegree: usize,
    number_of_variables: u32,
) -> Result<VariabilityParityGame<B>, MercError> {
    let pg = random_parity_game(rng, make_total, num_of_vertices, num_of_priorities, outdegree);

    // Create random feature variables.
    let features = Features::add_to(backend, Features::default_names(number_of_variables as usize))?;
    let variables = features
        .variables()
        .iter()
        .map(|&var| backend.var(var))
        .collect::<Result<Vec<_>, _>>()?;

    // The overall configuration is a random set of configurations.
    let configuration = random_bdd(backend, rng, &variables, 10)?;

    // Create random edge configurations.
    let mut edges_configuration: Vec<B::Bdd> = Vec::with_capacity(pg.num_of_edges());
    for _ in 0..pg.num_of_edges() {
        edges_configuration.push(random_bdd(backend, rng, &variables, 10)?);
    }

    let result = VariabilityParityGame::new(backend.clone(), pg, configuration, features, edges_configuration);

    if make_total {
        make_vpg_total(&result)
    } else {
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use merc_symbolic::BddBackend;
    use merc_utilities::random_test;

    use crate::PG;
    use crate::random_parity_game;
    use crate::random_variability_parity_game;
    use merc_symbolic::bdd_backend_tests;

    #[test]
    #[cfg_attr(miri, ignore)] // bitvec does not work with miri
    fn test_random_parity_game() {
        random_test(100, |rng| {
            let pg = random_parity_game(rng, false, 10, 5, 3);
            assert_eq!(pg.num_of_vertices(), 10);
        })
    }

    #[test]
    #[cfg_attr(miri, ignore)] // bitvec does not work with miri
    fn test_random_total_parity_game() {
        random_test(100, |rng| {
            let pg = random_parity_game(rng, true, 10, 5, 3);
            assert_eq!(pg.num_of_vertices(), 10);
            assert!(pg.is_total(), "Generated parity game should be total");
            assert!(pg.iter_vertices().all(|v| pg.priority(v).value() < 5));
        })
    }

    bdd_backend_tests!(
        test_random_variability_parity_game => check_random_variability_parity_game,
        test_random_total_variability_parity_game => check_random_total_variability_parity_game,
    );

    fn check_random_variability_parity_game<B: BddBackend>(new_bdd_backend: fn() -> B) {
        random_test(100, |rng| {
            let vpg = random_variability_parity_game(&new_bdd_backend(), rng, false, 6, 5, 2, 3).unwrap();
            assert_eq!(vpg.num_of_vertices(), 6);
        })
    }

    fn check_random_total_variability_parity_game<B: BddBackend>(new_bdd_backend: fn() -> B) {
        random_test(100, |rng| {
            let vpg = random_variability_parity_game(&new_bdd_backend(), rng, true, 6, 5, 2, 3).unwrap();
            assert!(
                vpg.num_of_vertices() >= 6 && vpg.num_of_vertices() <= 8,
                "At least 6 vertices, with 2 additional vertices for totality"
            );
            assert!(
                vpg.is_vpg_total().unwrap(),
                "Generated variability parity game should be total"
            );
        })
    }
}
