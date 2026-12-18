use std::collections::HashMap;
use std::convert::Infallible;
use std::fmt;
use std::ops::ControlFlow;

use log::debug;
use log::info;

use log::warn;
use merc_collections::ByteCompressedVec;
use merc_collections::IndexedSet;
use merc_formula::FormulaType;
use merc_formula::ModalEquationSystem;
use merc_formula::ModalSpecification;
use merc_io::TimeProgress;
use merc_lts::LTS;
use merc_lts::LabelledTransitionSystem;
use merc_lts::StateIndex;
use merc_lts::Transition;
use merc_lts::TransitionLabel;
use merc_syntax::ActFrm;
use merc_syntax::ActFrmBinaryOp;
use merc_syntax::ActFrmKind;
use merc_syntax::FixedPointOperator;
use merc_syntax::ModalityOperator;
use merc_syntax::MultiAction;
use merc_syntax::RegFrm;
use merc_syntax::RegFrmKind;
use merc_syntax::StateFrm;
use merc_syntax::StateFrmKind;
use merc_syntax::StateFrmOp;
use merc_syntax::StateVarDecl;
use merc_syntax::Traverse;
use merc_syntax::UntypedStateFrmSpec;
use merc_syntax::fresh_state_var_generator;
use merc_utilities::FreshNameGenerator;
use merc_utilities::MercError;

use crate::ParityGame;
use crate::Player;
use crate::Priority;
use crate::VertexIndex;
use crate::compute_reachable;

/// Type checks `spec` (first desugaring regular formulas in modalities) and translates it against
/// `lts` into a total parity game, in which player even wins the initial vertex iff the initial state
/// of `lts` satisfies the formula.
///
/// # Details
///
/// `spec`'s own `act` declarations are optional: with none, every action is accepted as a "simple
/// action" — a plain LTS label, matched structurally rather than typed — see
/// [`merc_formula::ModalSpecification`].
///
/// The formulas are restricted as in [`crate::translate_vpg`], but the actions can have arguments.
///
/// # Errors
///
/// Returns an error if a label of `lts` is not a multi-action, or if `spec` does not type check.
///
/// # Panics
///
/// Panics if `spec` contains an operator that is not supported.
pub fn translate(
    lts: &LabelledTransitionSystem<String>,
    mut spec: UntypedStateFrmSpec,
) -> Result<ParityGame, MercError> {
    // Parses all labels into MultiAction once
    let labels = lts
        .labels()
        .iter()
        .map(|label| {
            if label.is_tau_label() {
                Ok(MultiAction::tau())
            } else {
                MultiAction::parse(label)
            }
        })
        .collect::<Result<Vec<MultiAction>, MercError>>()?;

    let mut identifier_generator = fresh_state_var_generator(&spec.formula);
    spec.formula = translate_regular_formulas(spec.formula, &mut identifier_generator);
    debug!("Translated regular formulas: {}", spec.formula);

    let checked = ModalSpecification::from_untyped(spec, FormulaType::Bool)?;
    let equation_system = checked.equation_system();
    debug!("{}", equation_system);

    // Warn about any labels that are used in the formula but do not correspond to any label in the LTS.
    warn_unknown_action_labels(equation_system, &labels);

    let mut algorithm: Translation<'_, _, ()> = Translation::new(lts, &labels, equation_system);
    algorithm.translate(lts.initial_state_index(), 0, |_| (), |_, _| Ok(()))?;

    // Construct the parity game from the collected vertices and edges, where the `()` edge label is ignored.
    let vertices = algorithm.vertices();
    let result = ParityGame::from_edges(
        VertexIndex::new(0),
        vertices.iter().map(|(player, _)| *player).collect(),
        ByteCompressedVec::with_iter(vertices.iter().map(|(_, priority)| *priority)),
        true,
        || algorithm.edges.iter().map(|(s, _, t)| (*s, *t)),
    );

    // Check that all vertices are reachable from the initial vertex. After
    // totality it could be that the true or false nodes are not reachable.
    if cfg!(debug_assertions) {
        let (_, reachable_vertices) = compute_reachable(&result);
        debug_assert!(
            reachable_vertices.iter().all(|v| v.is_some()),
            "Not all vertices are reachable from the initial vertex"
        );
    }

    Ok(result)
}

/// Produces a warning for each label that is used in the formula but does not correspond to any label in the LTS.
pub fn warn_unknown_action_labels(equation_system: &ModalEquationSystem, labels: &[MultiAction]) {
    for equation in equation_system.iter() {
        warn_unknown_action_labels_in(equation.body(), labels);
    }
}

/// A traversal covers a single node type, so the modalities, the regular formulas they carry and
/// the action formulas inside those are three nested traversals.
fn warn_unknown_action_labels_in(formula: &StateFrm, labels: &[MultiAction]) {
    formula.visit::<(), _>(|statefrm| {
        if let StateFrmKind::Modality { formula, .. } = &statefrm.node {
            formula.visit::<(), _>(|regfrm| {
                if let RegFrmKind::Action(act_frm) = &regfrm.node {
                    act_frm.visit::<(), _>(|act_frm| {
                        if let ActFrmKind::MultAct(action) = &act_frm.node
                            && !labels.contains(action)
                        {
                            warn!(
                                "Label {} in formula does not correspond to any label in the LTS",
                                action
                            );
                        }

                        ControlFlow::Continue(())
                    });
                }

                ControlFlow::Continue(())
            });
        }

        ControlFlow::Continue(())
    });
}

/// Translates regular formulas in modalities to fixpoint equations.
///
/// # Details
///
/// Applies these transformations:
///
/// ```plain
/// [a*]phi = nu I. [a]I && phi
/// [a+]phi = [a](nu I. [a]I && phi)
/// [a+b]phi = [a]phi && [b]phi
/// [a.b]phi = [a][b]phi
/// ```
///
/// and symmetrical for the diamond operator:
/// ```plain
/// <a*>phi = mu I. <a>I || phi
/// <a+>phi = <a>(mu I. <a>I || phi)
/// <a+b>phi = <a>phi || <b>phi
/// <a.b>phi = <a><b>phi
/// ```
///
/// Afterwards every modality contains a regular formula that is a single step, see [is_single_step]. A choice
/// that is already a single step is kept, since splitting it copies `phi`.
pub(crate) fn translate_regular_formulas(formula: StateFrm, identifier_generator: &mut FreshNameGenerator) -> StateFrm {
    let translated = formula.apply::<Infallible, _>(|subformula| {
        let StateFrmKind::Modality {
            operator,
            formula,
            expr,
        } = &subformula.node
        else {
            return Ok(None);
        };

        if is_single_step(formula) {
            return Ok(None);
        }

        let modality = |formula: &RegFrm, expr: StateFrm| -> StateFrm {
            StateFrmKind::Modality {
                operator: *operator,
                formula: formula.clone(),
                expr: Box::new(expr),
            }
            .into()
        };

        let unfolded = match &formula.node {
            RegFrmKind::Action(_) => unreachable!("An action formula is a single step"),
            RegFrmKind::Iteration(inner) => {
                convert_regular_iteration(*operator, inner, identifier_generator.generate("I"), expr)
            }
            RegFrmKind::Plus(inner) => modality(
                inner,
                convert_regular_iteration(*operator, inner, identifier_generator.generate("I"), expr),
            ),
            RegFrmKind::Sequence { lhs, rhs } => modality(lhs, modality(rhs, *expr.clone())),
            RegFrmKind::Choice { lhs, rhs } => StateFrmKind::Binary {
                op: modality_connective(*operator),
                lhs: Box::new(modality(lhs, *expr.clone())),
                rhs: Box::new(modality(rhs, *expr.clone())),
            }
            .into(),
        };

        // The regular formulas in the result are strictly smaller, but need not be single steps yet.
        Ok(Some(translate_regular_formulas(unfolded, identifier_generator)))
    });

    match translated {
        Ok(formula) => formula,
        Err(error) => match error {},
    }
}

/// Returns true iff the regular formula is an action formula, or a choice between single steps. These are the
/// formulas that [match_regular_formula] accepts.
fn is_single_step(formula: &RegFrm) -> bool {
    formula
        .visit::<(), _>(|formula| match &formula.node {
            RegFrmKind::Action(_) | RegFrmKind::Choice { .. } => ControlFlow::Continue(()),
            RegFrmKind::Sequence { .. } | RegFrmKind::Iteration(_) | RegFrmKind::Plus(_) => ControlFlow::Break(()),
        })
        .is_none()
}

/// Returns the connective that combines the alternatives of a modality: a box must hold for all of them, a diamond
/// for at least one.
fn modality_connective(modality: ModalityOperator) -> StateFrmOp {
    match modality {
        ModalityOperator::Box => StateFrmOp::Conjunction,
        ModalityOperator::Diamond => StateFrmOp::Disjunction,
    }
}

/// Converts an iteration `reg_frm*` in a modality over `expr` to a fixpoint formula, which binds `iteration_var`.
fn convert_regular_iteration(
    modality: ModalityOperator,
    reg_frm: &RegFrm,
    iteration_var: String,
    expr: &StateFrm,
) -> StateFrm {
    StateFrmKind::FixedPoint {
        operator: match modality {
            ModalityOperator::Box => FixedPointOperator::Greatest,
            ModalityOperator::Diamond => FixedPointOperator::Least,
        },
        variable: StateVarDecl::new(iteration_var.clone().into(), Vec::new()),
        body: Box::new(
            StateFrmKind::Binary {
                op: modality_connective(modality),
                lhs: Box::new(
                    StateFrmKind::Modality {
                        operator: modality,
                        formula: reg_frm.clone(),
                        expr: Box::new(StateFrmKind::Id(iteration_var.into(), Vec::new()).into()),
                    }
                    .into(),
                ),
                rhs: Box::new(expr.clone()),
            }
            .into(),
        ),
    }
    .into()
}

/// Is used to distinguish between StateFrm and Equation vertices in the vertex map.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Formula<'a> {
    StateFrm(&'a StateFrm),
    Equation(usize),
}

impl fmt::Display for Formula<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Formula::StateFrm(statefrm) => write!(f, "{}", statefrm),
            Formula::Equation(i) => write!(f, "Equation({})", i),
        }
    }
}

/// Local struct to keep track of the translation state. The generic bound `E` is the
/// type of the edge labels.
///
/// Implements the translation from (s, Ψ) pairs to VPG vertices and edges.
/// However, to avoid the complication of merging sub-results we immediately
/// store the vertices and edges into mutable vectors. Furthermore, to avoid
/// stack overflows we use an explicit stack of pairs that must still be
/// translated. This means that when pushing we immediately assign a fresh index
/// to each (s, Ψ) pair (if it does not yet exist) and assign its actual values
/// when it is popped.
pub(crate) struct Translation<'a, L, E> {
    vertex_map: IndexedSet<(StateIndex, Formula<'a>)>,
    vertices: Vec<Option<(Player, Priority)>>,
    edges: Vec<(VertexIndex, E, VertexIndex)>,

    /// Temporary storage used to check for duplicated outgoing edges.
    seen_modality_targets: HashMap<VertexIndex, usize>,

    /// The stack of pairs that must still be translated, with their vertex indices.
    queue: Vec<(StateIndex, Formula<'a>, VertexIndex)>,

    /// The parsed labels of the LTS.
    parsed_labels: &'a Vec<MultiAction>,

    /// The labelled transition system being translated.
    lts: &'a L,

    /// A reference to the modal equation system being translated.
    equation_system: &'a ModalEquationSystem,

    /// Use to print progress information.
    progress: TimeProgress<usize>,
}

impl<'a, L: LTS, E> Translation<'a, L, E> {
    /// Creates a new translation instance.
    pub(crate) fn new(
        lts: &'a L,
        parsed_labels: &'a Vec<MultiAction>,
        equation_system: &'a ModalEquationSystem,
    ) -> Self {
        let progress: TimeProgress<usize> = TimeProgress::new(
            |num_of_vertices: usize| {
                info!("Translated {} vertices...", num_of_vertices);
            },
            1,
        );

        Self {
            vertex_map: IndexedSet::new(),
            vertices: Vec::new(),
            edges: Vec::new(),
            seen_modality_targets: HashMap::new(),
            queue: Vec::new(),
            lts,
            parsed_labels,
            equation_system,
            progress,
        }
    }

    /// Perform the translation for the given `initial_state` and `initial_equation_index`.
    ///
    /// The `labelling` function is used to compute the label of an edge. The
    /// argument is the transition corresponding to the modality, or None if
    /// there is no modality (e.g., for conjunctions). When several transitions
    /// result in the same edge, `combine_labelling` merges the label of the
    /// next transition into that of the existing edge.
    pub(crate) fn translate<F, C>(
        &mut self,
        initial_state: StateIndex,
        initial_equation_index: usize,
        labelling: F,
        combine_labelling: C,
    ) -> Result<(), MercError>
    where
        F: Fn(Option<Transition>) -> E,
        C: Fn(&mut E, E) -> Result<(), MercError>,
    {
        // We store (state, formula, N) into the queue, where N is the vertex number assigned to this pair. This means
        // that during the traversal we can assume this N to exist.
        self.queue = vec![(
            initial_state,
            Formula::Equation(initial_equation_index),
            VertexIndex::new(0),
        )];
        self.vertex_map
            .insert((initial_state, Formula::Equation(initial_equation_index)));
        self.vertices.push(None); // Placeholder for the initial vertex

        while let Some((s, formula, vertex_index)) = self.queue.pop() {
            debug!("Translating vertex {}: (s={}, formula={})", vertex_index, s, formula);
            self.progress.print(self.vertices.len());
            match formula {
                Formula::StateFrm(f) => {
                    self.translate_vertex(s, f, vertex_index, &labelling, &combine_labelling)?;
                }
                Formula::Equation(i) => {
                    self.translate_equation(s, i, vertex_index, &labelling);
                }
            }
        }

        Ok(())
    }

    /// Returns the collected vertices with placeholders removed.
    pub(crate) fn vertices(&self) -> Vec<(Player, Priority)> {
        debug_assert!(
            self.vertices.iter().all(|v| v.is_some()),
            "All vertices should be assigned before retrieving the vertices"
        );

        self.vertices
            .iter()
            .filter_map(|vertex| vertex.as_ref().copied())
            .collect()
    }

    /// Returns the collected edges as (from, label, to).
    pub(crate) fn edges(&self) -> &Vec<(VertexIndex, E, VertexIndex)> {
        &self.edges
    }

    /// Translate a single vertex (s, Ψ) into the variability parity game vertex
    /// and its outgoing edges.
    fn translate_vertex<F, C>(
        &mut self,
        s: StateIndex,
        formula: &'a StateFrm,
        vertex_index: VertexIndex,
        labelling: &F,
        combine_labelling: &C,
    ) -> Result<(), MercError>
    where
        F: Fn(Option<Transition>) -> E,
        C: Fn(&mut E, E) -> Result<(), MercError>,
    {
        match &formula.node {
            StateFrmKind::True => {
                // (s, true) → odd, 0
                self.set_vertex(vertex_index, Player::Odd, Priority::new(0));
            }
            StateFrmKind::False => {
                // (s, false) → even, 0
                self.set_vertex(vertex_index, Player::Even, Priority::new(0));
            }
            StateFrmKind::Binary { op, lhs, rhs } => {
                match op {
                    StateFrmOp::Conjunction => {
                        // (s, Ψ_1 ∧ Ψ_2) →_P odd, (s, Ψ_1) and (s, Ψ_2), 0
                        self.set_vertex(vertex_index, Player::Odd, Priority::new(0));
                        let s_psi_1 = self.queue_vertex(s, Formula::StateFrm(lhs));
                        let s_psi_2 = self.queue_vertex(s, Formula::StateFrm(rhs));

                        self.edges.push((vertex_index, labelling(None), s_psi_1));
                        self.edges.push((vertex_index, labelling(None), s_psi_2));
                    }
                    StateFrmOp::Disjunction => {
                        // (s, Ψ_1 ∨ Ψ_2) →_P even, (s, Ψ_1) and (s, Ψ_2), 0
                        self.set_vertex(vertex_index, Player::Even, Priority::new(0));
                        let s_psi_1 = self.queue_vertex(s, Formula::StateFrm(lhs));
                        let s_psi_2 = self.queue_vertex(s, Formula::StateFrm(rhs));

                        self.edges.push((vertex_index, labelling(None), s_psi_1));
                        self.edges.push((vertex_index, labelling(None), s_psi_2));
                    }
                    _ => {
                        unimplemented!("Cannot translate binary operator in {}", formula);
                    }
                }
            }
            StateFrmKind::Resolved(_name, _args, id) => {
                let (i, _equation) = self
                    .equation_system
                    .find_equation_by_id(*id)
                    .expect("Variable must correspond to an equation");

                self.set_vertex(vertex_index, Player::Odd, Priority::new(0)); // The priority and owner do not matter here
                let equation_vertex = self.queue_vertex(s, Formula::Equation(i));
                self.edges.push((vertex_index, labelling(None), equation_vertex));
            }
            StateFrmKind::Modality {
                operator,
                formula,
                expr,
            } => {
                self.translate_modality_vertex(
                    s,
                    *operator,
                    formula,
                    expr,
                    vertex_index,
                    labelling,
                    combine_labelling,
                )?;
            }
            _ => {
                unimplemented!("Cannot translate formula {}", formula);
            }
        }

        Ok(())
    }

    /// Translates a modality vertex `(s, [a]Ψ)` or `(s, <a>Ψ)` into the variability parity game vertex and its outgoing edges.
    ///
    /// # Details
    ///
    /// Applies the following transformations:
    ///
    /// > `(s, [a] Ψ)` → odd, `(s', Ψ)` for all s' with s -a-> s', 0
    /// > `(s, <a> Ψ)` → even, `(s', Ψ)` for all s' with s -a-> s', 0
    #[allow(clippy::too_many_arguments)]
    fn translate_modality_vertex<F, C>(
        &mut self,
        s: StateIndex,
        operator: ModalityOperator,
        formula: &'a RegFrm,
        expr: &'a StateFrm,
        vertex_index: VertexIndex,
        labelling: &F,
        combine_labelling: &C,
    ) -> Result<(), MercError>
    where
        F: Fn(Option<Transition>) -> E,
        C: Fn(&mut E, E) -> Result<(), MercError>,
    {
        let player = match operator {
            ModalityOperator::Box => Player::Odd,
            ModalityOperator::Diamond => Player::Even,
        };

        self.set_vertex(vertex_index, player, Priority::new(0));
        self.seen_modality_targets.clear();

        for transition in self.lts.outgoing_transitions(s) {
            let action = &self.parsed_labels[*transition.label];

            if match_regular_formula(formula, action) {
                let s_prime_psi = self.queue_vertex(transition.to, Formula::StateFrm(expr));
                let label = labelling(Some(transition));

                if let Some(edge_index) = self.seen_modality_targets.get(&s_prime_psi).copied() {
                    combine_labelling(&mut self.edges[edge_index].1, label)?;
                } else {
                    let edge_index = self.edges.len();
                    self.edges.push((vertex_index, label, s_prime_psi));
                    self.seen_modality_targets.insert(s_prime_psi, edge_index);
                }
            }
        }

        Ok(())
    }

    /// Applies the translation to the given (s, equation) vertex.
    fn translate_equation<F>(&mut self, s: StateIndex, equation_index: usize, vertex_index: VertexIndex, labelling: &F)
    where
        F: Fn(Option<Transition>) -> E,
    {
        let equation = self.equation_system.equation(equation_index);
        match equation.operator() {
            FixedPointOperator::Least => {
                // (s, μ X. Ψ) →_P odd, (s, Ψ[x := μ X. Ψ]), 2 * floor(AD(Ψ)/2) + 1. In Rust division is already floor.
                self.set_vertex(
                    vertex_index,
                    Player::Odd,
                    Priority::new(2 * (self.equation_system.alternation_depth(equation_index) / 2) + 1),
                );
                let s_psi = self.queue_vertex(s, Formula::StateFrm(equation.body()));
                self.edges.push((vertex_index, labelling(None), s_psi));
            }
            FixedPointOperator::Greatest => {
                // (s, ν X. Ψ) →_P even, (s, Ψ[x := ν X. Ψ]), 2 * floor(AD(Ψ)/2). In Rust division is already floor.
                self.set_vertex(
                    vertex_index,
                    Player::Even,
                    Priority::new(2 * (self.equation_system.alternation_depth(equation_index) / 2)),
                );
                let s_psi = self.queue_vertex(s, Formula::StateFrm(equation.body()));
                self.edges.push((vertex_index, labelling(None), s_psi));
            }
        }
    }

    /// Assigns a concrete vertex value exactly once.
    fn set_vertex(&mut self, vertex_index: VertexIndex, player: Player, priority: Priority) {
        debug_assert!(
            self.vertices[vertex_index].is_none(),
            "Vertex {vertex_index} was assigned more than once"
        );
        self.vertices[vertex_index] = Some((player, priority));
    }

    /// Queues a new pair to be translated, returning its vertex index.
    fn queue_vertex(&mut self, s: StateIndex, formula: Formula<'a>) -> VertexIndex {
        let (index, inserted) = self.vertex_map.insert((s, formula.clone()));
        let vertex_index = VertexIndex::new(*index);

        if inserted {
            // New vertex, assign placeholder values
            self.vertices.resize(*vertex_index + 1, None);
            self.queue.push((s, formula, vertex_index));
        }

        vertex_index
    }
}

/// Returns true iff the given action matches the regular formula, which must be a single step, see [is_single_step].
fn match_regular_formula(formula: &RegFrm, action: &MultiAction) -> bool {
    match &formula.node {
        RegFrmKind::Action(action_formula) => match_action_formula(action_formula, action),
        RegFrmKind::Choice { lhs, rhs } => match_regular_formula(lhs, action) || match_regular_formula(rhs, action),
        _ => {
            unreachable!("The regular formula {} should have been translated", formula);
        }
    }
}

/// Returns true iff the given action matches the action formula.
fn match_action_formula(formula: &ActFrm, action: &MultiAction) -> bool {
    match &formula.node {
        ActFrmKind::True => true,
        ActFrmKind::False => false,
        ActFrmKind::MultAct(expected_action) => match_multi_action(expected_action, action),
        ActFrmKind::Binary { op, lhs, rhs } => match op {
            ActFrmBinaryOp::Union => match_action_formula(lhs, action) || match_action_formula(rhs, action),
            ActFrmBinaryOp::Intersect => match_action_formula(lhs, action) && match_action_formula(rhs, action),
            _ => {
                unimplemented!("Cannot translate binary operator {}", formula);
            }
        },
        ActFrmKind::Negation(expr) => !match_action_formula(expr, action),
        _ => {
            unimplemented!("Cannot translate action formula {}", formula);
        }
    }
}

/// Returns true iff the two multi-actions denote the same multi-set of actions.
///
/// The order of actions within a multi-action is irrelevant, but the multiplicity of each action
/// must match exactly (e.g. `a | a | b` does not match `a | b | b`).
fn match_multi_action(expected: &MultiAction, actual: &MultiAction) -> bool {
    if expected.actions.len() != actual.actions.len() {
        return false;
    }

    // Compare as multisets without cloning the action data (notably the action
    // identifiers): sort references and compare element-wise.
    let mut expected_actions: Vec<_> = expected.actions.iter().collect();
    let mut actual_actions: Vec<_> = actual.actions.iter().collect();
    expected_actions.sort_unstable();
    actual_actions.sort_unstable();
    expected_actions == actual_actions
}

/// Random transition systems and formulas with nested regular formulas, and their evaluation by definition.
#[cfg(test)]
pub(crate) mod regular_oracle {
    use rand::Rng;
    use rand::RngExt;
    use rand::seq::IndexedRandom;

    use merc_syntax::ModalityOperator;
    use merc_syntax::RegFrm;
    use merc_syntax::RegFrmKind;
    use merc_syntax::StateFrmKind;
    use merc_syntax::UntypedStateFrmSpec;

    pub(crate) const NUM_OF_STATES: usize = 4;

    /// The set of pairs of states between which there is a path that matches a regular formula.
    type Relation = [[bool; NUM_OF_STATES]; NUM_OF_STATES];

    /// Transitions between the states `0..NUM_OF_STATES`, as (from, action, to).
    pub(crate) type Transitions = Vec<(usize, &'static str, usize)>;

    pub(crate) fn random_transitions<R: Rng>(rng: &mut R) -> Transitions {
        (0..rng.random_range(1..8))
            .map(|_| {
                (
                    rng.random_range(0..NUM_OF_STATES),
                    *["a", "b", "c"].choose(rng).expect("there are actions"),
                    rng.random_range(0..NUM_OF_STATES),
                )
            })
            .collect()
    }

    /// Returns the LTS in `.aut` format, where `label` gives the label of the ith transition.
    pub(crate) fn to_aut<F: Fn(usize) -> String>(transitions: &Transitions, label: F) -> String {
        let mut result = format!("des (0, {}, {NUM_OF_STATES})\n", transitions.len());
        for (i, (from, _, to)) in transitions.iter().enumerate() {
            result += &format!("({from}, \"{}\", {to})\n", label(i));
        }
        result
    }

    /// Modalities with random regular formulas, from the outermost to the innermost, and the formula `true` or
    /// `false` inside.
    pub(crate) struct Modalities {
        modalities: Vec<(ModalityOperator, RegFrm)>,
        inner: bool,
    }

    impl Modalities {
        pub(crate) fn random<R: Rng>(rng: &mut R) -> Self {
            Self {
                modalities: (0..rng.random_range(1..3))
                    .map(|_| {
                        let operator = if rng.random_bool(0.5) {
                            ModalityOperator::Box
                        } else {
                            ModalityOperator::Diamond
                        };
                        (operator, random_regular_formula(rng, 3))
                    })
                    .collect(),
                inner: rng.random_bool(0.5),
            }
        }

        pub(crate) fn to_spec(&self) -> UntypedStateFrmSpec {
            let mut spec = UntypedStateFrmSpec::parse(if self.inner { "true" } else { "false" }).unwrap();
            for (operator, formula) in self.modalities.iter().rev() {
                spec.formula = StateFrmKind::Modality {
                    operator: *operator,
                    formula: formula.clone(),
                    expr: Box::new(spec.formula),
                }
                .into();
            }
            spec
        }

        /// Returns true iff state 0 satisfies the formula.
        pub(crate) fn holds(&self, transitions: &Transitions) -> bool {
            let mut satisfied = [self.inner; NUM_OF_STATES];
            for (operator, formula) in self.modalities.iter().rev() {
                let related = relation(formula, transitions);
                satisfied = std::array::from_fn(|s| {
                    let mut successors = (0..NUM_OF_STATES).filter(|t| related[s][*t]);
                    match operator {
                        ModalityOperator::Box => successors.all(|t| satisfied[t]),
                        ModalityOperator::Diamond => successors.any(|t| satisfied[t]),
                    }
                });
            }
            satisfied[0]
        }
    }

    /// Generates the syntax tree instead of text, since the parser rejects some choices with brackets.
    fn random_regular_formula<R: Rng>(rng: &mut R, depth: usize) -> RegFrm {
        let case = if depth == 0 { 0 } else { rng.random_range(0..5) };
        if case == 0 {
            let action = ["a", "b", "c"].choose(rng).expect("there are actions");
            let spec = UntypedStateFrmSpec::parse(&format!("<{action}>true")).unwrap();
            let StateFrmKind::Modality { formula, .. } = &spec.formula.node else {
                unreachable!("The formula is a modality");
            };
            return formula.clone();
        }

        let lhs = Box::new(random_regular_formula(rng, depth - 1));
        match case {
            1 => RegFrmKind::Iteration(lhs),
            2 => RegFrmKind::Plus(lhs),
            3 => RegFrmKind::Sequence {
                lhs,
                rhs: Box::new(random_regular_formula(rng, depth - 1)),
            },
            _ => RegFrmKind::Choice {
                lhs,
                rhs: Box::new(random_regular_formula(rng, depth - 1)),
            },
        }
        .into()
    }

    fn relation(formula: &RegFrm, transitions: &Transitions) -> Relation {
        match &formula.node {
            RegFrmKind::Action(action) => {
                let action = action.to_string();
                let mut result = Relation::default();
                for (from, label, to) in transitions {
                    result[*from][*to] |= action == *label;
                }
                result
            }
            RegFrmKind::Sequence { lhs, rhs } => compose(&relation(lhs, transitions), &relation(rhs, transitions)),
            RegFrmKind::Choice { lhs, rhs } => union(&relation(lhs, transitions), &relation(rhs, transitions)),
            RegFrmKind::Plus(inner) => transitive_closure(relation(inner, transitions)),
            RegFrmKind::Iteration(inner) => {
                let identity = std::array::from_fn(|s| std::array::from_fn(|t| s == t));
                union(&identity, &transitive_closure(relation(inner, transitions)))
            }
        }
    }

    fn union(lhs: &Relation, rhs: &Relation) -> Relation {
        std::array::from_fn(|s| std::array::from_fn(|t| lhs[s][t] || rhs[s][t]))
    }

    fn compose(lhs: &Relation, rhs: &Relation) -> Relation {
        std::array::from_fn(|s| std::array::from_fn(|t| (0..NUM_OF_STATES).any(|u| lhs[s][u] && rhs[u][t])))
    }

    fn transitive_closure(step: Relation) -> Relation {
        // A shortest path between two states has at most `NUM_OF_STATES` steps.
        (0..NUM_OF_STATES).fold(step, |closure, _| union(&closure, &compose(&closure, &step)))
    }
}

#[cfg(test)]
mod tests {
    use merc_lts::read_aut;
    use merc_macros::merc_test;
    use merc_syntax::UntypedStateFrmSpec;
    use merc_utilities::random_test;

    use crate::PG;
    use crate::compute_reachable;
    use crate::solve_zielonka;
    use crate::translate;
    use crate::translate::regular_oracle::Modalities;
    use crate::translate::regular_oracle::random_transitions;
    use crate::translate::regular_oracle::to_aut;

    /// Player even wins the initial vertex iff the formula holds according to the semantics of regular formulas.
    #[test]
    #[cfg_attr(miri, ignore)] // Test is too slow under miri
    fn test_random_translate_regular_formulas() {
        random_test(200, |rng| {
            let transitions = random_transitions(rng);
            let formula = Modalities::random(rng);

            let aut = to_aut(&transitions, |i| transitions[i].1.to_string());
            let game = translate(&read_aut(aut.as_bytes()).unwrap(), formula.to_spec()).unwrap();

            let (solution, _) = solve_zielonka(&game, false);
            assert_eq!(
                solution[0][0],
                formula.holds(&transitions),
                "{} on\n{aut}",
                formula.to_spec()
            );
        });
    }

    #[merc_test]
    #[cfg_attr(miri, ignore)] // Oxidd does not work with miri
    fn test_translate_abp_infinitely_often_receive_d1() {
        let lts = read_aut(include_bytes!("../../../../examples/lts/abp.aut") as &[u8]).unwrap();
        let spec = UntypedStateFrmSpec::parse(include_str!(
            "../../../../examples/pbes/infinitely_often_receive_d1.mcf"
        ))
        .unwrap();

        // No `act` declarations: the formula's `r1(d1)` is a "simple action", the label as written
        // in `abp.aut` itself, with no data specification to check `d1` against.
        let pg = translate(&lts, spec).unwrap();

        assert!(pg.is_total(), "The translated parity game should be total");
        assert!(
            compute_reachable(&pg).1.iter().all(|v| v.is_some()),
            "All vertices should be reachable from the initial vertex"
        );
    }
}
