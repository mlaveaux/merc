//! Authors: Maurice Laveaux and Sjef van Loo

use std::fmt;

use delegate::delegate;

use merc_collections::ByteCompressedVec;
use merc_collections::CompressedEntry;
use merc_symbolic::BddBackend;
use merc_symbolic::FormatConfigSet;
use merc_symbolic::OxiddBddBackend;
use merc_utilities::MercError;
use oxidd::VarNo;

use crate::Edge;
use crate::PG;
use crate::ParityGame;
use crate::Player;
use crate::PlayerVec;
use crate::Priority;
use crate::VertexIndex;

/// The features of a variability parity game: the variables of its configurations, in the order of their bits in a
/// configuration, and the name of every variable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Features {
    /// Invariant: has the same length as `names`.
    variables: Vec<VarNo>,
    names: Vec<String>,
}

impl Features {
    /// Creates the features where `names[i]` is the name of `variables[i]`.
    ///
    /// # Panics
    ///
    /// Panics if the number of variables and names differ.
    pub fn new(variables: Vec<VarNo>, names: Vec<String>) -> Self {
        assert_eq!(variables.len(), names.len(), "Every variable should have a name");
        Self { variables, names }
    }

    /// Adds a variable to `backend` for every name.
    pub fn add_to<B: BddBackend>(backend: &B, names: Vec<String>) -> Result<Self, MercError> {
        let variables = backend.add_vars(names.clone())?.collect();
        Ok(Self::new(variables, names))
    }

    /// Returns the names `f0`, `f1`, ... for `amount` features of which the names are not known.
    pub fn default_names(amount: usize) -> Vec<String> {
        (0..amount).map(|i| format!("f{i}")).collect()
    }

    /// Returns the variables, in the order of their bits in a configuration, see [`BddBackend::add_vars`].
    pub fn variables(&self) -> &Vec<VarNo> {
        &self.variables
    }

    /// Returns the names, in the order of [`Self::variables`].
    pub fn names(&self) -> &[String] {
        &self.names
    }
}

/// A variability parity game is an extension of a parity game where each edge is
/// associated with a BDD function representing the configurations in which the
/// edge is enabled.
///
/// # Details
///
/// This is also a max-priority parity game. There is also a configuration set associated
/// with the variability parity game, representing the overall configurations.
///
/// The configurations are BDDs of the backend `B`, which the game keeps a handle to.
pub struct VariabilityParityGame<B: BddBackend = OxiddBddBackend> {
    /// The BDD backend of the configurations.
    backend: B,

    /// The underlying normal parity game.
    game: ParityGame,

    /// The overall configurations for the variability parity game.
    configuration: B::Bdd,

    /// The features over which the configurations are defined.
    features: Features,

    /// Every edge has an associated BDD function representing the configurations
    /// in which the edge is enabled.
    edges_configuration: Vec<B::Bdd>,
}

impl<B: BddBackend> VariabilityParityGame<B> {
    /// Constructs a new variability parity game from an iterator over edges.
    ///
    /// The vertices are given by their owner and priority.
    /// The `edges` iterator should yield tuples of the form (from, configuration, to).
    pub fn from_edges<F, I>(
        backend: &B,
        initial_vertex: VertexIndex,
        owner: PlayerVec,
        priority: ByteCompressedVec<Priority>,
        configuration: B::Bdd,
        features: Features,
        mut edges: F,
    ) -> Self
    where
        F: FnMut() -> I,
        I: Iterator<Item = (VertexIndex, B::Bdd, VertexIndex)>,
    {
        let num_of_vertices = owner.len();

        let mut vertices = Vec::new();
        vertices.resize_with(num_of_vertices, Default::default);

        // Count the number of transitions for every state
        let mut num_of_edges = 0;
        for (from, _, to) in edges() {
            // Ensure that the states vector is large enough.
            if vertices.len() <= *from.max(to) {
                vertices.resize_with(*from.max(to) + 1, || 0);
            }

            vertices[*from] += 1;
            num_of_edges += 1;

            debug_assert!(
                *from < num_of_vertices && *to < num_of_vertices,
                "Vertex index out of bounds: from {:?}, to {:?}, num_of_vertices {}",
                from,
                to,
                num_of_vertices
            );
        }

        if initial_vertex.value() >= vertices.len() {
            // Ensure that the initial state is a valid state (and all states before it exist).
            vertices.resize_with(initial_vertex.value() + 1, Default::default);
        }

        // Sets the offset for every state into the edge arrays.
        vertices.iter_mut().fold(0, |count, start| {
            let result = count + *start;
            *start = count;
            result
        });

        // Place the transitions directly into a byte-compressed array.
        let mut edges_to = ByteCompressedVec::with_capacity(num_of_edges, num_of_vertices.bytes_required());
        edges_to.resize_zeroed(num_of_edges, num_of_vertices.bytes_required());
        let mut edges_configuration = vec![backend.f(); num_of_edges];
        for (from, config, to) in edges() {
            let start = &mut vertices[*from];
            edges_to.set(*start, to);
            edges_configuration[*start] = config;
            *start += 1;
        }

        // Reset the offset to the start.
        vertices.iter_mut().fold(0, |previous, start| {
            let result = *start;
            *start = previous;
            result
        });

        vertices.push(num_of_edges); // Sentinel vertex

        Self::new(
            backend.clone(),
            ParityGame::new(initial_vertex, owner, priority, vertices, edges_to),
            configuration,
            features,
            edges_configuration,
        )
    }

    /// Construct a new variability parity game from the given components.
    pub(crate) fn new(
        backend: B,
        parity_game: ParityGame,
        configuration: B::Bdd,
        features: Features,
        edges_configuration: Vec<B::Bdd>,
    ) -> Self {
        let result = Self {
            backend,
            game: parity_game,
            configuration,
            features,
            edges_configuration,
        };
        result.assert_consistent();
        result
    }

    /// Returns true iff the variability parity game is total.
    ///
    /// # Details
    ///
    /// Unlike the [`PG::is_total`] check (which only verifies that every vertex
    /// has at least one outgoing edge), this also verifies that the outgoing
    /// edge configurations of every vertex cover the overall configuration.
    pub fn is_vpg_total(&self) -> Result<bool, MercError> {
        // Check that every vertex has at least one outgoing edge.
        for v in self.iter_vertices() {
            if self.outgoing_edges(v).next().is_none() {
                return Ok(false);
            }
        }

        // Check that the configurations of the outgoing edges cover the overall configuration.
        self.backend.with_bdd_ops(|ops| {
            for v in self.iter_vertices() {
                // Compute the disjunction of all outgoing edge configurations.
                let covered = self
                    .outgoing_edges(v)
                    .try_fold(ops.f(), |acc, edge| ops.or(&acc, edge.label()))?;

                // If there are configurations not covered by the outgoing edges, the game is not total.
                if !ops.is_false(&ops.diff(&self.configuration, &covered)?) {
                    return Ok(false);
                }
            }

            Ok(true)
        })
    }

    /// Returns the BDD backend of the configurations.
    pub fn backend(&self) -> &B {
        &self.backend
    }

    /// Returns the overall configuration BDD of the variability parity game.
    pub fn configuration(&self) -> &B::Bdd {
        &self.configuration
    }

    /// Returns the variables of the configurations, in the order of their bits in a configuration.
    pub fn variables(&self) -> &Vec<VarNo> {
        self.features.variables()
    }

    /// Returns the features over which the configurations are defined.
    pub fn features(&self) -> &Features {
        &self.features
    }

    /// Returns the owners of the vertices in the variability parity game.
    pub(crate) fn owners(&self) -> &PlayerVec {
        self.game.owners()
    }

    /// Returns the priorities of the vertices in the variability parity game.
    pub(crate) fn priorities(&self) -> &ByteCompressedVec<Priority> {
        self.game.priorities()
    }

    /// Asserts that the internal state of the variability parity game is consistent.
    fn assert_consistent(&self) {
        debug_assert!(
            self.initial_vertex().value() < self.num_of_vertices(),
            "Initial vertex index {} out of bounds {}",
            self.initial_vertex().value(),
            self.num_of_vertices()
        );

        debug_assert_eq!(
            self.priorities().len(),
            self.num_of_vertices(),
            "Owner and priority vectors should have the same length"
        );

        debug_assert_eq!(
            self.game.num_of_edges(),
            self.edges_configuration.len(),
            "There should be a configuration BDD for every edge"
        );

        // Edge duplicates are already checked in the underlying parity game.
    }
}

impl<B: BddBackend> PG for VariabilityParityGame<B> {
    type Label = B::Bdd;

    fn outgoing_edges<'a>(&'a self, state_index: VertexIndex) -> impl Iterator<Item = Edge<'a, Self::Label>> + 'a {
        let start = self.game.vertices().index(*state_index);
        let end = self.game.vertices().index(*state_index + 1);
        self.edges_configuration[start..end]
            .iter()
            .zip(self.game.edges_to().iter_range(start, end))
            .map(|(configuration, to)| Edge::new(configuration, to))
    }

    delegate! {
        to self.game {
            fn initial_vertex(&self) -> VertexIndex;
            fn num_of_vertices(&self) -> usize;
            fn num_of_edges(&self) -> usize;
            fn iter_vertices(&self) -> impl Iterator<Item = VertexIndex> + '_;
            fn owner(&self, vertex: VertexIndex) -> Player;
            fn priority(&self, vertex: VertexIndex) -> Priority;
            fn is_total(&self) -> bool;
            fn highest_priority(&self) -> Priority;
        }
    }
}

impl<B: BddBackend> fmt::Display for VariabilityParityGame<B> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "Variability Parity Game:")?;
        writeln!(
            f,
            "Configuration BDD: {}",
            FormatConfigSet::new(&self.backend, self.configuration(), self.variables())
        )?;

        for v in self.iter_vertices() {
            write!(
                f,
                "v{}: {:?}, priority={}, edges=[",
                v,
                self.owner(v).to_index(),
                self.priority(v)
            )?;

            let mut first = true;
            for edge in self.outgoing_edges(v) {
                if !first {
                    write!(f, ", ")?;
                }
                write!(
                    f,
                    "(v{}, {})",
                    edge.to(),
                    FormatConfigSet::new(&self.backend, edge.label(), self.variables())
                )?;
                first = false;
            }

            writeln!(f, "]")?;
        }

        Ok(())
    }
}
