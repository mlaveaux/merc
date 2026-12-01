//! Two-phase evidence generation, see [crate::solve_with_evidence].

use std::collections::HashMap;
use std::collections::HashSet;
use std::collections::VecDeque;
use std::sync::OnceLock;

use log::info;
use merc_data::DataExpression;
use merc_data::is_closed;
use merc_lts::LabelledTransitionSystem;
use merc_lts::LtsBuilder;
use merc_lts::LtsBuilderMem;
use merc_lts::StateIndex;
use merc_pbes::CounterExampleKind;
use merc_pbes::Pbes;
use merc_pbes::PbesExpression;
use merc_pbes::PropositionalVariableInstantiation;
use merc_pbes::counter_example_index;
use merc_pbes::has_counter_example_information;
use merc_pbes::remove_counter_example_info;
use merc_pbes::replace_instantiations;
use merc_utilities::MercError;
use merc_vpg::PG;
use merc_vpg::Player;
use merc_vpg::Set;
use merc_vpg::Strategy;
use merc_vpg::VertexIndex;
use merc_vpg::solve_zielonka;

use crate::PbesGame;
use crate::PbesVertexLabel;

/// The kind of evidence that explains a win of `winner`: a witness when the
/// PBES is true, a counterexample when it is false.
fn explaining(winner: Player) -> CounterExampleKind {
    match winner {
        Player::Even => CounterExampleKind::Positive,
        Player::Odd => CounterExampleKind::Negative,
    }
}

/// The constant that makes `player` lose a dependency.
fn losing_constant(player: Player) -> PbesExpression {
    match player {
        Player::Even => PbesExpression::false_constant(),
        Player::Odd => PbesExpression::true_constant(),
    }
}

/// Returns the winner of the initial vertex of `game`.
fn initial_winner<G: PG>(game: &G, solution: &[Set; 2]) -> Player {
    if solution[Player::Even.to_index()][*game.initial_vertex()] {
        Player::Even
    } else {
        Player::Odd
    }
}

/// Returns the strategy of `player`.
fn strategy_of(strategies: [Strategy; 2], player: Player) -> Strategy {
    let [even, odd] = strategies;
    match player {
        Player::Even => even,
        Player::Odd => odd,
    }
}

/// The successors of `vertex` that `winner` relies on: only the strategy
/// successor for a vertex the winner owns and has a strategy for, and every
/// successor otherwise.
fn relied_on_successors<'a, G: PG>(
    game: &'a G,
    strategy: &'a Strategy,
    winner: Player,
    vertex: VertexIndex,
) -> Box<dyn Iterator<Item = VertexIndex> + 'a> {
    if game.owner(vertex) == winner
        && let Some(&successor) = strategy.get(vertex)
    {
        Box::new(std::iter::once(successor))
    } else {
        Box::new(game.outgoing_edges(vertex).map(|edge| edge.to()))
    }
}

/// Returns the vertices of the proof graph (or refutation graph when `winner`
/// is odd) induced by the winning `strategy` from the initial vertex, in
/// breadth-first order: those reachable when the winner follows `strategy` and
/// the opponent may take any edge. The paper calls this the minimal proof
/// graph.
fn minimal_proof_graph<G: PG>(game: &G, strategy: &Strategy, winner: Player) -> Vec<VertexIndex> {
    let initial = game.initial_vertex();
    let mut visited = HashSet::from([initial]);
    let mut queue = VecDeque::from([initial]);
    let mut result = Vec::new();
    while let Some(vertex) = queue.pop_front() {
        result.push(vertex);
        for successor in relied_on_successors(game, strategy, winner, vertex) {
            if visited.insert(successor) {
                queue.push_back(successor);
            }
        }
    }
    result
}

/// The solved first phase, which restricts the dependencies explored in the
/// second phase: `combine(true(E), PG(core(E)))` in the paper when the PBES is
/// true, and its dual with `false(E)` and a refutation graph when it is false,
/// computed on the fly as mCRL2's `rewrite_star_substitution` does.
pub struct EvidenceGuide {
    game: PbesGame,
    strategy: Strategy,
    winner: Player,
    vertex_of: HashMap<PropositionalVariableInstantiation, VertexIndex>,
    /// The first source passed to [EvidenceGuide::retained] that the first phase did not explore.
    unexplored: OnceLock<String>,
}

impl EvidenceGuide {
    /// Creates the guide from the explored core, its solution and the strategies of both players.
    pub fn new(game: PbesGame, solution: &[Set; 2], strategies: [Strategy; 2]) -> Self {
        let winner = initial_winner(&game, solution);
        let vertex_of = game
            .iter_vertices()
            .filter_map(|vertex| match game.vertex_label(vertex) {
                Some(PbesVertexLabel::Instantiation(instantiation)) => Some((instantiation.clone(), vertex)),
                _ => None,
            })
            .collect();
        EvidenceGuide {
            game,
            strategy: strategy_of(strategies, winner),
            winner,
            vertex_of,
            unexplored: OnceLock::new(),
        }
    }

    /// The winner of the initial instantiation; even means that the PBES is true.
    pub fn winner(&self) -> Player {
        self.winner
    }

    /// The kind of evidence that explains the win, and thus is kept in the second phase.
    pub fn evidence_kind(&self) -> CounterExampleKind {
        explaining(self.winner)
    }

    /// Returns the instantiations that `source` depends on in the core according to the
    /// winner's strategy.
    ///
    /// Nested subformula vertices are walked through, since their dependencies stem from the
    /// right-hand side of `source` as well. An evidence instantiation has a constant right-hand
    /// side, so it depends on nothing.
    ///
    /// The second phase only reaches instantiations that the first phase explored, unless the two
    /// phases rewrite to different normal forms. Every dependency of a `source` that the first phase
    /// did not explore is replaced, and the source is recorded so that [solve_with_evidence]
    /// reports it.
    pub fn retained(&self, source: &PropositionalVariableInstantiation) -> Retained {
        let mut instantiations = HashSet::new();
        let start = self.vertex_of.get(source);
        if start.is_none() && CounterExampleKind::of_name(source.name().value()).is_none() {
            let _ = self.unexplored.set(source.to_string());
        }

        if let Some(&start) = start {
            let mut todo = vec![start];
            let mut visited = HashSet::from([start]);
            while let Some(vertex) = todo.pop() {
                for successor in relied_on_successors(&self.game, &self.strategy, self.winner, vertex) {
                    match self.game.vertex_label(successor) {
                        Some(PbesVertexLabel::Instantiation(instantiation)) => {
                            instantiations.insert(instantiation.clone());
                        }
                        Some(PbesVertexLabel::Subformula) => {
                            if visited.insert(successor) {
                                todo.push(successor);
                            }
                        }
                        Some(PbesVertexLabel::Sink(_)) | None => {}
                    }
                }
            }
        }

        Retained {
            evidence_kind: self.evidence_kind(),
            losing: losing_constant(self.winner),
            instantiations,
        }
    }
}

/// The dependencies of a single instantiation that the second phase keeps, see
/// [EvidenceGuide::retained].
pub struct Retained {
    evidence_kind: CounterExampleKind,
    losing: PbesExpression,
    instantiations: HashSet<PropositionalVariableInstantiation>,
}

impl Retained {
    /// Returns true iff the instantiation `target` is kept: it is evidence that explains the
    /// win, or a dependency that the winner relies on.
    pub fn keeps(&self, target: &PropositionalVariableInstantiation) -> bool {
        CounterExampleKind::of_name(target.name().value()) == Some(self.evidence_kind)
            || self.instantiations.contains(target)
    }

    /// Replaces every closed instantiation in `rhs` that is not kept by the constant that makes
    /// the winner lose it, and simplifies the result.
    ///
    /// An instantiation with free variables, such as `X(s + e)` under a quantifier over `e`,
    /// cannot be looked up in the first phase and is left unchanged, as in mCRL2's
    /// `rewrite_star_substitution`. Keeping a dependency is sound but makes the second phase
    /// larger, so an explorer should apply this to every instance after the quantifiers of the
    /// right-hand side have been eliminated.
    ///
    /// The replacement must be applied before the right-hand side is split into vertices: its
    /// subformulas are shared between sources whose dependencies differ.
    pub fn apply(&self, rhs: &PbesExpression) -> PbesExpression {
        replace_instantiations(&rhs.copy(), &mut HashMap::new(), |instantiation| {
            let instantiation = instantiation.protect();
            let is_closed = instantiation.arguments().iter().all(|argument| is_closed(&argument));
            if !is_closed || self.keeps(&instantiation) {
                None
            } else {
                Some(self.losing.clone())
            }
        })
    }
}

/// The outcome of [solve_with_evidence].
#[derive(Debug)]
pub struct Evidence {
    /// The winner of the initial instantiation; even means that the PBES is true.
    pub winner: Player,

    /// The evidence instantiations of a minimal proof graph of the second phase, in breadth-first
    /// order: `Zpos` instantiations (a witness) when the PBES is true, `Zneg` instantiations (a
    /// counterexample) when it is false.
    pub instantiations: Vec<PropositionalVariableInstantiation>,
}

/// Solves `pbes`, a PBES generated by `lps2pbes --counter-example`, and returns the evidence for
/// the winner.
///
/// Such a PBES has equations `nu Zpos_i_a(d, e, d') = true` and `nu Zneg_i_a(d, e, d') = false`
/// for every multi-action of the LPS, whose instantiations record the transitions that a witness
/// (respectively a counterexample) depends on. Following Stramaglia, Keiren, Laveaux and
/// Willemse, *Efficient Evidence Generation for Modal µ-Calculus Model Checking*
/// (arXiv:2501.15938), and mCRL2's `pbessolve`, it is solved in two phases:
///
/// 1. The core ([remove_counter_example_info] with nothing kept) is explored and solved, which
///    decides the winner and yields its strategy.
/// 2. The PBES with only the winner's evidence is explored, where every dependency that the
///    winner's strategy does not use in the first game is replaced by the losing constant (see
///    [EvidenceGuide]). The evidence instantiations of the proof graph induced by the winner's
///    strategy in this game form the evidence.
///
/// `explore` instantiates the given PBES into a parity game whose initial vertex is its initial
/// instantiation. In the second phase it is passed the guide, and must apply
/// [EvidenceGuide::retained] to the instantiated right-hand side of every instantiation
/// before turning it into vertices (see [Retained::apply]).
///
/// The vertices of the two phases are matched by their instantiation, so both phases must
/// produce the same normal forms for the arguments: the same rewriter over the same data
/// specification. mCRL2 shares a single rewriter between its two passes for this reason.
pub fn solve_with_evidence<E>(pbes: &Pbes, mut explore: E) -> Result<Evidence, MercError>
where
    E: FnMut(&Pbes, Option<&EvidenceGuide>) -> Result<PbesGame, MercError>,
{
    if !has_counter_example_information(pbes) {
        return Err("The PBES has no evidence information; generate it with `lps2pbes --counter-example`".into());
    }

    let core = explore(&remove_counter_example_info(pbes, None), None)?;
    info!(
        "Explored the core into {} vertices and {} edges",
        core.num_of_vertices(),
        core.num_of_edges()
    );
    let (solution, strategies) = solve_zielonka(&core, true);
    let guide = EvidenceGuide::new(
        core,
        &solution,
        strategies.ok_or("The solver did not compute a strategy")?,
    );
    let winner = guide.winner();
    info!("The core is solved, {winner:?} wins");

    let kind = guide.evidence_kind();
    let guided = explore(&remove_counter_example_info(pbes, Some(kind)), Some(&guide))?;
    info!(
        "Explored the guided PBES into {} vertices and {} edges",
        guided.num_of_vertices(),
        guided.num_of_edges()
    );
    if let Some(source) = guide.unexplored.get() {
        return Err(format!(
            "The second phase of evidence generation reached {source}, which the first phase did not explore; both phases must rewrite with the same rewriter"
        )
        .into());
    }

    let (solution, strategies) = solve_zielonka(&guided, true);
    if initial_winner(&guided, &solution) != winner {
        return Err("The two phases of evidence generation disagree on the solution, this is a bug".into());
    }
    let strategy = strategy_of(strategies.ok_or("The solver did not compute a strategy")?, winner);

    let instantiations: Vec<_> = minimal_proof_graph(&guided, &strategy, winner)
        .into_iter()
        .filter_map(|vertex| match guided.vertex_label(vertex) {
            Some(PbesVertexLabel::Instantiation(instantiation))
                if CounterExampleKind::of_name(instantiation.name().value()) == Some(kind) =>
            {
                Some(instantiation.clone())
            }
            _ => None,
        })
        .collect();
    info!("The evidence consists of {} instantiations", instantiations.len());

    Ok(Evidence { winner, instantiations })
}

/// A transition of the LPS that the evidence relies on.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct EvidenceTransition {
    /// The summand index in the name of the evidence variable. `lps2pbes` creates one evidence
    /// variable per multi-action, so summands with syntactically equal multi-actions share it, and
    /// the index is that of the last of them.
    pub summand: usize,

    /// The values of the process parameters in the source state.
    pub source: Vec<DataExpression>,

    /// The values of the arguments of the actions, in the order of the multi-action.
    pub action_arguments: Vec<DataExpression>,

    /// The values of the process parameters in the target state.
    pub target: Vec<DataExpression>,
}

impl EvidenceTransition {
    /// Decodes an evidence instantiation `Z{pos,neg}_<summand>_<actions>(d, e, d')` of an LPS
    /// with `num_process_parameters` process parameters: `lps2pbes` declares the parameters as
    /// the source state `d`, the action arguments `e` and the target state `d'`.
    ///
    /// The number of process parameters cannot be read from the instantiation. A wrong number is
    /// detected when it leaves too few arguments, or when the source and target states that it
    /// implies differ in the sort of a parameter.
    pub fn from_instantiation(
        instantiation: &PropositionalVariableInstantiation,
        num_process_parameters: usize,
    ) -> Result<Self, MercError> {
        let name = instantiation.name();
        let summand = counter_example_index(name.value())
            .ok_or_else(|| format!("{name} is not the name of an evidence equation"))?;

        let values: Vec<DataExpression> = instantiation.arguments().iter().collect();
        if values.len() < 2 * num_process_parameters {
            return Err(format!(
                "Evidence instantiation {instantiation} has {} arguments, but the LPS has {num_process_parameters} process parameters",
                values.len()
            )
            .into());
        }

        let num_arguments = values.len() - 2 * num_process_parameters;
        let transition = EvidenceTransition {
            summand,
            source: values[..num_process_parameters].to_vec(),
            action_arguments: values[num_process_parameters..num_process_parameters + num_arguments].to_vec(),
            target: values[num_process_parameters + num_arguments..].to_vec(),
        };

        for (index, (source, target)) in transition.source.iter().zip(&transition.target).enumerate() {
            let (source_sort, target_sort) = (source.data_sort(), target.data_sort());
            if source_sort != target_sort {
                return Err(format!(
                    "Evidence instantiation {instantiation} does not match an LPS with {num_process_parameters} process parameters: parameter {index} is {source} of sort {source_sort} in the source state, but {target} of sort {target_sort} in the target state"
                )
                .into());
            }
        }

        Ok(transition)
    }
}

/// Builds the evidence as a labelled transition system: the part of `transitions` that is
/// reachable from `initial_state`, where `label` prints the action of a transition.
///
/// States are matched by their terms, so `initial_state` must be in the normal form of the
/// rewriter that produced the evidence. Every non-empty evidence starts with a transition from
/// the initial state, so it is an error when no transition leaves `initial_state`.
pub fn evidence_lts<F>(
    transitions: &[EvidenceTransition],
    initial_state: &[DataExpression],
    mut label: F,
) -> Result<LabelledTransitionSystem<String>, MercError>
where
    F: FnMut(&EvidenceTransition) -> Result<String, MercError>,
{
    let mut outgoing: HashMap<&[DataExpression], Vec<&EvidenceTransition>> = HashMap::new();
    for transition in transitions {
        outgoing.entry(&transition.source).or_default().push(transition);
    }
    if !transitions.is_empty() && !outgoing.contains_key(initial_state) {
        let state: Vec<String> = initial_state.iter().map(ToString::to_string).collect();
        return Err(format!(
            "No evidence transition starts in the initial state ({}); it must be in the normal form of the rewriter that produced the evidence",
            state.join(", ")
        )
        .into());
    }

    let mut builder = LtsBuilderMem::new(Vec::new(), Vec::new());
    let mut indices: HashMap<&[DataExpression], StateIndex> = HashMap::from([(initial_state, StateIndex::new(0))]);
    let mut queue = VecDeque::from([initial_state]);
    while let Some(state) = queue.pop_front() {
        let from = indices[state];
        for transition in outgoing.get(state).into_iter().flatten() {
            let next = indices.len();
            let to = *indices.entry(&transition.target).or_insert_with(|| {
                queue.push_back(&transition.target);
                StateIndex::new(next)
            });
            builder.add_transition(from, label(transition)?.as_str(), to)?;
        }
    }
    builder.require_num_of_states(indices.len());

    Ok(builder.finish(StateIndex::new(0), true))
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use merc_data::DataExpression;
    use merc_data::DataFunctionSymbol;
    use merc_data::DataVariable;
    use merc_data::SortExpression;
    use merc_pbes::CounterExampleKind;
    use merc_pbes::PbesExpression;
    use merc_pbes::PropositionalVariableInstantiation;
    use merc_utilities::optimized_disjunction;

    use super::Retained;

    fn nat(value: &str) -> DataExpression {
        DataFunctionSymbol::with_sort(value, SortExpression::nat().copy()).into()
    }

    /// An instantiation with free variables cannot be looked up in the first phase, so it is kept,
    /// while a closed one that the winner does not rely on is replaced by the losing constant.
    #[test]
    fn test_retained_keeps_open_instantiations() {
        let n: DataExpression = DataVariable::with_sort("n", SortExpression::nat().copy()).into();
        let x =
            |argument: &DataExpression| PropositionalVariableInstantiation::new("X", std::slice::from_ref(argument));
        let retained = Retained {
            evidence_kind: CounterExampleKind::Positive,
            losing: PbesExpression::false_constant(),
            instantiations: HashSet::from([x(&nat("0"))]),
        };

        // X(n) || X(1) || X(0) becomes X(n) || X(0): X(1) is closed but not retained.
        let rhs = optimized_disjunction([x(&n).into(), x(&nat("1")).into(), x(&nat("0")).into()]);
        let expected = optimized_disjunction([x(&n).into(), x(&nat("0")).into()]);
        assert_eq!(retained.apply(&rhs), expected);
    }
}
