use std::cell::Cell;
use std::collections::HashMap;
use std::collections::HashSet;
use std::iter;
use std::ops::ControlFlow;
use std::sync::Arc;

use ahash::AHashSet;
use log::info;
use merc_aterm::ATermRef;
use merc_aterm::ATermString;
use merc_aterm::ConcurrentTermSet;
use merc_aterm::ConcurrentTermSetWriter;
use merc_aterm::ProtectedSend;
use merc_aterm::Term;
use merc_data::DataExpression;
use merc_data::DataExpressionRef;
use merc_data::DataVariable;
use merc_data::DataVariableRef;
use merc_data::collect_variables;
use merc_enumerate::Outcome;
use merc_explore::ExplorationStrategy;
use merc_explore::LPS;
use merc_explore::StateEffect;
use merc_explore::Summand;
use merc_explore::configure_rayon_thread_pool;
use merc_explore::explore;
use merc_explore::explore_parallel;
use merc_io::TimeProgress;
use merc_rewriter::DataRewriterContext;
use merc_rewriter::InnerDataRewriter;
use merc_sabre::InnerRewriter;
use merc_sabre::utilities::RewriteSubstitution;
use merc_sabre::utilities::VecSubstitution;
use merc_syntax::Quantifier;
use merc_utilities::Boolean;
use merc_utilities::MercError;
use merc_utilities::ShardedCounter;
use merc_utilities::TermTraverse;
use merc_utilities::Timing;
use merc_utilities::optimized_and;
use merc_utilities::optimized_conjunction;
use merc_utilities::optimized_disjunction;
use merc_utilities::optimized_implies;
use merc_utilities::optimized_not;
use merc_utilities::optimized_or;
use merc_vpg::PG;
use merc_vpg::ParityGame;
use merc_vpg::ParityGameBuilder;
use merc_vpg::Player;
use merc_vpg::Priority;
use merc_vpg::VertexIndex;

use crate::FixpointSymbol;
use crate::Pbes;
use crate::PbesConnective;
use crate::PbesEquation;
use crate::PbesExpression;
use crate::PbesExpressionRef;
use crate::PbesFold;
use crate::PbesKind;
use crate::PbesTransformation;
use crate::PropositionalVariableInstantiation;
use crate::TransformedPbes;
use crate::fold_pbes_expr;
use crate::split_and;
use crate::split_or;

/// What a vertex of a parity game explored from a PBES stands for.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum PbesVertexLabel {
    /// A propositional variable instantiation `X(e)`, i.e. one BES equation.
    Instantiation(PropositionalVariableInstantiation),

    /// A nested and/or subformula that needs a vertex of its own, because a
    /// vertex has a single owner.
    Subformula,

    /// The `true` or `false` sink.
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

impl PbesVertex {
    /// The vertex of `instantiation`, whose equation has the given priority and whose instantiated
    /// right-hand side is `psi`.
    fn instantiation(
        instantiation: PropositionalVariableInstantiation,
        psi: &PbesExpression,
        priority: Priority,
    ) -> Self {
        PbesVertex {
            owner: owner(psi),
            priority,
            label: PbesVertexLabel::Instantiation(instantiation),
        }
    }

    /// The vertex of the subformula `psi`, where `priority` is the lowest priority of an equation.
    ///
    /// Every cycle through a subformula vertex passes an instantiation, since the operands of a
    /// subformula are strict subterms of it. So this priority is never the only highest one on a
    /// cycle, and does not influence the winner.
    fn subformula(psi: &PbesExpression, priority: Priority) -> Self {
        PbesVertex {
            owner: owner(psi),
            priority,
            label: PbesVertexLabel::Subformula,
        }
    }

    /// The vertex of the constant `value`, whose only edge is a self-loop.
    fn sink(value: bool) -> Self {
        PbesVertex {
            owner: if value { Player::Even } else { Player::Odd },
            priority: Priority::new(usize::from(!value)),
            label: PbesVertexLabel::Sink(value),
        }
    }
}

/// The player that chooses between the operands of `psi`: odd for a conjunction, and even for a
/// disjunction. There is no choice for other expressions.
fn owner(psi: &PbesExpression) -> Player {
    if matches!(psi.kind(), PbesKind::And(..)) {
        Player::Odd
    } else {
        Player::Even
    }
}

/// Transforms the instantiated right-hand side of an instantiation before it is
/// turned into vertices, see [PbesExplorer::new]. The threads of a parallel exploration share it.
pub type RhsTransform<'a> = &'a (dyn Fn(&PropositionalVariableInstantiation, PbesExpression) -> PbesExpression + Sync);

/// The values of the variables that are in scope while a right-hand side is instantiated. A later
/// binding shadows the earlier ones of the same variable.
///
/// A variable that is bound to itself is free. Every other value is closed and in normal form.
#[derive(Default)]
struct Environment {
    bindings: Vec<(DataVariable, DataExpression)>,
}

impl Environment {
    /// Adds a binding for every variable.
    fn bind<'a, V, E>(&mut self, variables: V, values: E)
    where
        V: IntoIterator<Item = &'a DataVariable>,
        E: IntoIterator<Item = DataExpression>,
    {
        self.bindings.extend(variables.into_iter().cloned().zip(values));
    }

    /// Adds bindings that make the variables free.
    fn bind_free(&mut self, variables: &[DataVariable]) {
        self.bind(variables, variables.iter().cloned().map(DataExpression::from));
    }
}

impl RewriteSubstitution for Environment {
    fn is_empty(&self) -> bool {
        self.bindings.is_empty()
    }

    fn get<'a>(&'a self, variable: &DataVariableRef<'_>) -> Option<DataExpressionRef<'a>> {
        self.bindings
            .iter()
            .rev()
            .find(|(bound, _)| bound.copy() == *variable)
            .map(|(_, value)| value.copy())
    }

    fn for_each_binding(&self, f: &mut dyn FnMut(&DataVariableRef<'_>, &DataExpressionRef<'_>)) {
        for (variable, value) in &self.bindings {
            f(&variable.copy(), &value.copy());
        }
    }
}

/// The index of a [Rhs] in [RightHandSides].
type RhsIndex = usize;

/// A node of a right-hand side in the form in which it is instantiated. Nested conjunctions and
/// disjunctions are a single [Rhs::Chain], and the data guard of every quantifier is separated from
/// the rest.
enum Rhs {
    Data(DataExpression),
    /// The name of the propositional variable and the arguments.
    Instantiation(ATermString, Vec<DataExpression>),
    Not(RhsIndex),
    Imp(RhsIndex, RhsIndex),
    Chain(PbesConnective, Vec<RhsIndex>),
    /// `exists variables . guard && rest`, or `forall variables . !guard || rest`.
    Quantifier {
        quantifier: Quantifier,
        variables: Vec<DataVariable>,
        guard: DataExpression,
        rest: RhsIndex,
    },
}

/// The nodes of the right-hand sides of all equations. They refer to each other by index, since the
/// threads of an exploration share them and a reference counted one is not [Sync], as a [DataExpression] is not [Send].
#[derive(Default)]
struct RightHandSides {
    nodes: Vec<Rhs>,
}

impl RightHandSides {
    /// Compiles `formula`. The result has the sharing of `formula`, through `cache`, which can be
    /// used for several formulas.
    fn compile(&mut self, formula: &PbesExpression, cache: &mut HashMap<PbesExpression, RhsIndex>) -> RhsIndex {
        fold_pbes_expr(&formula.copy(), cache, |_, node| {
            let rhs = match node {
                PbesFold::True => Rhs::Data(DataExpression::bool_literal(true)),
                PbesFold::False => Rhs::Data(DataExpression::bool_literal(false)),
                PbesFold::Data(data) => Rhs::Data(data.protect()),
                PbesFold::Instantiation(instantiation) => Rhs::Instantiation(
                    instantiation.name().protect(),
                    instantiation.arguments().iter().collect(),
                ),
                PbesFold::Not(body) => Rhs::Not(body),
                PbesFold::Imp(lhs, rhs) => Rhs::Imp(lhs, rhs),
                PbesFold::And(lhs, rhs) => self.chain(PbesConnective::And, lhs, rhs),
                PbesFold::Or(lhs, rhs) => self.chain(PbesConnective::Or, lhs, rhs),
                PbesFold::Exists(variables, body) => self.quantifier(Quantifier::Exists, variables.to_vec(), body),
                PbesFold::Forall(variables, body) => self.quantifier(Quantifier::Forall, variables.to_vec(), body),
            };
            self.add(rhs)
        })
    }

    fn add(&mut self, rhs: Rhs) -> RhsIndex {
        self.nodes.push(rhs);
        self.nodes.len() - 1
    }

    /// The operands of the chain of `connective` at `index`, which is `index` for other shapes.
    fn operands(&self, index: RhsIndex, connective: PbesConnective) -> Vec<RhsIndex> {
        match &self.nodes[index] {
            Rhs::Chain(own, operands) if *own == connective => operands.clone(),
            _ => vec![index],
        }
    }

    /// Combines the chains of `lhs` and `rhs`, keeping the first occurrence of a shared operand.
    fn chain(&self, connective: PbesConnective, lhs: RhsIndex, rhs: RhsIndex) -> Rhs {
        let mut seen = HashSet::new();
        let mut operands = self.operands(lhs, connective);
        operands.extend(self.operands(rhs, connective));
        operands.retain(|operand| seen.insert(*operand));
        Rhs::Chain(connective, operands)
    }

    /// Separates the data operands of `body` from the others.
    fn quantifier(&mut self, quantifier: Quantifier, variables: Vec<DataVariable>, body: RhsIndex) -> Rhs {
        let connective = match quantifier {
            Quantifier::Exists => PbesConnective::And,
            Quantifier::Forall => PbesConnective::Or,
        };
        let mut data = Vec::new();
        let mut rest = Vec::new();
        for operand in self.operands(body, connective) {
            match &self.nodes[operand] {
                Rhs::Data(expression) => data.push(expression.clone()),
                _ => rest.push(operand),
            }
        }
        Rhs::Quantifier {
            quantifier,
            variables,
            guard: match quantifier {
                Quantifier::Exists => optimized_conjunction(data),
                Quantifier::Forall => optimized_not(optimized_disjunction(data)),
            },
            rest: self.add(Rhs::Chain(connective, rest)),
        }
    }
}

/// Instantiates a PBES into a parity game, as an [LPS] whose states are its vertices and whose
/// transitions are its edges. [LPS::state_info] gives the [PbesVertex] of a state.
///
/// The first value of a state is the index of the [PbesSummand] that expands it, which is the index
/// of the equation for an instantiation. The other values depend on the kind of vertex:
///
/// | Vertex | State |
/// |---|---|
/// | `X(v₁, …, vₙ)` | `[equation of X, index of v₁, …, index of vₙ]` |
/// | `true` or `false` | `[summand]` |
/// | nested `&&` or `\|\|` | `[summand, index of the subformula]` |
///
/// The right-hand side of an instantiation is instantiated with the given rewriter, and its
/// quantifiers are eliminated by enumerating the solutions of their data guard: the data conjuncts
/// of the body of an `exists`, or the negated data disjuncts of the body of a `forall`. The
/// variables are enumerated in the order in which the quantifier lists them.
///
/// The explorer first prepares its input, see [TransformedPbes::new], and
/// [PbesExplorer::transformed] gives the result.
///
/// # Preconditions
///
/// - The preconditions of [TransformedPbes::new].
/// - Every guard that is reached has finitely many solutions; otherwise the exploration does not
///   terminate. For example, the guard `n < m && m < 3` restricts both variables, but not when
///   they are bound by nested quantifiers, until [quantifiers_inside](crate::quantifiers_inside)
///   merges these.
///
/// The other requirements are checked by [PbesExplorer::new].
///
/// The explorer is [Sync], so it supports parallel exploration. The threads share its rewriter and the
/// tables of values and subformulas, and each has a [PbesContext] of its own.
pub struct PbesExplorer<'a> {
    transformed: TransformedPbes,
    /// The equations in order, followed by [SummandKind::Sink] for `true` and for `false`, and
    /// [SummandKind::Subformula].
    summands: Vec<PbesSummand>,
    right_hand_sides: RightHandSides,
    initial_state: Vec<usize>,
    rewriter: &'a InnerDataRewriter,
    transform: Option<RhsTransform<'a>>,
    /// The equations by the name of their propositional variable.
    equations: Arc<HashMap<String, EquationSignature>>,
    /// The values of the parameters, in normal form.
    values: ConcurrentTermSet,
    subformulas: ConcurrentTermSet,
    /// The lowest priority of an equation.
    lowest_priority: Priority,
}

/// What an instantiation needs to know about the equation of its propositional variable.
struct EquationSignature {
    index: usize,
    num_parameters: usize,
}

/// Translates closed expressions to the states of a [PbesExplorer], on one thread.
struct StateWriter {
    equations: Arc<HashMap<String, EquationSignature>>,
    values: ConcurrentTermSetWriter,
    subformulas: ConcurrentTermSetWriter,
}

impl StateWriter {
    /// Writes the state of the vertex for the closed expression `expr`, which is the instantiated
    /// right-hand side of an equation or an operand of it, to `state`.
    fn write(&mut self, expr: &PbesExpressionRef<'_>, state: &mut Vec<usize>) -> Result<(), MercError> {
        state.clear();
        match expr.kind() {
            PbesKind::True => state.push(self.equations.len()),
            PbesKind::False => state.push(self.equations.len() + 1),
            PbesKind::And(..) | PbesKind::Or(..) => {
                state.extend([self.equations.len() + 2, self.subformulas.insert(expr)]);
            }
            PbesKind::Instantiation(instantiation) => {
                let name = instantiation.name();
                let equation = self
                    .equations
                    .get(name.value())
                    .ok_or_else(|| format!("The propositional variable {name} has no equation"))?;
                state.push(equation.index);
                state.extend(instantiation.arguments().iter().map(|value| self.values.insert(&value)));
                if state.len() != equation.num_parameters + 1 {
                    return Err(
                        format!("The instantiation {expr} does not match the parameters of its equation").into(),
                    );
                }
            }
            PbesKind::Data(_) | PbesKind::Not(_) | PbesKind::Imp(..) | PbesKind::Forall(..) | PbesKind::Exists(..) => {
                return Err(format!("The expression {expr} is not an instantiated right-hand side").into());
            }
        }
        Ok(())
    }
}

/// The per-thread context of a [PbesExplorer].
pub struct PbesContext {
    /// The context of the rewriter of the explorer.
    rewriter: DataRewriterContext,
    /// The variables in scope of the right-hand side that is instantiated.
    environment: Environment,
    /// What [LPS::prepare] computed for the current state: its vertex, and the expression whose
    /// operands are its successors.
    prepared: Option<Result<(PbesVertex, PbesExpression), MercError>>,
    /// The translation of expressions to states.
    states: StateWriter,
    /// The buffer in which a successor is reported.
    successor: Vec<usize>,
}

/// A summand of a [PbesExplorer]: there is one for every equation and every other kind of vertex, and
/// exactly one applies to every state.
///
/// A summand reads the whole state, so the explorer must not be wrapped in a
/// [merc_explore::CacheLPS].
pub struct PbesSummand {
    kind: SummandKind,
}

/// The vertices that a [PbesSummand] expands.
enum SummandKind {
    /// The instantiations of an equation.
    Equation(Equation),
    /// The vertex of a constant.
    Sink(bool),
    /// The nested conjunctions and disjunctions.
    Subformula,
}

/// An equation of the explored PBES.
struct Equation {
    name: ATermString,
    parameters: Vec<DataVariable>,
    /// The values of the variables of [TransformedPbes::sigma] that occur in the right-hand side.
    constants: VecSubstitution,
    rhs: RhsIndex,
    priority: Priority,
}

impl<'a> PbesExplorer<'a> {
    /// Creates the explorer for `pbes`, to which the `transformations` are applied first, see
    /// [TransformedPbes::new] for the requirements on `pbes` and `rewriter`. The `rewriter`
    /// evaluates the data expressions, also during the exploration. When `transform` is given, the
    /// instantiated right-hand side of every instantiation is passed through it before it is turned
    /// into vertices; at that point it is closed and has no quantifiers.
    ///
    /// # Errors
    ///
    /// Fails when:
    ///
    /// - [TransformedPbes::new] fails, for example because `pbes` has global variables;
    /// - an instantiation occurs under a `!` or on the left of a `=>`, even if the solution is
    ///   well defined since it occurs under an even number of them.
    pub fn new(
        pbes: &Pbes,
        rewriter: &'a InnerDataRewriter,
        transformations: &[PbesTransformation],
        transform: Option<RhsTransform<'a>>,
    ) -> Result<Self, MercError> {
        check_normalised(pbes)?;
        let transformed = TransformedPbes::new(pbes, rewriter, transformations)?;
        let pbes = transformed.pbes();

        let mut cache = HashMap::new();
        let priorities = compute_priorities(&pbes.equations);
        let lowest_priority = Priority::new(priorities.iter().copied().min().unwrap_or(0));
        let equations = pbes
            .equations
            .iter()
            .enumerate()
            .map(|(index, equation)| {
                let signature = EquationSignature {
                    index,
                    num_parameters: equation.variable.parameters().iter().count(),
                };
                (equation.variable.name().value().to_string(), signature)
            })
            .collect();
        let mut right_hand_sides = RightHandSides::default();
        let summands = pbes
            .equations
            .iter()
            .zip(priorities)
            .map(|(equation, priority)| {
                SummandKind::Equation(Equation {
                    name: equation.variable.name().protect(),
                    parameters: equation.variable.parameters().iter().collect(),
                    constants: occurring_constants(&equation.formula, transformed.sigma()),
                    rhs: right_hand_sides.compile(&equation.formula, &mut cache),
                    priority: Priority::new(priority),
                })
            })
            .chain([
                SummandKind::Sink(true),
                SummandKind::Sink(false),
                SummandKind::Subformula,
            ])
            .map(|kind| PbesSummand { kind })
            .collect();

        let mut context = rewriter.create_context();
        let arguments: Vec<DataExpression> = pbes
            .initial_state
            .arguments()
            .iter()
            .map(|argument| rewriter.rewrite(&mut context, &argument))
            .collect();
        let initial = PropositionalVariableInstantiation::new(pbes.initial_state.name().value(), &arguments);

        let mut result = PbesExplorer {
            transformed,
            summands,
            right_hand_sides,
            initial_state: Vec::new(),
            rewriter,
            transform,
            equations: Arc::new(equations),
            values: ConcurrentTermSet::new(),
            subformulas: ConcurrentTermSet::new(),
            lowest_priority,
        };
        let mut initial_state = Vec::new();
        result
            .state_writer()
            .write(&PbesExpression::from(initial).copy(), &mut initial_state)?;
        result.initial_state = initial_state;
        Ok(result)
    }

    /// Returns the translation of expressions to states for the current thread.
    fn state_writer(&self) -> StateWriter {
        StateWriter {
            equations: self.equations.clone(),
            values: self.values.writer(),
            subformulas: self.subformulas.writer(),
        }
    }

    /// The PBES that is explored, with the values of its constants.
    pub fn transformed(&self) -> &TransformedPbes {
        &self.transformed
    }

    /// Computes the vertex of `state`, and the expression whose operands are its successors.
    fn expand(&self, context: &mut PbesContext, state: &[usize]) -> Result<(PbesVertex, PbesExpression), MercError> {
        match &self.summands[state[0]].kind {
            SummandKind::Equation(equation) => {
                let arguments: Vec<DataExpression> = {
                    let values = self.values.read();
                    state[1..]
                        .iter()
                        .map(|&index| {
                            let value = values.get_by_index(index).expect("a state has indices of values");
                            value.protect().into()
                        })
                        .collect()
                };
                let instantiation = PropositionalVariableInstantiation::with_name(&equation.name, &arguments);

                context.environment.bindings.clear();
                let constants = &equation.constants;
                context
                    .environment
                    .bind(constants.variables(), constants.values().iter().cloned());
                context.environment.bind(&equation.parameters, arguments);
                let mut psi = instantiate(&self.right_hand_sides, equation.rhs, self.rewriter, context)?;
                if let Some(transform) = self.transform {
                    psi = transform(&instantiation, psi);
                }
                Ok((PbesVertex::instantiation(instantiation, &psi, equation.priority), psi))
            }
            SummandKind::Sink(value) => Ok((PbesVertex::sink(*value), constant(*value))),
            SummandKind::Subformula => {
                let psi: PbesExpression = self
                    .subformulas
                    .read()
                    .get_by_index(state[1])
                    .expect("a state has the index of a subformula")
                    .protect()
                    .into();
                Ok((PbesVertex::subformula(&psi, self.lowest_priority), psi))
            }
        }
    }
}

/// The bindings of `sigma` whose variable occurs in `formula`.
fn occurring_constants(formula: &PbesExpression, sigma: &VecSubstitution) -> VecSubstitution {
    if sigma.is_empty() {
        return VecSubstitution::default();
    }

    let mut occurring = AHashSet::new();
    let _: Option<()> = formula.copy().visit_distinct(&mut HashSet::new(), |_, kind| {
        match kind {
            PbesKind::Data(data) => collect_variables(&data, &mut occurring),
            PbesKind::Instantiation(instantiation) => {
                for argument in instantiation.arguments().iter() {
                    collect_variables(&argument, &mut occurring);
                }
            }
            _ => {}
        }
        ControlFlow::Continue(())
    });
    sigma
        .iter()
        .filter(|(variable, _)| occurring.contains(*variable))
        .map(|(variable, value)| (variable.clone(), value.clone()))
        .collect()
}

/// The constant `value`.
fn constant(value: bool) -> PbesExpression {
    if value {
        PbesExpression::true_constant()
    } else {
        PbesExpression::false_constant()
    }
}

/// Replaces the variables of the node `index` of `right_hand_sides` by their values in the environment, rewrites its data
/// expressions to normal form, and eliminates its quantifiers.
///
/// The environment is the same afterwards, unless an error is returned.
fn instantiate(
    right_hand_sides: &RightHandSides,
    index: RhsIndex,
    rewriter: &InnerDataRewriter,
    context: &mut PbesContext,
) -> Result<PbesExpression, MercError> {
    match &right_hand_sides.nodes[index] {
        Rhs::Data(data) => {
            let result = rewriter.rewrite_with(&mut context.rewriter, data, &context.environment);
            if result.is_true() || result.is_false() {
                Ok(result.into())
            } else {
                Err(format!("The data expression {data} rewrites to {result}, which is not true or false").into())
            }
        }
        Rhs::Instantiation(name, arguments) => {
            let arguments: Vec<DataExpression> = arguments
                .iter()
                .map(|argument| rewriter.rewrite_with(&mut context.rewriter, argument, &context.environment))
                .collect();
            Ok(PropositionalVariableInstantiation::with_name(name, &arguments).into())
        }
        Rhs::Not(body) => Ok(optimized_not(instantiate(right_hand_sides, *body, rewriter, context)?)),
        Rhs::Imp(lhs, rhs) => Ok(optimized_implies(
            instantiate(right_hand_sides, *lhs, rewriter, context)?,
            instantiate(right_hand_sides, *rhs, rewriter, context)?,
        )),
        Rhs::Chain(connective, operands) => {
            let mut result = constant(*connective == PbesConnective::And);
            for operand in operands {
                let operand = instantiate(right_hand_sides, *operand, rewriter, context)?;
                if combine(*connective, &mut result, operand).is_break() {
                    break;
                }
            }
            Ok(result)
        }
        Rhs::Quantifier {
            quantifier,
            variables,
            guard,
            rest,
        } => {
            // `exists` is the disjunction over the solutions of the guard, `forall` the conjunction.
            let connective = match quantifier {
                Quantifier::Exists => PbesConnective::Or,
                Quantifier::Forall => PbesConnective::And,
            };
            let mut result = constant(connective == PbesConnective::And);
            let scope = context.environment.bindings.len();
            for values in solutions(variables, guard, rewriter, context)? {
                context.environment.bind(variables, values);
                let instance = instantiate(right_hand_sides, *rest, rewriter, context)?;
                context.environment.bindings.truncate(scope);
                if combine(connective, &mut result, instance).is_break() {
                    break;
                }
            }
            Ok(result)
        }
    }
}

/// Adds `operand` to the conjunction or disjunction `result`. Breaks when that decides it, so that
/// the other operands do not matter.
fn combine(connective: PbesConnective, result: &mut PbesExpression, operand: PbesExpression) -> ControlFlow<()> {
    let previous = std::mem::replace(result, PbesExpression::true_constant());
    let is_decided;
    (*result, is_decided) = match connective {
        PbesConnective::And => {
            let combined = optimized_and(previous, operand);
            let is_decided = combined.is_false();
            (combined, is_decided)
        }
        PbesConnective::Or => {
            let combined = optimized_or(previous, operand);
            let is_decided = combined.is_true();
            (combined, is_decided)
        }
    };
    if is_decided {
        ControlFlow::Break(())
    } else {
        ControlFlow::Continue(())
    }
}

/// The values of `variables` for which `guard` is true in the environment.
fn solutions(
    variables: &[DataVariable],
    guard: &DataExpression,
    rewriter: &InnerDataRewriter,
    context: &mut PbesContext,
) -> Result<Vec<Vec<DataExpression>>, MercError> {
    let scope = context.environment.bindings.len();
    context.environment.bind_free(variables);
    let guard = rewriter.rewrite_with(&mut context.rewriter, guard, &context.environment);
    context.environment.bindings.truncate(scope);

    let mut solutions = Vec::new();
    let outcome = rewriter.enumerate_normalized(&mut context.rewriter, variables, guard, |_, solution| {
        solutions.push(solution.values().to_vec());
        ControlFlow::<()>::Continue(())
    });
    match outcome {
        Outcome::Exhausted => Ok(solutions),
        Outcome::Stopped(()) => unreachable!("the consumer never stops the enumeration"),
        Outcome::LimitReached => unreachable!("enumerate is never bounded by limits"),
        Outcome::Undecided(expr) => {
            Err(format!("The guard of a quantifier rewrites to {expr}, which is not true or false").into())
        }
        Outcome::NotEnumerable(variable, reason) => {
            Err(format!("Cannot enumerate the values of {variable}: {reason:?}").into())
        }
    }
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
        PbesContext {
            rewriter: self.rewriter.create_context(),
            environment: Environment::default(),
            prepared: None,
            states: self.state_writer(),
            successor: Vec::new(),
        }
    }

    fn prepare<'a>(&'a self, context: &mut PbesContext, state: &'a [usize]) -> impl Iterator<Item = usize> + 'a {
        // An error is returned by the summand, since `prepare` cannot fail.
        context.prepared = Some(self.expand(context, state));
        iter::once(state[0])
    }

    fn state_info(&self, _state: &[usize], context: &PbesContext) -> PbesVertex {
        match context.prepared.as_ref().expect("prepare is called before state_info") {
            Ok((vertex, _)) => vertex.clone(),
            // The exploration fails when it enumerates the summand, so this vertex is not used.
            Err(_) => PbesVertex::sink(false),
        }
    }
}

impl Summand for PbesSummand {
    type Value = usize;
    type Label = ();
    type Context = PbesContext;

    /// Reports the operands of the expression that [LPS::prepare] computed. Chains of the same
    /// operator are flattened, so only a change of operator introduces a subformula vertex.
    fn enumerate<F>(&self, context: &mut PbesContext, _state: &[usize], mut report: F) -> Result<(), MercError>
    where
        F: FnMut(&(), &[usize]) -> Result<(), MercError>,
    {
        let (_, psi) = context.prepared.take().expect("prepare is called before enumerate")?;
        let operands = match psi.kind() {
            PbesKind::And(..) => split_and(&psi.copy()),
            PbesKind::Or(..) => split_or(&psi.copy()),
            _ => vec![psi.copy()],
        };
        for operand in operands {
            context.states.write(&operand, &mut context.successor)?;
            report(&(), &context.successor)?;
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

/// Checks that no instantiation of `pbes` occurs under a `!` or on the left of a `=>`.
fn check_normalised(pbes: &Pbes) -> Result<(), MercError> {
    let mut visited = HashSet::new();
    let mut visited_negated = HashSet::new();
    for equation in &pbes.equations {
        let negated = equation.formula.copy().visit_distinct(&mut visited, |_, kind| {
            let operand = match kind {
                PbesKind::Not(body) => body,
                PbesKind::Imp(lhs, _) => lhs,
                _ => return ControlFlow::Continue(()),
            };
            let found = operand
                .clone()
                .visit_distinct(&mut visited_negated, |_, kind| match kind {
                    PbesKind::Instantiation(instantiation) => ControlFlow::Break(instantiation.to_string()),
                    _ => ControlFlow::Continue(()),
                });
            found.map_or(ControlFlow::Continue(()), ControlFlow::Break)
        });
        if let Some(instantiation) = negated {
            return Err(format!(
                "The equation of {} is not normalised: {instantiation} occurs under a negation or on the left of an implication",
                equation.variable.name()
            )
            .into());
        }
    }
    Ok(())
}

/// Assigns every equation a priority from its alternation depth, so that the
/// first equation has the highest priority, a `nu` equation an even and a `mu`
/// equation an odd one, as in `merc-pbes`.
fn compute_priorities(equations: &[PbesEquation]) -> Vec<usize> {
    let mut depths = Vec::with_capacity(equations.len());
    let mut depth: usize = 0;
    for (index, equation) in equations.iter().enumerate() {
        if index > 0 && equation.symbol != equations[index - 1].symbol {
            depth += 1;
        }
        depths.push(depth);
    }

    // The outermost equation gets the highest priority, shifted by one if its parity does not
    // match its fixpoint symbol.
    let shift = usize::from(
        equations
            .first()
            .is_some_and(|equation| (equation.symbol == FixpointSymbol::Mu) == depth.is_multiple_of(2)),
    );
    depths.iter().map(|&depth_of| depth - depth_of + shift).collect()
}

/// Collects the vertices and edges that an exploration reports.
struct GameBuilder {
    game: ParityGameBuilder,
    labels: Vec<Option<PbesVertexLabel>>,
}

impl GameBuilder {
    fn new() -> Self {
        GameBuilder {
            // The initial state is the first one that is discovered.
            game: ParityGameBuilder::new(VertexIndex::new(0)),
            labels: Vec::new(),
        }
    }

    /// Adds the vertex `index`. The vertices can be added in any order.
    fn add_vertex(&mut self, index: VertexIndex, vertex: PbesVertex) {
        if self.labels.len() <= *index {
            self.labels.resize(*index + 1, None);
        }
        self.labels[*index] = Some(vertex.label);
        self.game.add_vertex(index, vertex.owner, vertex.priority);
    }

    fn finish(self) -> PbesGame {
        let labels = self
            .labels
            .into_iter()
            .map(|label| label.expect("every discovered state is explored"))
            .collect();
        let game = self.game.finish(true, true).with_vertex_labels(labels);
        info!(
            "Exploration complete: {} vertices, {} edges",
            game.num_of_vertices(),
            game.num_of_edges()
        );
        game
    }
}

/// Reports the number of vertices and edges that have been explored.
fn pbes_progress() -> TimeProgress<(usize, usize)> {
    TimeProgress::new(
        |(vertices, edges): (usize, usize)| info!("Explored {vertices} vertices, {edges} edges..."),
        1,
    )
}

/// Instantiates `pbes` into a parity game, see [PbesExplorer]. The initial vertex is the initial
/// instantiation, and `rewriter`, `transformations` and `transform` are passed to
/// [PbesExplorer::new].
pub fn explore_pbes(
    pbes: &Pbes,
    rewriter: &InnerDataRewriter,
    transformations: &[PbesTransformation],
    transform: Option<RhsTransform<'_>>,
    strategy: ExplorationStrategy,
    timing: &Timing,
) -> Result<PbesGame, MercError> {
    let explorer = PbesExplorer::new(pbes, rewriter, transformations, transform)?;
    let progress = pbes_progress();
    let vertices = Cell::new(0);
    let edges = Cell::new(0);

    let mut builder = GameBuilder::new();
    let initial = explore(
        &explorer,
        strategy,
        timing,
        &mut builder,
        |builder, state, vertex| {
            vertices.set(vertices.get() + 1);
            builder.add_vertex(VertexIndex::new(state.value()), vertex.clone());
            Ok(())
        },
        |builder, from, _label, to| {
            edges.set(edges.get() + 1);
            progress.print((vertices.get(), edges.get()));
            builder
                .game
                .add_edge(VertexIndex::new(from.value()), VertexIndex::new(to.value()));
            Ok(())
        },
    )?;
    debug_assert_eq!(initial.value(), 0, "the initial state is the first one discovered");

    Ok(builder.finish())
}

/// The part of a parity game that one thread explores.
#[derive(Default)]
struct Partition {
    vertices: Vec<PartitionVertex>,
    /// The instantiations of the vertices with [PartitionLabel::Instantiation], in the same order. A
    /// [PbesVertexLabel] cannot be sent to the thread that builds the game.
    instantiations: ProtectedSend<Vec<ATermRef<'static>>>,
    edges: Vec<(VertexIndex, VertexIndex)>,
}

/// A [PbesVertex] with its index, without the instantiation.
struct PartitionVertex {
    index: VertexIndex,
    owner: Player,
    priority: Priority,
    label: PartitionLabel,
}

/// The kinds of [PbesVertexLabel].
enum PartitionLabel {
    Instantiation,
    Subformula,
    Sink(bool),
}

impl Partition {
    fn add_vertex(&mut self, index: VertexIndex, vertex: &PbesVertex) {
        let label = match &vertex.label {
            PbesVertexLabel::Instantiation(instantiation) => {
                self.instantiations.write(|terms| terms.push(instantiation.get()));
                PartitionLabel::Instantiation
            }
            PbesVertexLabel::Subformula => PartitionLabel::Subformula,
            PbesVertexLabel::Sink(value) => PartitionLabel::Sink(*value),
        };
        self.vertices.push(PartitionVertex {
            index,
            owner: vertex.owner,
            priority: vertex.priority,
            label,
        });
    }

    /// Adds the vertices and edges to `builder`.
    fn add_to(self, builder: &mut GameBuilder) {
        let terms = self.instantiations.read();
        let mut instantiations = terms.iter();
        for vertex in self.vertices {
            let label = match vertex.label {
                PartitionLabel::Instantiation => {
                    let term = instantiations.next().expect("there is a term for every instantiation");
                    PbesVertexLabel::Instantiation(term.protect().into())
                }
                PartitionLabel::Subformula => PbesVertexLabel::Subformula,
                PartitionLabel::Sink(value) => PbesVertexLabel::Sink(value),
            };
            builder.add_vertex(
                vertex.index,
                PbesVertex {
                    owner: vertex.owner,
                    priority: vertex.priority,
                    label,
                },
            );
        }
        for (from, to) in self.edges {
            builder.game.add_edge(from, to);
        }
    }
}

/// As [explore_pbes], with `threads` worker threads, which are pinned to the processor cores when
/// `pinned` is true.
///
/// # Postconditions
///
/// The game is the one of [explore_pbes] up to the numbering of the vertices other than the initial
/// one, which depends on the scheduling of the threads.
pub fn explore_pbes_parallel(
    pbes: &Pbes,
    rewriter: &InnerDataRewriter,
    transformations: &[PbesTransformation],
    transform: Option<RhsTransform<'_>>,
    threads: usize,
    pinned: bool,
    timing: &Timing,
) -> Result<PbesGame, MercError> {
    let explorer = PbesExplorer::new(pbes, rewriter, transformations, transform)?;
    let pool = configure_rayon_thread_pool(threads, pinned)?;
    let progress = pbes_progress();
    let vertices = ShardedCounter::new();
    let edges = ShardedCounter::new();

    let (initial, partitions) = timing.measure("explore", || {
        pool.install(|| {
            explore_parallel(
                &explorer,
                Partition::default,
                |partition: &mut Partition, state, vertex| {
                    vertices.increment();
                    partition.add_vertex(VertexIndex::new(state.value()), vertex);
                    Ok(())
                },
                |partition: &mut Partition, from, _label, to| {
                    edges.increment();
                    if progress.is_due() {
                        progress.print((vertices.get() as usize, edges.get() as usize));
                    }
                    partition
                        .edges
                        .push((VertexIndex::new(from.value()), VertexIndex::new(to.value())));
                    Ok(())
                },
            )
        })
    })?;
    debug_assert_eq!(initial.value(), 0, "the initial state is the first one discovered");

    let mut builder = GameBuilder::new();
    for partition in partitions {
        partition.add_to(&mut builder);
    }
    Ok(builder.finish())
}

#[cfg(test)]
mod tests {
    use crate::FixpointSymbol;
    use crate::PbesEquation;
    use crate::PbesExpression;
    use crate::PropositionalVariable;

    use super::compute_priorities;

    #[test]
    fn test_compute_priorities() {
        let priorities = |symbols: &[FixpointSymbol]| {
            let equations: Vec<PbesEquation> = symbols
                .iter()
                .map(|&symbol| {
                    PbesEquation::new(
                        symbol,
                        PropositionalVariable::new("X", &[]),
                        PbesExpression::true_constant(),
                    )
                })
                .collect();
            compute_priorities(&equations)
        };

        let (mu, nu) = (FixpointSymbol::Mu, FixpointSymbol::Nu);
        assert_eq!(priorities(&[nu, mu, mu, nu]), [2, 1, 1, 0]);
        assert_eq!(priorities(&[mu, nu]), [1, 0]);
        assert_eq!(priorities(&[mu]), [1]);
        assert!(priorities(&[]).is_empty());
    }
}
