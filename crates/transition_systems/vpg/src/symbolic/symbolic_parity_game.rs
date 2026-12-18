use std::collections::BTreeMap;
use std::fmt;

use log::info;
use log::trace;

use merc_io::TimeProgress;
use merc_symbolic::ExplorationStrategy;
use merc_symbolic::LddBackend;
use merc_symbolic::OxiddBackend;
use merc_symbolic::PredecessorEvent;
use merc_symbolic::SatCount;
use merc_symbolic::SaturationEpoch;
use merc_symbolic::TransitionGroup;
use merc_symbolic::fix_element;
use merc_utilities::MercError;

use crate::Player;
use crate::Priority;
use crate::symbolic::AttractorLayers;
use crate::symbolic::LayeredStrategy;
use crate::symbolic::layered_strategy::StrategyMoves;

/// Progress reported by [`SymbolicParityGame::attractor`]: the iteration number and the size of
/// the attractor set built so far.
pub type AttractorProgress = TimeProgress<(usize, SatCount)>;

/// The algorithm [`SymbolicParityGame::attractor`] uses. All compute the same attractor set; they
/// differ in the order in which vertices are found, and so in the layers. The variant docs are also
/// the help text of command line options, so they do not link.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "clap", derive(clap::ValueEnum))]
pub enum AttractorAlgorithm {
    /// Control predecessors of the vertices added in the previous iteration (`attractor_frontier`).
    #[default]
    Frontier,
    /// Chains the transition groups within an iteration (`attractor_chaining`).
    Chaining,
    /// Constrained saturation through the attracting player's vertices (`attractor_saturation`); a
    /// game restricted to a strategy uses chaining instead.
    Saturation,
}

impl From<ExplorationStrategy> for AttractorAlgorithm {
    fn from(strategy: ExplorationStrategy) -> Self {
        match strategy {
            ExplorationStrategy::BreadthFirst | ExplorationStrategy::Fixpoint => Self::Frontier,
            ExplorationStrategy::Chaining | ExplorationStrategy::FixpointChaining => Self::Chaining,
            ExplorationStrategy::Saturation => Self::Saturation,
        }
    }
}

/// The number of vertices in `set`, exact unless the count does not fit in a `u128`.
pub(crate) fn num_vertices<B: LddBackend>(manager: &B, set: &B::Ldd) -> SatCount {
    manager.len_cached(set, &mut B::LenCache::default())
}

/// A max-parity game over sets of vertices represented as LDDs.
pub struct SymbolicParityGame<B: LddBackend = OxiddBackend> {
    manager: B,

    /// Every vertex of the game: the union of `owned[Even]` and `owned[Odd]`.
    vertices: B::Ldd,

    /// Vertices owned by each player.
    owned: [B::Ldd; 2],

    /// Vertices per priority, their order is important.
    priorities: BTreeMap<Priority, B::Ldd>,

    relations: Vec<SymbolicRelation<B>>,

    /// Whether we also compute a winning strategy. Set once for the whole
    /// instance so every operation on it behaves consistently.
    compute_strategy: bool,

    /// The algorithm of [`Self::attractor`].
    attractor_algorithm: AttractorAlgorithm,

    /// Cache epoch shared by all [`merc_symbolic::LddOps::saturate_predecessors`] calls on this game's relations.
    saturation_epoch: SaturationEpoch,

    /// The strategy that restricts the edges of one player, set by [`Self::apply_strategy`].
    restriction: Option<Restriction<B>>,
}

/// The edges of `player` are restricted to the moves of a strategy: a vertex of `player` in the
/// sources of a move may take the edges into its targets, and a vertex of `player` in no sources
/// has no edges.
///
/// Formally, let `→` be the union of the transition groups, `V_α` the vertices of `player`, and
/// `σ ⊆ V_α × V` the moves of the strategy, see [`LayeredStrategy`]. The game with this
/// restriction has the edges
///
/// ```text
/// →_σ  =  { (s, t) ∈ → | s ∉ V_α }  ∪  ( → ∩ σ ).
/// ```
///
/// `σ` is never built as a relation: [`StrategyMoves::for_each`] splits it into rectangles
/// `S × T` of vertex sets, and `→ ∩ (S × T)` is queried with ordinary relational products.
struct Restriction<B: LddBackend> {
    player: Player,
    moves: StrategyMoves<B>,
}

/// A transition relation of a symbolic parity game, flattened from a [`TransitionGroup`].
struct SymbolicRelation<B: LddBackend> {
    relation: B::Ldd,
    meta: B::Ldd,

    /// Positions in the interleaved global vector `[from_0, to_0, from_1, to_1,
    /// …]` this relation reads from and writes to.
    read_indices: Vec<u32>,
    write_indices: Vec<u32>,
}

impl<B: LddBackend> SymbolicParityGame<B> {
    /// Constructs a symbolic parity game from an explicit owner/priority partition.
    pub fn new<G: TransitionGroup<B>>(
        manager: &B,
        groups: &[G],
        owned: [B::Ldd; 2],
        priorities: BTreeMap<Priority, B::Ldd>,
        compute_strategy: bool,
    ) -> Result<Self, MercError> {
        let relations = groups
            .iter()
            .map(|group| {
                // A parity game is a graph, not a labelled transition system: a group must not
                // carry a trailing action-label dimension.
                assert!(
                    group.action_label_index().is_none(),
                    "action labels are not supported in parity games"
                );

                Ok(SymbolicRelation {
                    relation: group.relation().clone(),
                    meta: group.meta().clone(),
                    read_indices: group.read_indices().to_vec(),
                    write_indices: group.write_indices().to_vec(),
                })
            })
            .collect::<Result<Vec<_>, MercError>>()?;

        let vertices = manager.union(&owned[0], &owned[1])?;
        let game = Self {
            manager: manager.clone(),
            vertices,
            owned,
            priorities,
            relations,
            compute_strategy,
            attractor_algorithm: AttractorAlgorithm::default(),
            saturation_epoch: SaturationEpoch::fresh(),
            restriction: None,
        };

        #[cfg(debug_assertions)]
        game.assert_consistent()?;

        Ok(game)
    }

    /// Constructs a symbolic parity game where the owner and priority of every
    /// vertex is determined by the value at `level` of its state vector.
    ///
    /// Takes `level` because a permuted state vector does not necessarily put
    /// the discriminating value at level 0; see [`fix_element`].
    ///
    /// `blocks` is a list of `(value, owner, priority)` triples, one for each
    /// value that occurs at `level` in the state vectors of the vertices of the
    /// game.
    pub fn from_block_index<G: TransitionGroup<B>>(
        manager: &B,
        groups: &[G],
        all_vertices: B::Ldd,
        level: usize,
        blocks: &[(u32, Player, Priority)],
        compute_strategy: bool,
    ) -> Result<Self, MercError> {
        let mut owned = [manager.empty_set(), manager.empty_set()];
        let mut priorities: BTreeMap<Priority, B::Ldd> = BTreeMap::new();

        for &(value, player, priority) in blocks {
            let block = fix_element(manager, &all_vertices, level, value)?;

            owned[player.to_index()] = manager.union(&owned[player.to_index()], &block)?;

            match priorities.get(&priority) {
                Some(existing) => {
                    let merged = manager.union(existing, &block)?;
                    priorities.insert(priority, merged);
                }
                None => {
                    priorities.insert(priority, block);
                }
            }
        }

        Self::new(manager, groups, owned, priorities, compute_strategy)
    }

    /// Checks that the priority map partitions [`Self::vertices`].
    #[cfg(debug_assertions)]
    fn assert_consistent(&self) -> Result<(), MercError> {
        let mut covered = self.manager.empty_set();
        for block in self.priorities.values() {
            covered = self.manager.union(&covered, block)?;
        }
        debug_assert!(covered == self.vertices, "priorities must partition all vertices");

        Ok(())
    }

    /// Returns the LDD manager this game was built in.
    pub fn manager(&self) -> &B {
        &self.manager
    }

    /// Returns the mapping from priorities to vertex sets.
    pub fn priorities(&self) -> &BTreeMap<Priority, B::Ldd> {
        &self.priorities
    }

    /// Returns every vertex of the game, i.e. the union of both players' vertex sets.
    pub fn vertices(&self) -> &B::Ldd {
        &self.vertices
    }

    /// Returns the vertices owned by `player`.
    pub fn vertices_owned_by(&self, player: Player) -> &B::Ldd {
        &self.owned[player.to_index()]
    }

    /// Returns whether this game was built to also compute a winning strategy (see
    /// [`Self::attractor`]/[`Self::apply_strategy`]).
    pub fn compute_strategy(&self) -> bool {
        self.compute_strategy
    }

    /// Returns this game with `algorithm` as the algorithm of [`Self::attractor`].
    pub fn with_attractor_algorithm(mut self, algorithm: AttractorAlgorithm) -> Self {
        self.attractor_algorithm = algorithm;
        self
    }

    /// Returns the algorithm of [`Self::attractor`].
    pub fn attractor_algorithm(&self) -> AttractorAlgorithm {
        self.attractor_algorithm
    }

    fn empty(&self) -> Result<B::Ldd, MercError> {
        Ok(self.manager.empty_set())
    }

    /// Returns the partition of players for the given vertex set, indexed by
    /// player.
    pub fn players(&self, v: &B::Ldd) -> Result<[B::Ldd; 2], MercError> {
        Ok([
            self.manager.intersection(v, &self.owned[Player::Even.to_index()])?,
            self.manager.intersection(v, &self.owned[Player::Odd.to_index()])?,
        ])
    }

    /// Returns the highest priority occurring in `v`, and the vertices of `v` at that priority.
    pub fn max_priority(&self, v: &B::Ldd) -> Result<Option<(Priority, B::Ldd)>, MercError> {
        for (&priority, block) in self.priorities.iter().rev() {
            let restricted = self.manager.intersection(v, block)?;

            if !self.manager.is_empty(&restricted) {
                return Ok(Some((priority, restricted)));
            }
        }
        Ok(None)
    }

    /// Returns `pre(u, v) = { s ∈ u | ∃ t ∈ v : s → t }`, the vertices of `u` with an edge into
    /// `v`: `u` bounds the sources and `v` the targets.
    ///
    /// `→` is the edge relation of this game: the union of its transition groups, or `→_σ` when
    /// this game is the result of [`Self::apply_strategy`] (see `Restriction`). Then
    ///
    /// ```text
    /// pre_σ(u, v) = pre(u \ V_α, v)  ∪  { s ∈ u ∩ V_α | ∃ t ∈ v : s → t ∧ (s, t) ∈ σ }
    /// ```
    ///
    /// with `α` the restricted player: the other player's vertices keep all their edges.
    ///
    /// Preconditions: `u` and `v` are sets of state vectors of this game's length; they need not
    /// be subsets of [`Self::vertices`]. Postcondition: the result is a subset of `u`. It is
    /// monotone in `u` and in `v`, and distributes over unions of `u` and of `v`.
    pub fn predecessors(&self, u: &B::Ldd, v: &B::Ldd) -> Result<B::Ldd, MercError> {
        let mut result = self.empty()?;
        for relation in &self.relations {
            result = self.manager.union(&result, &self.predecessors_group(relation, u, v)?)?;
        }
        Ok(result)
    }

    /// [`Self::predecessors`] for the edges of a single transition group, restricted to the moves
    /// of [`Self::restriction`] when it is set.
    ///
    /// With a restriction to the strategy of `α`, the rectangles `S × T` that
    /// [`StrategyMoves::for_each`] reports for `u` and `v`, with `S ⊆ u ∩ V_α` and `T ⊆ v`, have
    /// as union the moves `σ ∩ ((u ∩ V_α) × v)` that the query can use, so
    ///
    /// ```text
    /// pre_σ(u, v) = pre(u \ V_α, v)  ∪  ⋃ { pre(S, T) | S × T reported for u and v }
    /// ```
    ///
    /// costs one relational product per reported rectangle, and no relation over pairs.
    fn predecessors_group(&self, relation: &SymbolicRelation<B>, u: &B::Ldd, v: &B::Ldd) -> Result<B::Ldd, MercError> {
        let Some(restriction) = &self.restriction else {
            return self
                .manager
                .relational_predecessors(v, &relation.relation, &relation.meta, u);
        };

        let unrestricted = self.manager.difference(u, &self.owned[restriction.player.to_index()])?;
        let mut result = self
            .manager
            .relational_predecessors(v, &relation.relation, &relation.meta, &unrestricted)?;
        restriction
            .moves
            .for_each(&self.manager, u, Some(v), |sources, targets| {
                let pred =
                    self.manager
                        .relational_predecessors(targets, &relation.relation, &relation.meta, sources)?;
                result = self.manager.union(&result, &pred)?;
                Ok(())
            })?;
        Ok(result)
    }

    /// Returns `post(u) = { t | ∃ s ∈ u : s → t }`, the one-step successors of `u`, with `→` as
    /// in [`Self::predecessors`]. With a restriction to the strategy of `α`,
    ///
    /// ```text
    /// post_σ(u) = post(u \ V_α)  ∪  { t | ∃ s ∈ u ∩ V_α : s → t ∧ (s, t) ∈ σ }.
    /// ```
    ///
    /// Precondition: `u` is a set of state vectors of this game's length. The result need not be
    /// a subset of [`Self::vertices`] when `u` is not.
    pub fn successors(&self, u: &B::Ldd) -> Result<B::Ldd, MercError> {
        let mut result = self.empty()?;
        for relation in &self.relations {
            result = self.manager.union(&result, &self.successors_group(relation, u)?)?;
        }
        Ok(result)
    }

    /// [`Self::successors`] for the edges of a single transition group, restricted to the moves of
    /// [`Self::restriction`] when it is set: `post(u \ V_α)` united with `post(S) ∩ T` for every
    /// rectangle `S × T` that [`StrategyMoves::for_each`] reports for `u` (and every target).
    fn successors_group(&self, relation: &SymbolicRelation<B>, u: &B::Ldd) -> Result<B::Ldd, MercError> {
        let Some(restriction) = &self.restriction else {
            return self
                .manager
                .relational_successors(u, &relation.relation, &relation.meta);
        };

        let unrestricted = self.manager.difference(u, &self.owned[restriction.player.to_index()])?;
        let mut result = self
            .manager
            .relational_successors(&unrestricted, &relation.relation, &relation.meta)?;
        restriction.moves.for_each(&self.manager, u, None, |sources, targets| {
            let succ = self
                .manager
                .relational_successors(sources, &relation.relation, &relation.meta)?;
            result = self
                .manager
                .union(&result, &self.manager.intersection(&succ, targets)?)?;
            Ok(())
        })?;
        Ok(result)
    }

    /// Returns `u \ pre(u, v) = { s ∈ u | ¬∃ t ∈ v : s → t }`, the vertices of `u` that have no
    /// outgoing edge into `v` (i.e. are sinks w.r.t. `v`), with `→` as in [`Self::predecessors`].
    pub fn sinks(&self, u: &B::Ldd, v: &B::Ldd) -> Result<B::Ldd, MercError> {
        self.manager.difference(u, &self.predecessors(u, v)?)
    }

    /// One attractor step: the vertices of `search_space` pulled in by the
    /// vertices most recently added to the attractor (`u`), for player `alpha`.
    ///
    /// `alpha`-owned vertices in `search_space` with *any* edge into `u` are
    /// pulled in outright; `¬alpha`-owned vertices are pulled in only once
    /// *every* edge leaving them lands inside the attractor.
    ///
    /// `search_space` bounds where candidates are looked for; `outside` bounds
    /// what a `¬alpha` candidate must have no edge into. Formally, with `V_α` and `V_¬α` the
    /// vertices of `vplayer`, `I` the vertices of `incomplete` (empty when `None`) and `pre` as in
    /// [`Self::predecessors`]:
    ///
    /// ```text
    /// cpre = ( pre(search_space, u) ∩ V_α )
    ///      ∪ ( pre(search_space, u) ∩ V_¬α \ I \ pre(search_space, outside) )
    /// ```
    ///
    /// A forced vertex needs an edge into `u`, so a deadlock is never forced. Postcondition: the
    /// result is a subset of `search_space ∩ (V_α ∪ V_¬α)`. The attractors call it with
    /// `outside` the vertices of their `v` that are not yet attracted, which then makes "no edge into
    /// `outside`" mean "every edge within `v` into the attractor".
    fn control_predecessors(
        &self,
        alpha: Player,
        u: &B::Ldd,
        search_space: &B::Ldd,
        outside: &B::Ldd,
        vplayer: &[B::Ldd; 2],
        incomplete: Option<&B::Ldd>,
    ) -> Result<B::Ldd, MercError> {
        let candidates = self.predecessors(search_space, u)?;

        let forced_owner = alpha.opponent();
        let pulled_in = self.manager.intersection(&candidates, &vplayer[alpha.to_index()])?;
        let mut forced = self
            .manager
            .intersection(&candidates, &vplayer[forced_owner.to_index()])?;
        if let Some(incomplete) = incomplete {
            forced = self.manager.difference(&forced, incomplete)?;
        }

        for relation in &self.relations {
            let still_leaving = self.predecessors_group(relation, &forced, outside)?;
            forced = self.manager.difference(&forced, &still_leaving)?;
        }

        self.manager.union(&pulled_in, &forced)
    }

    /// Computes the attractor set of `u` for player `alpha` within `v`, the vertices from which
    /// `alpha` can force play into `u`, together with its layers when [`Self::compute_strategy`] is
    /// set, using the algorithm of [`Self::attractor_algorithm`].
    ///
    /// The layers are a piece of a [`LayeredStrategy`] for `alpha` with target `L₀ = u` and layers
    /// `L₁, …, L_k`: `L₀, …, L_k` are pairwise disjoint, their union is the attractor set, every
    /// `alpha` vertex in a layer `L_i`, `i ≥ 1`, has an edge into `L₀ ∪ … ∪ L_{i-1}`, and every
    /// opponent vertex in `L_i` has all its edges within `v` into `L₀ ∪ … ∪ L_{i-1}`. The last
    /// condition makes a piece force play into its target `u`.
    ///
    /// `vplayer` denotes the sets of vertices controlled by each player within `v`. An opponent
    /// vertex in `incomplete` is never forced. Edges that leave `v` are ignored: an opponent vertex
    /// is forced when all its edges *within `v`* lead into the attractor.
    ///
    /// Postcondition: the result `Z` satisfies `u ⊆ Z ⊆ u ∪ v`, and is the least such set closed
    /// under the control predecessor (`control_predecessors`) within `v`.
    ///
    /// `progress` reports the iteration (for saturation: the round) and the size of the attractor
    /// set built so far, at most once per its interval; the size is only counted when a message is
    /// printed.
    pub fn attractor(
        &self,
        alpha: Player,
        u: &B::Ldd,
        v: &B::Ldd,
        vplayer: &[B::Ldd; 2],
        incomplete: Option<&B::Ldd>,
        progress: &AttractorProgress,
    ) -> Result<(B::Ldd, Option<AttractorLayers<B>>), MercError> {
        match self.attractor_algorithm {
            AttractorAlgorithm::Frontier => self.attractor_frontier(alpha, u, v, vplayer, incomplete, progress),
            AttractorAlgorithm::Saturation if self.restriction.is_none() => {
                self.attractor_saturation(alpha, u, v, vplayer, incomplete, progress)
            }
            AttractorAlgorithm::Chaining | AttractorAlgorithm::Saturation => {
                self.attractor_chaining(alpha, u, v, vplayer, incomplete, progress)
            }
        }
    }

    /// Computes the attractor of [`Self::attractor`] by iterating the control predecessor from the
    /// vertices added in the previous iteration.
    ///
    /// Layer `i` holds the vertices added in iteration `i`, and every `alpha` vertex in layer `i ≥ 1`
    /// has an edge into layer `i - 1`.
    pub fn attractor_frontier(
        &self,
        alpha: Player,
        u: &B::Ldd,
        v: &B::Ldd,
        vplayer: &[B::Ldd; 2],
        incomplete: Option<&B::Ldd>,
        progress: &AttractorProgress,
    ) -> Result<(B::Ldd, Option<AttractorLayers<B>>), MercError> {
        let mut z = u.clone();
        let mut todo = u.clone();
        let mut z_outside = self.manager.difference(v, &z)?;
        let mut layers = self.compute_strategy.then(|| AttractorLayers::new(u.clone()));

        let mut iteration = 0usize;

        while !self.manager.is_empty(&todo) {
            progress.print_with(|| (iteration, num_vertices(&self.manager, &z)));
            trace!(
                "attractor: iteration {iteration}, |Z| = {}, |todo| = {}",
                num_vertices(&self.manager, &z),
                num_vertices(&self.manager, &todo)
            );

            let pred = self.control_predecessors(alpha, &todo, &z_outside, &z_outside, vplayer, incomplete)?;
            todo = self.manager.difference(&pred, &z)?;
            if let Some(layers) = &mut layers
                && !self.manager.is_empty(&todo)
            {
                layers.push_layer(todo.clone());
            }
            z = self.manager.union(&z, &todo)?;
            z_outside = self.manager.difference(&z_outside, &todo)?;
            iteration += 1;
        }

        Ok((z, layers))
    }

    /// Computes the attractor of [`Self::attractor`], chaining the transition groups
    /// within an iteration: the `alpha` vertices that a group pulls in join the frontier that the
    /// next group searches from. The opponent's forced vertices are pulled in after all groups.
    ///
    /// The layers satisfy the same postconditions as those of [`Self::attractor_frontier`], except that every
    /// step of an iteration that adds vertices is a layer of its own, and an `alpha` vertex in layer
    /// `i` has an edge into the union of the layers before it.
    pub fn attractor_chaining(
        &self,
        alpha: Player,
        u: &B::Ldd,
        v: &B::Ldd,
        vplayer: &[B::Ldd; 2],
        incomplete: Option<&B::Ldd>,
        progress: &AttractorProgress,
    ) -> Result<(B::Ldd, Option<AttractorLayers<B>>), MercError> {
        let mut z = u.clone();
        let mut todo = u.clone();
        let mut z_outside = self.manager.difference(v, &z)?;
        let mut layers = self.compute_strategy.then(|| AttractorLayers::new(u.clone()));

        let mut iteration = 0usize;

        while !self.manager.is_empty(&todo) {
            progress.print_with(|| (iteration, num_vertices(&self.manager, &z)));
            trace!(
                "attractor_chaining: iteration {iteration}, |Z| = {}, |todo| = {}",
                num_vertices(&self.manager, &z),
                num_vertices(&self.manager, &todo)
            );

            // `frontier` holds `todo` and everything added in this iteration so far.
            let mut frontier = todo.clone();
            for relation in &self.relations {
                let candidates = self.manager.intersection(&z_outside, &vplayer[alpha.to_index()])?;
                let pulled_in = self.predecessors_group(relation, &candidates, &frontier)?;
                if self.manager.is_empty(&pulled_in) {
                    continue;
                }

                if let Some(layers) = &mut layers {
                    layers.push_layer(pulled_in.clone());
                }
                frontier = self.manager.union(&frontier, &pulled_in)?;
                z = self.manager.union(&z, &pulled_in)?;
                z_outside = self.manager.difference(&z_outside, &pulled_in)?;
            }

            let forced_owner = alpha.opponent();
            let candidates = self
                .manager
                .intersection(&z_outside, &vplayer[forced_owner.to_index()])?;
            let mut forced = self.predecessors(&candidates, &frontier)?;
            if let Some(incomplete) = incomplete {
                forced = self.manager.difference(&forced, incomplete)?;
            }
            for relation in &self.relations {
                let still_leaving = self.predecessors_group(relation, &forced, &z_outside)?;
                forced = self.manager.difference(&forced, &still_leaving)?;
            }
            if !self.manager.is_empty(&forced) {
                if let Some(layers) = &mut layers {
                    layers.push_layer(forced.clone());
                }
                frontier = self.manager.union(&frontier, &forced)?;
                z = self.manager.union(&z, &forced)?;
                z_outside = self.manager.difference(&z_outside, &forced)?;
            }

            todo = self.manager.difference(&frontier, &todo)?;
            iteration += 1;
        }

        Ok((z, layers))
    }

    /// Computes the attractor of [`Self::attractor`] by alternating two steps until nothing changes:
    /// the `alpha` vertices outside the set that reach it through `alpha` vertices outside the set,
    /// computed at once by [`merc_symbolic::LddOps::saturate_predecessors`], and the opponent's vertices whose
    /// edges all lead into the set.
    ///
    /// Saturation does not record the order in which it finds vertices. For the layers, the `alpha`
    /// vertices of a round are split by chaining the transition groups within them, as in
    /// [`Self::attractor_chaining`]; the forced vertices of a round are one layer.
    ///
    /// # Panics
    ///
    /// When this game is the result of [`Self::apply_strategy`], whose restriction saturation would
    /// ignore.
    pub fn attractor_saturation(
        &self,
        alpha: Player,
        u: &B::Ldd,
        v: &B::Ldd,
        vplayer: &[B::Ldd; 2],
        incomplete: Option<&B::Ldd>,
        progress: &AttractorProgress,
    ) -> Result<(B::Ldd, Option<AttractorLayers<B>>), MercError> {
        assert!(
            self.restriction.is_none(),
            "attractor_saturation: saturation fires the unrestricted relations"
        );

        let events: Vec<PredecessorEvent<B::Ldd>> = self
            .relations
            .iter()
            .filter_map(|relation| {
                let top = relation.read_indices.iter().chain(&relation.write_indices).min()?;
                Some(PredecessorEvent {
                    relation: relation.relation.clone(),
                    meta: relation.meta.clone(),
                    top: *top as usize,
                })
            })
            .collect();

        let forced_owner = alpha.opponent();
        let mut z = u.clone();
        let mut layers = self.compute_strategy.then(|| AttractorLayers::new(u.clone()));
        // The vertices added in the previous round. The set was closed under `alpha` predecessors
        // before them, so a new `alpha` vertex reaches the set through them, and an opponent vertex can
        // only become forced once its last successor outside the set has been added.
        let mut added = u.clone();

        // Keeping `constraint = V ∩ V_α` constant across rounds computes the same least fixpoint
        // as `(V \ Z) ∩ V_α` (elements already in `Z` are absorbed by `Z ∪ ...`) while letting
        // the backend reuse cached saturation entries across rounds and Zielonka calls.
        let constraint = self.manager.intersection(v, &vplayer[alpha.to_index()])?;
        let mut round = 0usize;
        loop {
            progress.print_with(|| (round, num_vertices(&self.manager, &z)));

            // Saturation can take long, so it reports the set built so far: a subset of `saturated`.
            let report = |set: &B::Ldd| progress.print_with(|| (round, num_vertices(&self.manager, set)));
            let saturated = self.manager.with_ops(|ops| {
                ops.saturate_predecessors(&z, &constraint, &events, self.saturation_epoch, Some(&report))
            })?;
            let pulled_in = self.manager.difference(&saturated, &z)?;
            if let Some(layers) = &mut layers {
                self.chain_layers(&pulled_in, &added, layers)?;
            }
            added = self.manager.union(&added, &pulled_in)?;
            z = saturated;

            let outside = self.manager.difference(v, &z)?;
            let candidates = self.manager.intersection(&outside, &vplayer[forced_owner.to_index()])?;
            let mut forced = self.predecessors(&candidates, &added)?;
            if let Some(incomplete) = incomplete {
                forced = self.manager.difference(&forced, incomplete)?;
            }
            for relation in &self.relations {
                let still_leaving = self.predecessors_group(relation, &forced, &outside)?;
                forced = self.manager.difference(&forced, &still_leaving)?;
            }

            if self.manager.is_empty(&forced) {
                return Ok((z, layers));
            }
            if let Some(layers) = &mut layers {
                layers.push_layer(forced.clone());
            }
            z = self.manager.union(&z, &forced)?;
            added = forced;
            round += 1;
        }
    }

    /// Splits `pulled_in` into layers appended to `layers` by chaining the transition groups: every
    /// vertex of a layer has an edge into `frontier` or into an earlier layer of the split.
    ///
    /// Precondition: every vertex of `pulled_in` reaches `frontier` along edges within `pulled_in`.
    /// Postcondition: the appended layers are pairwise disjoint and their union is `pulled_in`.
    ///
    /// This repeats a backward search over all of `pulled_in`, which can take as long as the
    /// saturation that found it, so it reports its own progress every 5 seconds: the pass, the
    /// number of layers appended, and the number of vertices not yet in a layer.
    fn chain_layers(
        &self,
        pulled_in: &B::Ldd,
        frontier: &B::Ldd,
        layers: &mut AttractorLayers<B>,
    ) -> Result<(), MercError> {
        let progress: TimeProgress<(usize, usize, SatCount)> = TimeProgress::new(
            |(pass, num_layers, remaining)| {
                info!(
                    "attractor: splitting saturated vertices into layers, pass {pass}, {num_layers} layers, \
                     {remaining} vertices left"
                );
            },
            5,
        );
        let first_layer = layers.len();

        let mut remaining = pulled_in.clone();
        let mut frontier = frontier.clone();
        let mut pass = 0usize;
        while !self.manager.is_empty(&remaining) {
            // `frontier` holds the vertices added in the previous pass and those added in this one.
            let mut added = self.manager.empty_set();
            for relation in &self.relations {
                let layer = self.predecessors_group(relation, &remaining, &frontier)?;
                if self.manager.is_empty(&layer) {
                    continue;
                }

                remaining = self.manager.difference(&remaining, &layer)?;
                frontier = self.manager.union(&frontier, &layer)?;
                added = self.manager.union(&added, &layer)?;
                layers.push_layer(layer);
                progress.print_with(|| {
                    (
                        pass,
                        layers.len() - first_layer,
                        num_vertices(&self.manager, &remaining),
                    )
                });
            }
            assert!(
                !self.manager.is_empty(&added),
                "chain_layers: a vertex does not reach the frontier within the vertices pulled in"
            );
            frontier = added;
            pass += 1;
        }
        Ok(())
    }

    /// Computes the attractor of [`Self::attractor`] without a `todo` frontier: each
    /// iteration recomputes control predecessors of the whole set `Z` against `V \ Z`, rather
    /// than only the vertices added last round.
    ///
    /// The layers satisfy the same postconditions as those of [`Self::attractor_frontier`], except that an
    /// `alpha` vertex in layer `i` has an edge into the union of the layers before it, not
    /// necessarily into layer `i - 1`.
    pub fn attractor_naive(
        &self,
        alpha: Player,
        u: &B::Ldd,
        v: &B::Ldd,
        vplayer: &[B::Ldd; 2],
        incomplete: Option<&B::Ldd>,
        progress: &AttractorProgress,
    ) -> Result<(B::Ldd, Option<AttractorLayers<B>>), MercError> {
        let mut z = u.clone();
        let mut layers = self.compute_strategy.then(|| AttractorLayers::new(u.clone()));

        let mut iteration = 0usize;

        loop {
            progress.print_with(|| (iteration, num_vertices(&self.manager, &z)));
            trace!(
                "attractor_naive: iteration {iteration}, |Z| = {}",
                num_vertices(&self.manager, &z)
            );

            let outside = self.manager.difference(v, &z)?;
            let pred = self.control_predecessors(alpha, &z, &outside, &outside, vplayer, incomplete)?;

            if self.manager.is_empty(&pred) {
                return Ok((z, layers));
            }

            if let Some(layers) = &mut layers {
                layers.push_layer(pred.clone());
            }

            z = self.manager.union(&z, &pred)?;
            iteration += 1;
        }
    }

    /// Removes the winning regions from `v`, growing `winning` (and `strategy`, when
    /// [`Self::compute_strategy`] is set) in place, and returns the resulting total subgraph.
    ///
    /// The strategy gets the layers of the attractor of each player's winning set as a piece; the
    /// deadlocks in `sinks` have no moves.
    ///
    /// Every deadlock in `sinks` is assigned to the *opponent* of its owner
    /// (`winning[Even] |= sinks ∩ Odd-owned`, `winning[Odd] |= sinks ∩ Even-owned`).
    pub fn compute_total_graph(
        &self,
        v: &B::Ldd,
        sinks: &B::Ldd,
        winning: &mut [B::Ldd; 2],
        strategy: &mut [Option<LayeredStrategy<B>>; 2],
        incomplete: Option<&B::Ldd>,
        progress: &AttractorProgress,
    ) -> Result<B::Ldd, MercError> {
        let vplayer = self.players(v)?;

        let complete_sinks = match incomplete {
            Some(incomplete) => self.manager.difference(sinks, incomplete)?,
            None => sinks.clone(),
        };

        if !self.manager.is_empty(&complete_sinks) {
            winning[Player::Even.to_index()] = self.manager.union(
                &winning[Player::Even.to_index()],
                &self
                    .manager
                    .intersection(&complete_sinks, &self.owned[Player::Odd.to_index()])?,
            )?;
            winning[Player::Odd.to_index()] = self.manager.union(
                &winning[Player::Odd.to_index()],
                &self
                    .manager
                    .intersection(&complete_sinks, &self.owned[Player::Even.to_index()])?,
            )?;
        }

        let (w0, s0) = self.attractor(
            Player::Even,
            &winning[Player::Even.to_index()],
            v,
            &vplayer,
            incomplete,
            progress,
        )?;
        let (w1, s1) = self.attractor(
            Player::Odd,
            &winning[Player::Odd.to_index()],
            v,
            &vplayer,
            incomplete,
            progress,
        )?;
        winning[Player::Even.to_index()] = w0;
        winning[Player::Odd.to_index()] = w1;

        for (strategy, layers) in strategy.iter_mut().zip([s0, s1]) {
            if let Some(layers) = layers {
                strategy.get_or_insert_with(LayeredStrategy::new).push_attractor(layers);
            }
        }

        self.manager
            .difference(&self.manager.difference(v, &winning[0])?, &winning[1])
    }

    /// Returns the vertices of `v` with even priority and with odd priority excluding sinks/
    pub fn parity(&self, v: &B::Ldd) -> Result<[B::Ldd; 2], MercError> {
        let mut parity = [self.empty()?, self.empty()?];
        for (&priority, block) in &self.priorities {
            let i = Player::from_priority(priority).to_index();
            parity[i] = self.manager.union(&parity[i], block)?;
        }

        let non_sinks = self.manager.difference(v, &self.sinks(v, v)?)?;
        Ok([
            self.manager.intersection(&non_sinks, &parity[0])?,
            self.manager.intersection(&non_sinks, &parity[1])?,
        ])
    }

    /// Returns the vertices of `v` whose priority is at most `c`.
    pub fn vertices_with_priority_at_most(&self, v: &B::Ldd, c: Priority) -> Result<B::Ldd, MercError> {
        let mut below = self.empty()?;
        for (&priority, block) in &self.priorities {
            if priority <= c {
                below = self.manager.union(&below, block)?;
            }
        }
        self.manager.intersection(v, &below)
    }

    /// Computes the monotone attractor set of `u` for player `alpha` at priority `c` within `v`:
    /// like [`Self::attractor`], but every vertex pulled in is additionally required to have
    /// priority at most `c`, together with its layers when [`Self::compute_strategy`] is set.
    ///
    /// Unlike [`Self::attractor`], the set does not include `u` itself, only the vertices pulled in.
    /// The layers have target `u` and layers `L₁, L₂, …`, with `L_i` the vertices pulled in at
    /// iteration `i`. The layers `L₁, …` are pairwise disjoint with union the returned set, and may overlap `u`. Every `alpha`
    /// vertex in `L_i` has an edge into `u ∪ L_{i-1}`, and every opponent vertex in `L_i` has all its
    /// edges within `v` into `u ∪ L₁ ∪ … ∪ L_{i-1}`.
    #[allow(clippy::too_many_arguments)]
    pub fn monotone_attractor(
        &self,
        u: &B::Ldd,
        alpha: Player,
        c: Priority,
        v: &B::Ldd,
        vplayer: &[B::Ldd; 2],
        incomplete: Option<&B::Ldd>,
        target: Option<&B::Ldd>,
    ) -> Result<(B::Ldd, Option<AttractorLayers<B>>), MercError> {
        let vc = self.vertices_with_priority_at_most(v, c)?;

        let mut z = self.empty()?;
        let mut todo = u.clone();
        let mut z_outside = v.clone();
        let mut layers = self.compute_strategy.then(|| AttractorLayers::new(u.clone()));

        while !self.manager.is_empty(&todo) {
            if let Some(target) = target
                && !self.manager.is_empty(&self.manager.intersection(target, &z)?)
            {
                return Ok((z, layers));
            }

            let search_target = self.manager.union(&todo, u)?;
            let outside = self.manager.difference(&z_outside, u)?;
            let pred = self.control_predecessors(alpha, &search_target, v, &outside, vplayer, incomplete)?;
            todo = self.manager.intersection(&vc, &self.manager.difference(&pred, &z)?)?;
            if let Some(layers) = &mut layers
                && !self.manager.is_empty(&todo)
            {
                layers.push_layer(todo.clone());
            }
            z = self.manager.union(&z, &todo)?;
            z_outside = self.manager.difference(&z_outside, &todo)?;
        }

        Ok((z, layers))
    }

    /// Returns the vertices of `v` for which partial solving is safe with respect to `alpha`: no
    /// matter how the unknown edges of `incomplete` turn out, `alpha`'s opponent cannot force
    /// play out of this set and into the unresolved region.
    ///
    /// The target of the opponent's attractor is `(incomplete ∩ opponent-owned) ∪
    /// sinks(incomplete, v)`: every `incomplete` vertex is a structural sink of `v` until explored,
    /// regardless of owner, so both terms are needed to keep the returned subgame total.
    pub fn safe_vertices(
        &self,
        alpha: Player,
        v: &B::Ldd,
        incomplete: &B::Ldd,
        progress: &AttractorProgress,
    ) -> Result<B::Ldd, MercError> {
        let vplayer = self.players(v)?;
        let opponent = alpha.opponent();

        // Restrict `incomplete` to the vertices of `v` to ensure we only consider relevant vertices.
        let incomplete = self.manager.intersection(incomplete, v)?;
        let sinks_of_incomplete = self.sinks(&incomplete, v)?;
        let target = self.manager.intersection(&incomplete, &vplayer[opponent.to_index()])?;
        let target = self.manager.union(&target, &sinks_of_incomplete)?;

        let (attracted, _) = self.attractor(opponent, &target, v, &vplayer, None, progress)?;
        self.manager.difference(v, &attracted)
    }

    /// One-shot control-predecessors computation, with `outside` computed automatically as `v \
    /// u`.
    pub fn control_predecessors_within(
        &self,
        alpha: Player,
        u: &B::Ldd,
        v: &B::Ldd,
        vplayer: &[B::Ldd; 2],
        incomplete: Option<&B::Ldd>,
    ) -> Result<B::Ldd, MercError> {
        let outside = self.manager.difference(v, u)?;
        self.control_predecessors(alpha, u, v, &outside, vplayer, incomplete)
    }

    /// Returns a copy of this game in which the edges of the `alpha` vertices are restricted to
    /// `strategy`: an `alpha` vertex keeps the edges [`LayeredStrategy`] allows it, which is none
    /// when it is in no layer after the first of a piece.
    /// The edges of the opponent are unchanged.
    ///
    /// No edge relation is built: [`Self::predecessors`] and [`Self::successors`] of the copy
    /// apply the moves of `strategy` to every query.
    ///
    /// # Panics
    ///
    /// When this game is itself the result of `apply_strategy`.
    pub fn apply_strategy(&self, alpha: Player, strategy: &LayeredStrategy<B>) -> Result<Self, MercError> {
        assert!(
            self.restriction.is_none(),
            "apply_strategy: the game is already restricted to a strategy"
        );

        let moves = strategy.prepare(&self.manager, &self.owned[alpha.to_index()])?;
        Ok(Self {
            manager: self.manager.clone(),
            vertices: self.vertices.clone(),
            owned: self.owned.clone(),
            priorities: self.priorities.clone(),
            relations: self
                .relations
                .iter()
                .map(|relation| SymbolicRelation {
                    relation: relation.relation.clone(),
                    meta: relation.meta.clone(),
                    read_indices: relation.read_indices.clone(),
                    write_indices: relation.write_indices.clone(),
                })
                .collect(),
            compute_strategy: self.compute_strategy,
            attractor_algorithm: self.attractor_algorithm,
            saturation_epoch: SaturationEpoch::fresh(),
            restriction: Some(Restriction { player: alpha, moves }),
        })
    }
}

/// Prints the size of the game: the number of vertices, of each player's vertices, and of the
/// vertices per priority (only the priorities that occur), one line each, for example
///
/// ```text
/// parity game: 12 vertices, 7 even and 5 odd
///   priority 0: 4 vertices
///   priority 1: 8 vertices
/// ```
///
/// Counting traverses the decision diagrams, so formatting costs time proportional to their sizes.
impl<B: LddBackend> fmt::Display for SymbolicParityGame<B> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "parity game: {} vertices, {} even and {} odd",
            num_vertices(&self.manager, &self.vertices),
            num_vertices(&self.manager, &self.owned[Player::Even.to_index()]),
            num_vertices(&self.manager, &self.owned[Player::Odd.to_index()])
        )?;
        for (priority, block) in &self.priorities {
            write!(
                f,
                "\n  priority {priority}: {} vertices",
                num_vertices(&self.manager, block)
            )?;
        }
        Ok(())
    }
}
