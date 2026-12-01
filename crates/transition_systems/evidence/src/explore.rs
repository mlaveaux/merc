//! Explicit instantiation of a PBES into a parity game, driven by [merc_explore::explore].

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::Hash;
use std::iter;
use std::ops::ControlFlow;
use std::rc::Rc;

use ahash::RandomState;
use merc_data::DataExpression;
use merc_data::DataVariable;
use merc_data::mark_occurrences;
use merc_enumerate::EnumerationPlans;
use merc_enumerate::Enumerator;
use merc_enumerate::EnumeratorFrame;
use merc_enumerate::FreshVariableGenerator;
use merc_enumerate::Outcome;
use merc_enumerate::SortEnumerability;
use merc_explore::ExplorationStrategy;
use merc_explore::LPS;
use merc_explore::StateEffect;
use merc_explore::Summand;
use merc_explore::explore;
use merc_pbes::FixpointSymbol;
use merc_pbes::Pbes;
use merc_pbes::PbesExpression;
use merc_pbes::PbesExpressionRef;
use merc_pbes::PbesKind;
use merc_pbes::PropositionalVariableInstantiation;
use merc_pbes::simplify_quantifiers_pbes;
use merc_pbes::split_and;
use merc_pbes::split_or;
use merc_sabre::InnermostRewriter;
use merc_sabre::RewriteEngine;
use merc_sabre::RewriteSpecification;
use merc_utilities::Boolean;
use merc_utilities::MercError;
use merc_utilities::Timing;
use merc_utilities::optimized_and;
use merc_utilities::optimized_conjunction;
use merc_utilities::optimized_disjunction;
use merc_utilities::optimized_implies;
use merc_utilities::optimized_not;
use merc_utilities::optimized_or;
use merc_vpg::ParityGame;
use merc_vpg::ParityGameBuilder;
use merc_vpg::Player;
use merc_vpg::Priority;
use merc_vpg::VertexIndex;

/// What a vertex of a parity game explored from a PBES stands for.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum PbesVertexLabel {
    /// A propositional variable instantiation `X(e)`, i.e. one BES equation.
    Instantiation(PropositionalVariableInstantiation),

    /// A nested and/or subformula that needs a vertex of its own, because a
    /// vertex has a single owner; an unranked vertex of mCRL2's structure graph.
    Subformula,

    /// The `true` or `false` sink; a vertex decorated `true` or `false` in
    /// mCRL2's structure graph.
    Sink(bool),
}

/// A parity game explored from a PBES, with a [PbesVertexLabel] for every vertex.
pub type PbesGame = ParityGame<Vec<PbesVertexLabel>>;

/// The owner, priority and label of a vertex, reported by [PbesExplorer] as its
/// [LPS::StateInfo].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PbesVertex {
    pub owner: Player,
    pub priority: Priority,
    pub label: PbesVertexLabel,
}

/// Transforms the instantiated right-hand side of an instantiation before it is
/// turned into vertices, see [PbesExplorer::new].
pub type RhsTransform<'a> = &'a dyn Fn(&PropositionalVariableInstantiation, PbesExpression) -> PbesExpression;

/// The priority of the `true` and `false` sinks, and of subformula vertices: a
/// cycle through a subformula vertex always passes an instantiation as well.
const SUBFORMULA_PRIORITY: usize = 0;

/// Assigns every vertex value an index, so that it can be stored in a state vector.
struct Interner<T> {
    values: Vec<T>,
    index_of: HashMap<T, usize>,
}

impl<T: Clone + Eq + Hash> Interner<T> {
    fn new() -> Self {
        Interner {
            values: Vec::new(),
            index_of: HashMap::new(),
        }
    }

    fn intern(&mut self, value: T) -> usize {
        if let Some(&index) = self.index_of.get(&value) {
            return index;
        }

        let index = self.values.len();
        self.values.push(value.clone());
        self.index_of.insert(value, index);
        index
    }

    fn get(&self, index: usize) -> &T {
        &self.values[index]
    }
}

/// Maps data variables to values in normal form.
type Substitution = HashMap<DataVariable, DataExpression, RandomState>;

/// An equation of the explored PBES.
struct Equation {
    name: String,
    parameters: Vec<DataVariable>,
    formula: PbesExpression,
    priority: Priority,
}

/// Instantiates a PBES into a parity game, as an [LPS] whose states are its
/// vertices: equation `i` instantiated with values `v` is the state
/// `[i, index(v₁), …, index(vₙ)]`, and the sinks and the subformula vertices
/// are tagged by a first value past the equation indices. A transition is an
/// edge of the game; the vertex information is the [PbesVertex] of
/// [LPS::state_info].
///
/// The right-hand side of an instantiation is instantiated with the innermost
/// rewriter, and its quantifiers are eliminated by enumerating the solutions of
/// their data guard: the data conjuncts of the body of an `exists`, or the
/// negated data disjuncts of the body of a `forall`. As in mCRL2, this only
/// terminates when the guard has finitely many solutions; a quantified variable
/// that the guard does not constrain, over a sort with infinitely many values, is
/// reported as an error.
///
/// Interned values are shared through `&self`, so the explorer is not `Sync`
/// and only supports sequential exploration.
pub struct PbesExplorer<'a> {
    equations: Vec<Equation>,
    index_of: HashMap<String, usize>,
    initial_state: Vec<usize>,
    rewrite_specification: RewriteSpecification,
    plans: Rc<EnumerationPlans>,
    transform: Option<RhsTransform<'a>>,
    values: RefCell<Interner<DataExpression>>,
    subformulas: RefCell<Interner<PbesExpression>>,
    summands: [PbesSummand; 1],
}

/// The per-thread context of a [PbesExplorer].
pub struct PbesContext {
    rewriter: InnermostRewriter<Enumerator>,
    /// Enumerates the solutions of the guards of PBES quantifiers, separately from the
    /// enumerator of the data quantifiers inside the rewriter.
    enumerator: Enumerator,
    frame: EnumeratorFrame,
    vertex: Option<PbesVertex>,
    successors: Vec<Vec<usize>>,
    error: Option<MercError>,
}

/// The single summand of a [PbesExplorer], which reports the successors that
/// [LPS::prepare] computed.
///
/// It reads the whole state, so the explorer must not be wrapped in a
/// [merc_explore::CacheLPS].
pub struct PbesSummand;

impl<'a> PbesExplorer<'a> {
    /// Creates the explorer for `pbes`. When `transform` is given, the
    /// instantiated right-hand side of every instantiation is passed through it
    /// before it is turned into vertices; at that point it is closed and has no
    /// quantifiers.
    ///
    /// The PBES must be normalised: no `!` or `=>` may remain at the PBES level
    /// after instantiation.
    pub fn new(pbes: &Pbes, transform: Option<RhsTransform<'a>>) -> Result<Self, MercError> {
        let pbes = &preprocess(pbes);
        let is_mu: Vec<bool> = pbes
            .equations
            .iter()
            .map(|equation| equation.symbol == FixpointSymbol::Mu)
            .collect();
        let priorities = compute_priorities(&is_mu);

        let equations: Vec<Equation> = pbes
            .equations
            .iter()
            .zip(priorities)
            .map(|(equation, priority)| Equation {
                name: equation.variable.name().value().to_string(),
                parameters: equation.variable.parameters().iter().collect(),
                formula: equation.formula.clone(),
                priority: Priority::new(priority),
            })
            .collect();
        let index_of = equations
            .iter()
            .enumerate()
            .map(|(index, equation)| (equation.name.clone(), index))
            .collect();

        let mut explorer = PbesExplorer {
            equations,
            index_of,
            initial_state: Vec::new(),
            rewrite_specification: RewriteSpecification::from_data_specification(&pbes.data_specification),
            plans: Rc::new(EnumerationPlans::build(&pbes.data_specification)),
            transform,
            values: RefCell::new(Interner::new()),
            subformulas: RefCell::new(Interner::new()),
            summands: [PbesSummand],
        };

        let mut context = explorer.create_context();
        let initial: PbesExpression = pbes.initial_state.clone().into();
        let initial = explorer.instantiate(&initial.copy(), &Substitution::default(), &mut context)?;
        explorer.initial_state = explorer.target(&initial)?;
        Ok(explorer)
    }

    /// The number of equations, which is also the tag of the `true` sink.
    fn true_sink(&self) -> usize {
        self.equations.len()
    }

    fn false_sink(&self) -> usize {
        self.equations.len() + 1
    }

    fn subformula(&self) -> usize {
        self.equations.len() + 2
    }

    /// Computes the vertex information and the successors of `state`.
    fn expand(&self, context: &mut PbesContext, state: &[usize]) -> Result<PbesVertex, MercError> {
        let tag = state[0];
        if tag < self.equations.len() {
            let equation = &self.equations[tag];
            let values = self.values.borrow();
            let arguments: Vec<DataExpression> = state[1..].iter().map(|&index| values.get(index).clone()).collect();
            drop(values);
            let instantiation = PropositionalVariableInstantiation::new(&equation.name, &arguments);

            let sigma: Substitution = equation.parameters.iter().cloned().zip(arguments).collect();
            let mut psi = self.instantiate(&equation.formula.copy(), &sigma, context)?;
            if let Some(transform) = self.transform {
                psi = transform(&instantiation, psi);
            }

            self.successors(&psi, context)?;
            let owner = if matches!(psi.kind(), PbesKind::And(..) | PbesKind::False) {
                Player::Odd
            } else {
                Player::Even
            };
            Ok(PbesVertex {
                owner,
                priority: equation.priority,
                label: PbesVertexLabel::Instantiation(instantiation),
            })
        } else if tag == self.true_sink() || tag == self.false_sink() {
            let value = tag == self.true_sink();
            context.successors.push(state.to_vec());
            Ok(PbesVertex {
                owner: if value { Player::Even } else { Player::Odd },
                priority: Priority::new(usize::from(!value)),
                label: PbesVertexLabel::Sink(value),
            })
        } else {
            debug_assert_eq!(tag, self.subformula(), "unexpected state tag {tag}");
            let expr = self.subformulas.borrow().get(state[1]).clone();
            self.successors(&expr, context)?;
            Ok(PbesVertex {
                owner: if matches!(expr.kind(), PbesKind::And(..)) {
                    Player::Odd
                } else {
                    Player::Even
                },
                priority: Priority::new(SUBFORMULA_PRIORITY),
                label: PbesVertexLabel::Subformula,
            })
        }
    }

    /// Stores the states of the operands of the instantiated right-hand side
    /// `psi` as the successors in `context`. Chains of the same operator are
    /// flattened, so only a change of operator introduces a subformula vertex.
    fn successors(&self, psi: &PbesExpression, context: &mut PbesContext) -> Result<(), MercError> {
        let operands = match psi.kind() {
            PbesKind::And(..) => split_and(&psi.copy()),
            PbesKind::Or(..) => split_or(&psi.copy()),
            _ => vec![psi.copy()],
        };
        for operand in operands {
            let target = self.target(&operand.protect())?;
            context.successors.push(target);
        }
        Ok(())
    }

    /// The state of the vertex that stands for the closed expression `expr`.
    fn target(&self, expr: &PbesExpression) -> Result<Vec<usize>, MercError> {
        match expr.kind() {
            PbesKind::True => Ok(vec![self.true_sink()]),
            PbesKind::False => Ok(vec![self.false_sink()]),
            PbesKind::Instantiation(instantiation) => {
                let name = instantiation.name();
                let &equation = self
                    .index_of
                    .get(name.value())
                    .ok_or_else(|| format!("The propositional variable {name} has no equation"))?;
                let mut values = self.values.borrow_mut();
                let mut state = vec![equation];
                state.extend(instantiation.arguments().iter().map(|argument| values.intern(argument)));
                if state.len() != self.equations[equation].parameters.len() + 1 {
                    return Err(
                        format!("The instantiation {expr} does not match the parameters of its equation").into(),
                    );
                }
                Ok(state)
            }
            PbesKind::And(..) | PbesKind::Or(..) => Ok(vec![
                self.subformula(),
                self.subformulas.borrow_mut().intern(expr.clone()),
            ]),
            PbesKind::Data(data) => Err(format!("The data expression {data} does not rewrite to true or false").into()),
            PbesKind::Not(_) | PbesKind::Imp(..) => Err(format!(
                "The expression {expr} is not normalised: negation and implication are not supported"
            )
            .into()),
            PbesKind::Forall(..) | PbesKind::Exists(..) => {
                unreachable!("instantiation eliminates every quantifier")
            }
        }
    }

    /// Replaces the free data variables of `expr` according to `sigma`, rewrites
    /// its data expressions to normal form, and eliminates its quantifiers.
    fn instantiate(
        &self,
        expr: &PbesExpressionRef<'_>,
        sigma: &Substitution,
        context: &mut PbesContext,
    ) -> Result<PbesExpression, MercError> {
        Ok(match expr.kind() {
            PbesKind::True => PbesExpression::true_constant(),
            PbesKind::False => PbesExpression::false_constant(),
            PbesKind::Data(data) => {
                let result = context.rewriter.rewrite_with(&data.protect(), sigma);
                if result.is_true() {
                    PbesExpression::true_constant()
                } else if result.is_false() {
                    PbesExpression::false_constant()
                } else {
                    return Err(
                        format!("The data expression {data} rewrites to {result}, which is not true or false").into(),
                    );
                }
            }
            PbesKind::Instantiation(instantiation) => {
                let arguments: Vec<DataExpression> = instantiation
                    .arguments()
                    .iter()
                    .map(|argument| context.rewriter.rewrite_with(&argument, sigma))
                    .collect();
                PropositionalVariableInstantiation::new(instantiation.name().value(), &arguments).into()
            }
            PbesKind::Not(body) => optimized_not(self.instantiate(&body, sigma, context)?),
            PbesKind::Imp(lhs, rhs) => optimized_implies(
                self.instantiate(&lhs, sigma, context)?,
                self.instantiate(&rhs, sigma, context)?,
            ),
            PbesKind::And(..) => {
                let mut result = PbesExpression::true_constant();
                for operand in split_and(expr) {
                    let operand = self.instantiate(&operand, sigma, context)?;
                    if operand.is_false() {
                        return Ok(operand);
                    }
                    result = optimized_and(result, operand);
                }
                result
            }
            PbesKind::Or(..) => {
                let mut result = PbesExpression::false_constant();
                for operand in split_or(expr) {
                    let operand = self.instantiate(&operand, sigma, context)?;
                    if operand.is_true() {
                        return Ok(operand);
                    }
                    result = optimized_or(result, operand);
                }
                result
            }
            PbesKind::Exists(variables, body) => {
                self.instantiate_quantifier(true, &variables.to_vec(), &body, sigma, context)?
            }
            PbesKind::Forall(variables, body) => {
                self.instantiate_quantifier(false, &variables.to_vec(), &body, sigma, context)?
            }
        })
    }

    /// Eliminates `exists variables . body` (or `forall` when `is_exists` is false) by
    /// enumerating the solutions of its data guard, and instantiating the rest of the body
    /// for each of them.
    fn instantiate_quantifier(
        &self,
        is_exists: bool,
        variables: &[DataVariable],
        body: &PbesExpressionRef<'_>,
        sigma: &Substitution,
        context: &mut PbesContext,
    ) -> Result<PbesExpression, MercError> {
        // The quantified variables shadow those of `sigma`.
        let mut sigma = sigma.clone();
        for variable in variables {
            sigma.remove(variable);
        }

        // Split the body into the data guard and the rest: `exists v . guard && rest`, and
        // `forall v . !guard || rest`.
        let operands = if is_exists { split_and(body) } else { split_or(body) };
        let mut data = Vec::new();
        let mut rest = Vec::new();
        for operand in operands {
            match operand.kind() {
                PbesKind::Data(expr) => data.push(expr.protect()),
                PbesKind::True => data.push(DataExpression::bool_literal(true)),
                PbesKind::False => data.push(DataExpression::bool_literal(false)),
                _ => rest.push(operand.protect()),
            }
        }
        let (guard, rest) = if is_exists {
            (optimized_conjunction(data), optimized_conjunction(rest))
        } else {
            (optimized_not(optimized_disjunction(data)), optimized_disjunction(rest))
        };

        let guard = context.rewriter.rewrite_with(&guard, &sigma);
        if guard.is_false() {
            // No value satisfies the guard.
            return Ok(if is_exists {
                PbesExpression::false_constant()
            } else {
                PbesExpression::true_constant()
            });
        }

        // A variable that the guard does not constrain takes every value of its sort, so it can
        // only be enumerated when that sort is finite.
        let mut constrained = vec![false; variables.len()];
        mark_occurrences(&guard, variables, &mut constrained);
        for (variable, _) in variables
            .iter()
            .zip(&constrained)
            .filter(|(_, constrained)| !**constrained)
        {
            let plan = self.plans.get(&variable.sort());
            let finite =
                plan.is_some_and(|plan| matches!(self.plans.plan(plan).enumerability(), SortEnumerability::Finite));
            if !finite {
                return Err(format!(
                    "Cannot eliminate the quantifier over {variable}: its sort is not finite, and the data guard of the quantifier does not constrain it"
                )
                .into());
            }
        }

        let mut solutions: Vec<Vec<DataExpression>> = Vec::new();
        let outcome = context.enumerator.enumerate_normalized(
            &mut context.frame,
            &mut context.rewriter,
            variables,
            guard,
            |_, solution| {
                solutions.push(solution.values().to_vec());
                ControlFlow::<()>::Continue(())
            },
        );
        match outcome {
            Outcome::Exhausted => {}
            Outcome::Stopped(()) => unreachable!("the consumer never stops the enumeration"),
            Outcome::LimitReached => unreachable!("enumerate is never bounded by limits"),
            Outcome::Undecided(expr) => {
                return Err(format!("The guard of a quantifier rewrites to {expr}, which is not true or false").into());
            }
            Outcome::NotEnumerable(variable, reason) => {
                return Err(format!("Cannot enumerate the values of {variable}: {reason:?}").into());
            }
        }

        // `exists` is the disjunction over the solutions, `forall` the conjunction.
        let mut result = if is_exists {
            PbesExpression::false_constant()
        } else {
            PbesExpression::true_constant()
        };
        for values in solutions {
            let mut sigma = sigma.clone();
            sigma.extend(variables.iter().cloned().zip(values));
            let instance = self.instantiate(&rest.copy(), &sigma, context)?;
            result = if is_exists {
                optimized_or(result, instance)
            } else {
                optimized_and(result, instance)
            };
            // A true disjunct decides `exists`, a false conjunct decides `forall`.
            if (is_exists && result.is_true()) || (!is_exists && result.is_false()) {
                break;
            }
        }
        Ok(result)
    }
}

/// Prepares `pbes` for instantiation, as mCRL2's `pbesinst_lazy::preprocess` does: the quantifiers
/// of every equation are simplified with [simplify_quantifiers_pbes], which removes unused
/// quantified variables and moves the operands that do not use them out of the quantifiers. This
/// keeps every enumeration in [PbesExplorer::instantiate_quantifier] to the variables that it
/// needs; without it an unused variable over an infinite sort is rejected.
///
/// Unlike mCRL2, global variables are not instantiated, and the one-point rule and the ordering of
/// quantified variables are not applied.
fn preprocess(pbes: &Pbes) -> Pbes {
    simplify_quantifiers_pbes(pbes)
}

impl LPS for PbesExplorer<'_> {
    type Value = usize;
    type Label = ();
    type StateInfo = PbesVertex;
    // A PBES has no notion of an action.
    const HAS_LABELS: bool = false;
    type Summand = PbesSummand;

    fn initial_state(&self) -> Vec<usize> {
        self.initial_state.clone()
    }

    fn summands(&self) -> &[PbesSummand] {
        &self.summands
    }

    fn create_context(&self) -> PbesContext {
        let used = || {
            self.equations
                .iter()
                .flat_map(|equation| equation.parameters.iter().map(|parameter| parameter.name().to_string()))
        };
        PbesContext {
            rewriter: InnermostRewriter::with_enumerator(
                &self.rewrite_specification,
                Enumerator::new(self.plans.clone(), FreshVariableGenerator::new("@d", used())),
            ),
            enumerator: Enumerator::new(self.plans.clone(), FreshVariableGenerator::new("@p", used())),
            frame: EnumeratorFrame::default(),
            vertex: None,
            successors: Vec::new(),
            error: None,
        }
    }

    fn prepare<'a>(&'a self, context: &mut PbesContext, state: &'a [usize]) -> impl Iterator<Item = usize> + 'a {
        context.successors.clear();
        match self.expand(context, state) {
            Ok(vertex) => context.vertex = Some(vertex),
            Err(error) => {
                // Reported by the summand, since `prepare` cannot fail.
                context.error = Some(error);
                context.vertex = Some(PbesVertex {
                    owner: Player::Even,
                    priority: Priority::new(SUBFORMULA_PRIORITY),
                    label: PbesVertexLabel::Subformula,
                });
            }
        }
        iter::once(0)
    }

    fn state_info(&self, _state: &[usize], context: &PbesContext) -> PbesVertex {
        context
            .vertex
            .clone()
            .expect("prepare must be called before state_info")
    }
}

impl Summand for PbesSummand {
    type Value = usize;
    type Label = ();
    type Context = PbesContext;

    fn enumerate<F>(&self, context: &mut PbesContext, _state: &[usize], mut report: F) -> Result<(), MercError>
    where
        F: FnMut(&(), &[usize]) -> Result<(), MercError>,
    {
        if let Some(error) = context.error.take() {
            return Err(error);
        }

        for successor in &context.successors {
            report(&(), successor)?;
        }
        Ok(())
    }

    fn read_positions(&self) -> &[usize] {
        &[]
    }

    fn effect(&self) -> StateEffect<'_> {
        StateEffect::Opaque
    }
}

/// Assigns every equation a priority from its alternation depth, so that the
/// first equation has the highest priority, a `nu` equation an even and a `mu`
/// equation an odd one, as in `merc-pbes` and mCRL2.
fn compute_priorities(is_mu: &[bool]) -> Vec<usize> {
    let mut depths = Vec::with_capacity(is_mu.len());
    let mut depth: usize = 0;
    for (index, &mu) in is_mu.iter().enumerate() {
        if index > 0 && mu != is_mu[index - 1] {
            depth += 1;
        }
        depths.push(depth);
    }

    // The outermost equation gets the highest priority, shifted by one if its parity does not
    // match its fixpoint symbol.
    let shift = usize::from(is_mu.first().is_some_and(|&mu| mu == depth.is_multiple_of(2)));
    depths.iter().map(|&depth_of| depth - depth_of + shift).collect()
}

/// Instantiates `pbes` into a parity game, see [PbesExplorer]. The initial
/// vertex is the initial instantiation, and `transform` is passed to
/// [PbesExplorer::new].
pub fn explore_pbes(
    pbes: &Pbes,
    transform: Option<RhsTransform<'_>>,
    strategy: ExplorationStrategy,
    timing: &Timing,
) -> Result<PbesGame, MercError> {
    struct Builder {
        game: ParityGameBuilder,
        labels: Vec<Option<PbesVertexLabel>>,
    }

    let explorer = PbesExplorer::new(pbes, transform)?;
    let mut builder = Builder {
        game: ParityGameBuilder::new(VertexIndex::new(0)),
        labels: Vec::new(),
    };
    let initial = explore(
        &explorer,
        strategy,
        timing,
        &mut builder,
        |builder, state, vertex| {
            // States are reported in exploration order, which for depth-first exploration is not
            // the order in which indices were assigned.
            let index = state.value();
            if builder.labels.len() <= index {
                builder.labels.resize(index + 1, None);
            }
            builder.labels[index] = Some(vertex.label.clone());
            builder
                .game
                .add_vertex(VertexIndex::new(index), vertex.owner, vertex.priority);
            Ok(())
        },
        |builder, from, _label, to| {
            builder
                .game
                .add_edge(VertexIndex::new(from.value()), VertexIndex::new(to.value()));
            Ok(())
        },
    )?;
    debug_assert_eq!(initial.value(), 0, "the initial state is the first one discovered");

    let labels = builder
        .labels
        .into_iter()
        .map(|label| label.expect("every discovered state is explored"))
        .collect();
    Ok(builder.game.finish(true, true).with_vertex_labels(labels))
}

#[cfg(test)]
mod tests {
    use super::compute_priorities;

    #[test]
    fn test_compute_priorities() {
        // nu X; mu Y; mu Z; nu W
        assert_eq!(compute_priorities(&[false, true, true, false]), [2, 1, 1, 0]);
        // mu X; nu Y
        assert_eq!(compute_priorities(&[true, false]), [1, 0]);
        // mu X
        assert_eq!(compute_priorities(&[true]), [1]);
        assert!(compute_priorities(&[]).is_empty());
    }
}
