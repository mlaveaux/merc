use std::collections::BTreeMap;
use std::fmt;

use log::trace;

use merc_io::TimeProgress;
use merc_symbolic::LddBackend;
use merc_symbolic::OxiddBackend;
use merc_symbolic::SatCount;
use merc_symbolic::TransitionGroup;
use merc_symbolic::fix_element;
use merc_symbolic::merge;
use merc_utilities::MercError;

use crate::Player;
use crate::Priority;

/// Progress reported by [`SymbolicParityGame::attractor`]: the iteration number and the size of
/// the attractor set built so far.
pub type AttractorProgress = TimeProgress<(usize, SatCount)>;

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

    /// Returns `{ u ∈ u | ∃ v_elem ∈ v : u -> v_elem }`, the vertices of `u` with an edge into
    /// `v`.
    pub fn predecessors(&self, u: &B::Ldd, v: &B::Ldd) -> Result<B::Ldd, MercError> {
        let mut result = self.empty()?;
        for relation in &self.relations {
            result = self.manager.union(&result, &self.predecessors_group(relation, u, v)?)?;
        }
        Ok(result)
    }

    /// `predecessors(u, v)` restricted to a single transition relation.
    fn predecessors_group(&self, relation: &SymbolicRelation<B>, u: &B::Ldd, v: &B::Ldd) -> Result<B::Ldd, MercError> {
        self.manager
            .relational_predecessors(v, &relation.relation, &relation.meta, u)
    }

    /// Returns `{ w | ∃ elem ∈ u : elem -> w }`, the one-step successors of `u`.
    pub fn successors(&self, u: &B::Ldd) -> Result<B::Ldd, MercError> {
        let mut result = self.empty()?;
        for relation in &self.relations {
            result = self.manager.union(
                &result,
                &self
                    .manager
                    .relational_successors(u, &relation.relation, &relation.meta)?,
            )?;
        }
        Ok(result)
    }

    /// Returns the vertices of `u` that have no outgoing edge into `v` (i.e. are sinks w.r.t.
    /// `v`).
    pub fn sinks(&self, u: &B::Ldd, v: &B::Ldd) -> Result<B::Ldd, MercError> {
        self.manager.difference(u, &self.predecessors(u, v)?)
    }

    /// One attractor step: the vertices of `search_space` pulled in by the
    /// vertices most recently added to the attractor (`u`), for player `alpha`,
    /// together with the strategy edges this step contributes (when
    /// [`Self::compute_strategy`] is set).
    ///
    /// `alpha`-owned vertices in `search_space` with *any* edge into `u` are
    /// pulled in outright; `¬alpha`-owned vertices are pulled in only once
    /// *every* edge leaving them lands inside the attractor.
    ///
    /// `search_space` bounds where candidates are looked for; `outside` bounds
    /// what a `¬alpha` candidate must have no edge into.
    ///
    /// The strategy contribution an overapproximation of the real edges.
    fn control_predecessors(
        &self,
        alpha: Player,
        u: &B::Ldd,
        search_space: &B::Ldd,
        outside: &B::Ldd,
        vplayer: &[B::Ldd; 2],
        incomplete: Option<&B::Ldd>,
    ) -> Result<(B::Ldd, Option<B::Ldd>), MercError> {
        let candidates = self.predecessors(search_space, u)?;

        let forced_owner = alpha.opponent();
        let pulled_in = self.manager.intersection(&candidates, &vplayer[alpha.to_index()])?;
        let mut forced = self
            .manager
            .intersection(&candidates, &vplayer[forced_owner.to_index()])?;
        if let Some(incomplete) = incomplete {
            forced = self.manager.difference(&forced, incomplete)?;
        }

        let strategy = if self.compute_strategy {
            Some(merge(&self.manager, &self.manager.difference(&pulled_in, u)?, u)?)
        } else {
            None
        };

        for relation in &self.relations {
            let still_leaving = self.predecessors_group(relation, &forced, outside)?;
            forced = self.manager.difference(&forced, &still_leaving)?;
        }

        Ok((self.manager.union(&pulled_in, &forced)?, strategy))
    }

    /// Computes the attractor set of `u` for player `alpha` within `v`, i.e.
    /// the vertices from which `alpha` can force play into `u`, together with a
    /// winning strategy for the vertices pulled in along the way.
    ///
    /// `vplayer` denotes the sets of vertices controlled by each player within `v`.
    ///
    /// When `target` is given, the computation stops as soon as any vertex of
    /// `target` has entered the attractor. Carries a progress reporter that
    /// prints the iteration number and the size of the attractor set built so
    /// far.
    #[allow(clippy::too_many_arguments)]
    pub fn attractor(
        &self,
        alpha: Player,
        u: &B::Ldd,
        v: &B::Ldd,
        vplayer: &[B::Ldd; 2],
        incomplete: Option<&B::Ldd>,
        target: Option<&B::Ldd>,
        progress: &AttractorProgress,
    ) -> Result<(B::Ldd, Option<B::Ldd>), MercError> {
        let mut z = u.clone();
        let mut todo = u.clone();
        let mut z_outside = self.manager.difference(v, &z)?;
        let mut strategy = if self.compute_strategy {
            Some(self.empty()?)
        } else {
            None
        };

        progress.reset();
        let mut iteration = 0usize;

        while !self.manager.is_empty(&todo) {
            if let Some(target) = target
                && !self.manager.is_empty(&self.manager.intersection(target, &z)?)
            {
                return Ok((z, strategy));
            }

            progress.print((iteration, num_vertices(&self.manager, &z)));
            trace!(
                "attractor: iteration {iteration}, |Z| = {}, |todo| = {}",
                num_vertices(&self.manager, &z),
                num_vertices(&self.manager, &todo)
            );

            let (pred, step_strategy) =
                self.control_predecessors(alpha, &todo, &z_outside, &z_outside, vplayer, incomplete)?;
            todo = self.manager.difference(&pred, &z)?;
            if let Some(strategy) = &mut strategy {
                *strategy = self.manager.union(
                    strategy,
                    step_strategy
                        .as_ref()
                        .expect("control_predecessors returns Some when compute_strategy is set"),
                )?;
            }
            z = self.manager.union(&z, &todo)?;
            z_outside = self.manager.difference(&z_outside, &todo)?;
            iteration += 1;
        }

        Ok((z, strategy))
    }

    /// Computes the same attractor set as [`Self::attractor`], without a `todo` frontier: each
    /// iteration recomputes control predecessors of the whole set `Z` against `V \ Z`, rather
    /// than only the vertices added last round.
    #[allow(clippy::too_many_arguments)]
    pub fn attractor_naive(
        &self,
        alpha: Player,
        u: &B::Ldd,
        v: &B::Ldd,
        vplayer: &[B::Ldd; 2],
        incomplete: Option<&B::Ldd>,
        target: Option<&B::Ldd>,
        progress: &AttractorProgress,
    ) -> Result<(B::Ldd, Option<B::Ldd>), MercError> {
        let mut z = u.clone();
        let mut strategy = if self.compute_strategy {
            Some(self.empty()?)
        } else {
            None
        };

        progress.reset();
        let mut iteration = 0usize;

        loop {
            if let Some(target) = target
                && !self.manager.is_empty(&self.manager.intersection(target, &z)?)
            {
                return Ok((z, strategy));
            }

            progress.print((iteration, num_vertices(&self.manager, &z)));
            trace!(
                "attractor_naive: iteration {iteration}, |Z| = {}",
                num_vertices(&self.manager, &z)
            );

            let outside = self.manager.difference(v, &z)?;
            let (pred, step_strategy) =
                self.control_predecessors(alpha, &z, &outside, &outside, vplayer, incomplete)?;

            if self.manager.is_empty(&pred) {
                return Ok((z, strategy));
            }

            if let Some(strategy) = &mut strategy {
                *strategy = self.manager.union(
                    strategy,
                    step_strategy
                        .as_ref()
                        .expect("control_predecessors returns Some when compute_strategy is set"),
                )?;
            }

            z = self.manager.union(&z, &pred)?;
            iteration += 1;
        }
    }

    /// Removes the winning regions from `v`, growing `winning` (and `strategy`, when
    /// [`Self::compute_strategy`] is set) in place, and returns the resulting total subgraph.
    ///
    /// Every deadlock in `sinks` is assigned to the *opponent* of its owner
    /// (`winning[Even] |= sinks ∩ Odd-owned`, `winning[Odd] |= sinks ∩ Even-owned`).
    pub fn compute_total_graph(
        &self,
        v: &B::Ldd,
        sinks: &B::Ldd,
        winning: &mut [B::Ldd; 2],
        strategy: &mut [Option<B::Ldd>; 2],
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
            None,
            progress,
        )?;
        let (w1, s1) = self.attractor(
            Player::Odd,
            &winning[Player::Odd.to_index()],
            v,
            &vplayer,
            incomplete,
            None,
            progress,
        )?;
        winning[Player::Even.to_index()] = w0;
        winning[Player::Odd.to_index()] = w1;

        if self.compute_strategy {
            let s0 = s0.expect("compute_strategy is set");
            let s1 = s1.expect("compute_strategy is set");
            strategy[Player::Even.to_index()] = Some(match strategy[Player::Even.to_index()].take() {
                Some(existing) => self.manager.union(&existing, &s0)?,
                None => s0,
            });
            strategy[Player::Odd.to_index()] = Some(match strategy[Player::Odd.to_index()].take() {
                Some(existing) => self.manager.union(&existing, &s1)?,
                None => s1,
            });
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
    /// priority at most `c`.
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
    ) -> Result<B::Ldd, MercError> {
        let vc = self.vertices_with_priority_at_most(v, c)?;

        let mut z = self.empty()?;
        let mut todo = u.clone();
        let mut z_outside = v.clone();

        while !self.manager.is_empty(&todo) {
            if let Some(target) = target
                && !self.manager.is_empty(&self.manager.intersection(target, &z)?)
            {
                return Ok(z);
            }

            let search_target = self.manager.union(&todo, u)?;
            let outside = self.manager.difference(&z_outside, u)?;
            let (pred, _) = self.control_predecessors(alpha, &search_target, v, &outside, vplayer, incomplete)?;
            todo = self.manager.intersection(&vc, &self.manager.difference(&pred, &z)?)?;
            z = self.manager.union(&z, &todo)?;
            z_outside = self.manager.difference(&z_outside, &todo)?;
        }

        Ok(z)
    }

    /// Returns the vertices of `v` for which partial solving is safe with respect to `alpha`: no
    /// matter how the unknown edges of `incomplete` turn out, `alpha`'s opponent cannot force
    /// play out of this set and into the unresolved region.
    ///
    /// The seed is `(incomplete ∩ opponent-owned) ∪ sinks(incomplete, v)`: every `incomplete`
    /// vertex is a structural sink of `v` until explored, regardless of owner, so both terms are
    /// needed to keep the returned subgame total.
    pub fn safe_vertices(
        &self,
        alpha: Player,
        v: &B::Ldd,
        incomplete: &B::Ldd,
        progress: &AttractorProgress,
    ) -> Result<B::Ldd, MercError> {
        let vplayer = self.players(v)?;
        let opponent = alpha.opponent();

        let sinks_of_incomplete = self.sinks(incomplete, v)?;
        let seed = self.manager.intersection(incomplete, &vplayer[opponent.to_index()])?;
        let seed = self.manager.union(&seed, &sinks_of_incomplete)?;

        let (attracted, _) = self.attractor(opponent, &seed, v, &vplayer, None, None, progress)?;
        self.manager.difference(v, &attracted)
    }

    /// One-shot control-predecessors computation, with `outside` computed automatically as `v \
    /// u` and its strategy contribution discarded.
    pub fn control_predecessors_within(
        &self,
        alpha: Player,
        u: &B::Ldd,
        v: &B::Ldd,
        vplayer: &[B::Ldd; 2],
        incomplete: Option<&B::Ldd>,
    ) -> Result<B::Ldd, MercError> {
        let outside = self.manager.difference(v, u)?;
        Ok(self.control_predecessors(alpha, u, v, &outside, vplayer, incomplete)?.0)
    }

    /// Returns a copy of this game where every `alpha`-owned source vertex has
    /// had its outgoing edges restricted to `strategy`.
    ///
    /// `strategy` is expected over the doubled, interleaved global vector
    /// `[from_0, to_0, from_1, to_1, …]`. A group's row is classified as `alpha`-owned by
    /// projecting it onto the group's own read positions and testing membership of
    /// `owned[alpha]`; every other row passes through unchanged. This requires every group's read
    /// positions to determine the owner of its source vertex.
    pub fn apply_strategy(&self, alpha: Player, strategy: &B::Ldd) -> Result<Self, MercError> {
        let all_vertices = self.vertices();
        let strategy_is_empty = self.manager.is_empty(strategy);
        let alpha_vertices = &self.owned[alpha.to_index()];

        // The interleaved cartesian product doesn't depend on the group; only its projection onto
        // each group's own read/write shape (below) does.
        let alpha_rows_full = merge(&self.manager, alpha_vertices, all_vertices)?;

        let mut relations = Vec::with_capacity(self.relations.len());
        for relation in &self.relations {
            let keep: Vec<usize> = relation
                .read_indices
                .iter()
                .map(|&r| 2 * r as usize)
                .chain(relation.write_indices.iter().map(|&w| 2 * w as usize + 1))
                .collect();
            let projection_meta = self.manager.projection_meta(&keep)?;

            // The rows of this group whose source is `alpha`-owned, in the group's own
            // read/write shape.
            let alpha_rows = self.manager.project(&alpha_rows_full, &projection_meta)?;
            let alpha_part = self.manager.intersection(&relation.relation, &alpha_rows)?;
            let other_part = self.manager.difference(&relation.relation, &alpha_part)?;

            let restricted_alpha_part = if strategy_is_empty {
                self.empty()?
            } else {
                let projected_strategy = self.manager.project(strategy, &projection_meta)?;
                self.manager.intersection(&alpha_part, &projected_strategy)?
            };

            let new_relation = self.manager.union(&other_part, &restricted_alpha_part)?;

            relations.push(SymbolicRelation {
                relation: new_relation,
                meta: relation.meta.clone(),
                read_indices: relation.read_indices.clone(),
                write_indices: relation.write_indices.clone(),
            });
        }

        Ok(Self {
            manager: self.manager.clone(),
            vertices: self.vertices.clone(),
            owned: self.owned.clone(),
            priorities: self.priorities.clone(),
            relations,
            compute_strategy: self.compute_strategy,
        })
    }
}

/// Prints per-priority and per-owner vertex counts.
impl<B: LddBackend> fmt::Display for SymbolicParityGame<B> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (priority, block) in &self.priorities {
            writeln!(
                f,
                "priority {priority}: {} vertices",
                num_vertices(&self.manager, block)
            )?;
        }

        write!(
            f,
            "{} even vertices and {} odd vertices",
            num_vertices(&self.manager, &self.owned[Player::Even.to_index()]),
            num_vertices(&self.manager, &self.owned[Player::Odd.to_index()])
        )
    }
}
