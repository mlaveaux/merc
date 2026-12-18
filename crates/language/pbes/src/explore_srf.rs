use std::collections::HashMap;
use std::ops::ControlFlow;

use merc_aterm::ConcurrentTermSet;
use merc_aterm::ConcurrentTermSetWriter;
use merc_aterm::Term;
use merc_data::BinderType;
use merc_data::DataAbstraction;
use merc_data::DataExpression;
use merc_data::DataVariable;
use merc_data::is_bool_literal;
use merc_data::mark_occurrences;
use merc_enumerate::EnumerationPlans;
use merc_enumerate::Outcome;
use merc_explore::LPS;
use merc_explore::StateEffect;
use merc_explore::Summand;
use merc_rewriter::DataRewriterContext;
use merc_rewriter::InnerDataRewriter;
use merc_sabre::BoundRewriter;
use merc_sabre::InnerRewriter;
use merc_sabre::Rewriter;
use merc_sabre::utilities::SliceSubstitution;
use merc_utilities::MercError;
use merc_utilities::optimized_and;
use merc_utilities::optimized_implies;
use merc_utilities::optimized_not;
use merc_utilities::optimized_or;
use merc_vpg::Player;
use merc_vpg::Priority;

use crate::FixpointSymbol;
use crate::PbesExpression;
use crate::PbesFold;
use crate::SrfEquation;
use crate::SrfPbes;
use crate::SrfSummand;
use crate::explore::compute_priorities;
use crate::fold_pbes_expr;
use crate::is_counter_example_name;

/// Instantiates a PBES in standard recursive form into a parity game, as an [LPS] whose states are
/// the instantiations and whose transitions are the dependencies between them. [LPS::state_info]
/// gives the owner and the priority of a state: a conjunctive equation belongs to [Player::Odd], and
/// a disjunctive one to [Player::Even].
///
/// All states have the same shape `[equation, v₁, …, vₙ]`, where `v₁, …, vₙ` are the indices of the
/// values of the parameters of *all* equations together. Parameters of different equations with the
/// same name and sort share a position. So every summand has a [StateEffect::Positions], which
/// symbolic exploration needs, whereas the states of a [PbesExplorer](crate::PbesExplorer) have
/// different shapes.
///
/// The values of the parameters that the equation of a state does not have are irrelevant. They never
/// influence the owner, the priority or the successors, see [SrfExplorer::new].
///
/// An instantiation without successors is won by the player that does not own it: it is an empty
/// conjunction or disjunction.
///
/// The explorer is [Sync]. The threads share its rewriter and the table of values, and each has an
/// [SrfContext] of its own.
pub struct SrfExplorer<'a> {
    rewriter: &'a InnerDataRewriter,
    summands: Vec<SrfExplorerSummand<'a>>,
    /// For every equation, the indices of its summands.
    equation_summands: Vec<Vec<usize>>,
    /// For every equation, its owner and priority.
    equation_info: Vec<(Player, Priority)>,
    /// The parameters of all equations. The one at index `i` has position `i + 1` in the states.
    parameters: Vec<DataVariable>,
    /// The values of the parameters, in normal form.
    values: ConcurrentTermSet,
    initial_state: Vec<usize>,
}

/// The per-thread context of an [SrfExplorer].
pub struct SrfContext {
    rewriter: DataRewriterContext,
    /// For every summand, the image of its substitution, see [SrfExplorerSummand::variables].
    images: Vec<Vec<DataExpression>>,
    values: ConcurrentTermSetWriter,
    /// The buffer in which a successor is reported.
    next_state: Vec<usize>,
}

/// A summand of one of the equations of an [SrfExplorer]. It only applies to the states of that
/// equation.
pub struct SrfExplorerSummand<'a> {
    index: usize,
    equation: usize,
    target: usize,
    condition: DataExpression,
    /// The domain of the substitution: the variables of the summand, followed by the parameters that
    /// are read.
    variables: Vec<DataVariable>,
    num_summation_variables: usize,
    /// The equation, followed by the positions of the parameters that are read.
    read_positions: Vec<usize>,
    /// The positions that can change.
    write_positions: Vec<usize>,
    /// The positions of the parameters that can change, with their new values.
    writes: Vec<(usize, DataExpression)>,
    /// The positions of the parameters that get the irrelevant value.
    resets: Vec<usize>,
    rewriter: &'a InnerDataRewriter,
}

/// What an instantiation needs to know about the equation of its propositional variable.
struct EquationSignature {
    index: usize,
    /// The positions of its parameters in the states, or `None` for a parameter that is not stored.
    positions: Vec<Option<usize>>,
}

/// The index of the value of the parameters that have an irrelevant value. This value is never read.
const IRRELEVANT: usize = 0;

impl<'a> SrfExplorer<'a> {
    /// Creates the explorer for `pbes`. The `rewriter` evaluates the data expressions, also during the
    /// exploration.
    ///
    /// A summand leaves the parameters that its target equation does not have unchanged, or gives them
    /// a fixed value if `reset` is true. That gives fewer states, since the instantiations that only
    /// differ in irrelevant values are then equal, but every summand writes more parameters.
    ///
    /// The parameters of a counter-example equation are not stored when its right-hand side does not
    /// use them, as these only serve to label the counter-example.
    ///
    /// # Preconditions
    ///
    /// - `pbes` was made from a PBES whose sorts are normalised and whose data specification is
    ///   complete, see [Pbes](crate::Pbes).
    /// - `rewriter` was built from the data specification of `pbes`.
    /// - Every condition that is reached has finitely many solutions; otherwise the exploration does
    ///   not terminate.
    ///
    /// # Errors
    ///
    /// Fails when `pbes` has global variables, or when a condition contains a propositional variable,
    /// which only [pbes_to_pre_srf](crate::pbes_to_pre_srf) produces.
    pub fn new(pbes: &SrfPbes, rewriter: &'a InnerDataRewriter, reset: bool) -> Result<Self, MercError> {
        if let Some(variable) = pbes.global_variables().first() {
            return Err(format!("The global variable {variable} must be instantiated before the exploration").into());
        }

        let equations: Vec<&SrfEquation> = pbes.equations().collect();
        let symbols: Vec<FixpointSymbol> = equations.iter().map(|equation| equation.symbol()).collect();
        let equation_info = equations
            .iter()
            .zip(compute_priorities(&symbols))
            .map(|(equation, priority)| {
                let player = if equation.is_conjunctive() {
                    Player::Odd
                } else {
                    Player::Even
                };
                (player, Priority::new(priority))
            })
            .collect();

        let mut cache = HashMap::new();
        let conditions: Vec<Vec<DataExpression>> = equations
            .iter()
            .map(|equation| {
                let summands = equation.summands().iter();
                summands
                    .map(|summand| data_condition(summand.condition(), &mut cache))
                    .collect()
            })
            .collect::<Result<_, MercError>>()?;

        let mut parameters = Vec::new();
        let mut positions = HashMap::new();
        let mut signatures = HashMap::new();
        for (index, (equation, conditions)) in equations.iter().zip(&conditions).enumerate() {
            let name = equation.variable().name().value().to_string();
            let own = equation.variable().parameters().to_vec();
            let is_stored = !is_counter_example_name(&name) || uses_parameters(equation, conditions, &own);
            let positions = own
                .into_iter()
                .map(|parameter| {
                    is_stored.then(|| {
                        *positions.entry(parameter.clone()).or_insert_with(|| {
                            parameters.push(parameter);
                            parameters.len()
                        })
                    })
                })
                .collect();
            signatures.insert(name, EquationSignature { index, positions });
        }
        let signature = |name: &str| {
            signatures
                .get(name)
                .ok_or_else(|| MercError::from(format!("The propositional variable {name} has no equation")))
        };

        let plans = EnumerationPlans::build(pbes.data_specification());
        let mut summands = Vec::new();
        let mut equation_summands = Vec::with_capacity(equations.len());
        for (equation, conditions) in equations.iter().zip(conditions) {
            let source = signature(equation.variable().name().value())?;
            let first = summands.len();
            for (summand, condition) in equation.summands().iter().zip(conditions) {
                let target = signature(summand.variable().name().value())?;
                summands.push(SrfExplorerSummand::new(
                    summands.len(),
                    summand,
                    condition,
                    (source, &equation.variable().parameters().to_vec()),
                    target,
                    if reset { parameters.len() } else { 0 },
                    &plans,
                    rewriter,
                ));
            }
            equation_summands.push((first..summands.len()).collect());
        }

        // The first value is the one at [IRRELEVANT]. It does not matter that it can have another sort
        // than a parameter, since it is never read.
        let values = ConcurrentTermSet::new();
        let mut writer = values.writer();
        let irrelevant = writer.insert(&DataExpression::bool_literal(false));
        debug_assert_eq!(irrelevant, IRRELEVANT, "the irrelevant value is the first one");

        let initial = signature(pbes.initial_state().name().value())?;
        let mut initial_state = vec![IRRELEVANT; parameters.len() + 1];
        initial_state[0] = initial.index;
        let mut context = rewriter.create_context();
        for (position, argument) in initial.positions.iter().zip(pbes.initial_state().arguments().iter()) {
            if let Some(position) = position {
                initial_state[*position] = writer.insert(&rewriter.rewrite(&mut context, &argument));
            }
        }

        Ok(SrfExplorer {
            rewriter,
            summands,
            equation_summands,
            equation_info,
            parameters,
            values,
            initial_state,
        })
    }

    /// The owner and priority of the states of every equation, by the index of the equation, which is
    /// the first value of a state.
    pub fn equation_info(&self) -> &[(Player, Priority)] {
        &self.equation_info
    }

    /// The parameters of all equations together. The value of the one at index `i` is at position
    /// `i + 1` of a state.
    pub fn parameters(&self) -> &[DataVariable] {
        &self.parameters
    }
}

/// Whether one of the `parameters` of `equation` occurs in its right-hand side, where `conditions` are
/// the conditions of its summands.
fn uses_parameters(equation: &SrfEquation, conditions: &[DataExpression], parameters: &[DataVariable]) -> bool {
    let mut occurs = vec![false; parameters.len()];
    for condition in conditions {
        mark_occurrences(condition, parameters, &mut occurs);
    }
    for summand in equation.summands() {
        for argument in summand.variable().arguments().iter() {
            mark_occurrences(&argument, parameters, &mut occurs);
        }
    }
    occurs.contains(&true)
}

/// The condition of a summand as a data expression, in which the connectives and quantifiers of the
/// PBES are those of the data language. The `cache` can be shared between conditions.
///
/// Fails when an instantiation occurs in `condition`.
fn data_condition(
    condition: &PbesExpression,
    cache: &mut HashMap<PbesExpression, Option<DataExpression>>,
) -> Result<DataExpression, MercError> {
    let quantifier = |binder: BinderType, variables: Vec<DataVariable>, body: Option<DataExpression>| {
        Some(DataAbstraction::new(binder, &variables, body?).into())
    };
    let result = fold_pbes_expr(&condition.copy(), cache, |_, node| match node {
        PbesFold::True => Some(DataExpression::bool_literal(true)),
        PbesFold::False => Some(DataExpression::bool_literal(false)),
        PbesFold::Data(data) => Some(data.protect()),
        PbesFold::Instantiation(_) => None,
        PbesFold::Not(body) => Some(optimized_not(body?)),
        PbesFold::And(lhs, rhs) => Some(optimized_and(lhs?, rhs?)),
        PbesFold::Or(lhs, rhs) => Some(optimized_or(lhs?, rhs?)),
        PbesFold::Imp(lhs, rhs) => Some(optimized_implies(lhs?, rhs?)),
        PbesFold::Forall(variables, body) => quantifier(BinderType::Forall, variables.to_vec(), body),
        PbesFold::Exists(variables, body) => quantifier(BinderType::Exists, variables.to_vec(), body),
    });
    result.ok_or_else(|| format!("The condition {condition} of a summand contains a propositional variable").into())
}

impl<'a> SrfExplorerSummand<'a> {
    /// Prepares `summand`, whose condition as a data expression is `condition`. The `source` is its
    /// equation with the parameters of that. The first `num_resets` parameters of the states are
    /// reset when `target` does not have them.
    #[expect(clippy::too_many_arguments, reason = "only called by the explorer, which has these")]
    fn new(
        index: usize,
        summand: &SrfSummand,
        condition: DataExpression,
        (source, parameters): (&EquationSignature, &[DataVariable]),
        target: &EquationSignature,
        num_resets: usize,
        plans: &EnumerationPlans,
        rewriter: &'a InnerDataRewriter,
    ) -> Self {
        debug_assert!(
            summand
                .parameters()
                .iter()
                .all(|variable| !parameters.contains(variable)),
            "a variable of a summand shadows a parameter"
        );

        // An argument that is the parameter at the same position of the source state leaves that
        // position unchanged.
        let unchanged =
            |position: usize, argument: &DataExpression| {
                source.positions.iter().zip(parameters).any(|(own, parameter)| {
                    *own == Some(position) && DataExpression::from(parameter.clone()) == *argument
                })
            };
        let writes: Vec<(usize, DataExpression)> = target
            .positions
            .iter()
            .zip(summand.variable().arguments().iter())
            .filter_map(|(position, argument)| Some(((*position)?, argument)))
            .filter(|(position, argument)| !unchanged(*position, argument))
            .collect();
        let resets: Vec<usize> = (1..=num_resets)
            .filter(|position| !target.positions.contains(&Some(*position)))
            .collect();

        let mut occurs = vec![false; parameters.len()];
        mark_occurrences(&condition, parameters, &mut occurs);
        for (_, value) in &writes {
            mark_occurrences(value, parameters, &mut occurs);
        }
        let mut read: Vec<(usize, DataVariable)> = source
            .positions
            .iter()
            .zip(parameters)
            .zip(occurs)
            .filter(|(_, occurs)| *occurs)
            .map(|((position, parameter), _)| {
                let position = position.expect("a parameter that is used is stored");
                (position, parameter.clone())
            })
            .collect();
        read.sort_by_key(|(position, _)| *position);

        let mut write_positions: Vec<usize> = writes.iter().map(|(position, _)| *position).collect();
        write_positions.extend(&resets);
        if source.index != target.index {
            write_positions.push(0);
        }
        write_positions.sort();

        let mut variables = summand.parameters().to_vec();
        plans.order_for_enumeration(&mut variables);
        let num_summation_variables = variables.len();
        let mut read_positions = vec![0];
        for (position, parameter) in read {
            read_positions.push(position);
            variables.push(parameter);
        }

        SrfExplorerSummand {
            index,
            equation: source.index,
            target: target.index,
            condition,
            variables,
            num_summation_variables,
            read_positions,
            write_positions,
            writes,
            resets,
            rewriter,
        }
    }
}

impl<'a> LPS for SrfExplorer<'a> {
    type Value = usize;
    type Label = ();
    type StateInfo = (Player, Priority);
    // A PBES has no notion of an action.
    const HAS_LABELS: bool = false;
    type Summand = SrfExplorerSummand<'a>;

    fn initial_state(&self) -> Vec<usize> {
        self.initial_state.clone()
    }

    fn summands(&self) -> &[Self::Summand] {
        &self.summands
    }

    fn create_context(&self) -> SrfContext {
        let placeholder = DataExpression::bool_literal(false);
        SrfContext {
            rewriter: self.rewriter.create_context(),
            images: self
                .summands
                .iter()
                .map(|summand| vec![placeholder.clone(); summand.variables.len()])
                .collect(),
            values: self.values.writer(),
            next_state: Vec::new(),
        }
    }

    fn prepare<'b>(&'b self, _context: &mut SrfContext, state: &'b [usize]) -> impl Iterator<Item = usize> + 'b {
        self.equation_summands[state[0]].iter().copied()
    }

    fn state_info(&self, state: &[usize], _context: &SrfContext) -> (Player, Priority) {
        self.equation_info[state[0]]
    }
}

impl Summand for SrfExplorerSummand<'_> {
    type Value = usize;
    type Label = ();
    type Context = SrfContext;

    fn read_positions(&self) -> &[usize] {
        &self.read_positions
    }

    fn effect(&self) -> StateEffect<'_> {
        StateEffect::Positions(&self.write_positions)
    }

    fn enumerate<F>(&self, context: &mut SrfContext, state: &[usize], mut report: F) -> Result<(), MercError>
    where
        F: FnMut(&(), &[usize]) -> Result<(), MercError>,
    {
        debug_assert_eq!(state[0], self.equation, "the state belongs to another equation");
        let SrfContext {
            rewriter: rewriter_context,
            images,
            values,
            next_state,
        } = context;
        let image = &mut images[self.index];

        {
            let values = values.set().read();
            // The first position is the equation, which is not a variable.
            for (value, &position) in image[self.num_summation_variables..]
                .iter_mut()
                .zip(&self.read_positions[1..])
            {
                *value = values
                    .get_by_index(state[position])
                    .expect("a state has indices of values")
                    .protect()
                    .into();
            }
        }

        let condition = self.rewriter.rewrite_with(
            rewriter_context,
            &self.condition,
            &SliceSubstitution::new(
                &self.variables[self.num_summation_variables..],
                &image[self.num_summation_variables..],
            ),
        );
        if is_bool_literal(&condition, false) {
            return Ok(());
        }

        next_state.clear();
        next_state.extend_from_slice(state);
        next_state[0] = self.target;
        for &position in &self.resets {
            next_state[position] = IRRELEVANT;
        }

        if self.num_summation_variables == 0 {
            if !is_bool_literal(&condition, true) {
                return Err(undecided_condition(&condition));
            }
            let mut rewriter = BoundRewriter::new(self.rewriter, rewriter_context);
            self.write(&mut rewriter, image, values, next_state);
            return report(&(), next_state);
        }

        let outcome = self.rewriter.enumerate_normalized(
            rewriter_context,
            &self.variables[..self.num_summation_variables],
            condition,
            |rewriter, solution| {
                image[..self.num_summation_variables].clone_from_slice(solution.values());
                self.write(rewriter, image, values, next_state);
                match report(&(), next_state) {
                    Ok(()) => ControlFlow::Continue(()),
                    Err(error) => ControlFlow::Break(error),
                }
            },
        );
        match outcome {
            Outcome::Exhausted => Ok(()),
            Outcome::Stopped(error) => Err(error),
            Outcome::LimitReached => Err("The enumeration of the variables of a summand hit a limit".into()),
            Outcome::Undecided(condition) => Err(undecided_condition(&condition)),
            Outcome::NotEnumerable(variable, reason) => {
                Err(format!("Cannot enumerate the values of {variable}: {reason:?}").into())
            }
        }
    }
}

impl SrfExplorerSummand<'_> {
    /// Writes the new values of the parameters under the substitution by `image` to `next_state`.
    fn write<R: Rewriter>(
        &self,
        rewriter: &mut R,
        image: &[DataExpression],
        values: &mut ConcurrentTermSetWriter,
        next_state: &mut [usize],
    ) {
        let sigma = SliceSubstitution::new(&self.variables, image);
        for (position, value) in &self.writes {
            next_state[*position] = values.insert(&rewriter.rewrite_with(value, &sigma));
        }
    }
}

/// The error for a closed condition that did not rewrite to a Boolean.
fn undecided_condition(condition: &DataExpression) -> MercError {
    format!("The condition of a summand rewrites to {condition}, which is not true or false").into()
}
