use std::collections::VecDeque;
use std::fmt;

use ahash::AHashMap;
use itertools::Itertools;
use merc_aterm::ATermRef;
use merc_aterm::ATermString;
use merc_aterm::Term;
use merc_data::DataAbstraction;
use merc_data::DataApplication;
use merc_data::DataExpression;
use merc_data::DataExpressionKind;
use merc_data::DataExpressionRef;
use merc_data::DataVariable;
use merc_data::DataWhereClause;
use merc_data::DataWhrDecl;
use merc_data::SortArrowRef;
use merc_data::SortExpression;
use merc_data::is_bool_literal;
use merc_data::is_function_sort;
use merc_linearisation::CommunicationExpression;
use merc_linearisation::Mcrl2ProcessSpecification;
use merc_linearisation::MultiActionName;
use merc_linearisation::ProcessEquation;
use merc_linearisation::ProcessExpression;
use merc_linearisation::ProcessId;
use merc_linearisation::RenameExpression;
use merc_lps::Action;
use merc_lps::LinearProcessSpecification;
use merc_sabre::RewriteEngine;

/// The action of successful termination in a linear process, see `LinearProcess` of
/// `merc_linearisation`.
const TERMINATE: &str = "Terminate";

/// The transition system of a process specification, as [explore] computes it.
#[derive(Clone, Debug)]
pub struct ReferenceLts {
    /// The number of states; state 0 is the initial state.
    pub states: usize,
    /// The transitions `(from, label, to)`.
    pub transitions: Vec<(usize, ReferenceLabel, usize)>,
}

/// The label of a transition: its actions, each a name with its arguments in normal form as
/// text, sorted; `tau` is the empty list.
pub type ReferenceLabel = Vec<(String, Vec<String>)>;

/// Why [explore] cannot compute the transition system of a specification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReferenceError {
    /// A `sum` over a sort whose values cannot be enumerated: a sort that is not finite, or that
    /// has a constructor with arguments.
    NotEnumerable(String),
    /// A construct that the explorer does not support: time, `<<`, `||_`, `dist`, or a global
    /// variable.
    Unsupported(String),
    /// A condition or an argument does not rewrite to a value.
    Undecided(String),
    /// More than the given number of states are reachable.
    TooLarge(usize),
    /// A chain of process instances without an action, as in an unguarded specification.
    Unguarded,
}

impl fmt::Display for ReferenceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReferenceError::NotEnumerable(sort) => write!(f, "the sort {sort} cannot be enumerated"),
            ReferenceError::Unsupported(construct) => write!(f, "{construct} is not supported"),
            ReferenceError::Undecided(expr) => write!(f, "{expr} does not rewrite to a value"),
            ReferenceError::TooLarge(bound) => write!(f, "more than {bound} states are reachable"),
            ReferenceError::Unguarded => write!(f, "the specification is not guarded"),
        }
    }
}

/// A concrete action: a name and the normal forms of its arguments.
type ConcreteAction = (ATermString, Vec<DataExpression>);

/// A step of a process: a concrete multi-action, and the process after it, or `None` when the
/// process has terminated successfully.
type Step = (Vec<ConcreteAction>, Option<ProcessExpression>);

/// The number of nested process instances that are unfolded without an action in between before
/// a specification is reported as [ReferenceError::Unguarded].
const UNFOLD_LIMIT: usize = 1000;

/// The transition system of `spec` by the structural operational semantics of Groote and Mousavi,
/// untimed, with the termination encoding of the linearisation: successful termination is a
/// `Terminate` transition to a state without transitions.
///
/// This is a naive explorer that serves as an oracle for the linearisation: a linear process is
/// a process, see [lps_to_process], so the same explorer explores the input and the output of the
/// linearisation, and the two transition systems must be strongly bisimilar.
///
/// The states are closed process expressions. Conditions and action arguments are rewritten to
/// normal form by `rewriter`, which must be built from the data specification of `spec`. A `sum`
/// ranges over the values of its sort: its constructors applied to the values of their
/// argument sorts, which must be finite, as for `Bool` and `struct` sorts over finite sorts.
///
/// # Errors
///
/// When `spec` uses a construct that is not supported, when a sort cannot be enumerated or a
/// condition cannot be decided, or when more than `max_states` states are reachable.
pub fn explore<R: RewriteEngine>(
    spec: &Mcrl2ProcessSpecification,
    rewriter: &mut R,
    max_states: usize,
) -> Result<ReferenceLts, ReferenceError> {
    if !spec.global_variables.is_empty() {
        return Err(ReferenceError::Unsupported("a global variable".to_string()));
    }

    let mut explorer = Explorer { spec, rewriter };

    // State 0 is the initial state. The terminated state, if reached, does `Terminate` to the
    // dead state.
    let mut index: AHashMap<ProcessExpression, usize> = AHashMap::from([(spec.init.clone(), 0)]);
    let mut queue = VecDeque::from([spec.init.clone()]);
    let mut transitions = Vec::new();
    let mut terminated: Option<usize> = None;
    let mut states = 1;
    while let Some(state) = queue.pop_front() {
        let from = index[&state];
        for (actions, next) in explorer.steps(&state, 0)? {
            let to = match next {
                None => *terminated.get_or_insert_with(|| {
                    states += 1;
                    states - 1
                }),
                Some(next) => *index.entry(next.clone()).or_insert_with(|| {
                    queue.push_back(next);
                    states += 1;
                    states - 1
                }),
            };
            if states > max_states {
                return Err(ReferenceError::TooLarge(max_states));
            }
            transitions.push((from, label(&actions), to));
        }
    }

    if let Some(terminated) = terminated {
        transitions.push((terminated, vec![(TERMINATE.to_string(), Vec::new())], states));
        states += 1;
    }
    Ok(ReferenceLts { states, transitions })
}

/// The process specification of `lps`: one equation `P(d) = Σ summands`, and `init P(initial)`.
/// Its transition system is that of `lps`, so that [explore] explores a linear process as well.
pub fn lps_to_process(lps: &LinearProcessSpecification, spec: &Mcrl2ProcessSpecification) -> Mcrl2ProcessSpecification {
    let process = ProcessId::new(0);
    let summands = lps.action_summands.iter().map(|summand| {
        let action = summand
            .action
            .actions
            .iter()
            .map(|action| ProcessExpression::Action(action.clone()))
            .reduce(|lhs, rhs| ProcessExpression::Sync(Box::new(lhs), Box::new(rhs)))
            .unwrap_or(ProcessExpression::Tau);
        let next = summand
            .next_state
            .iter()
            .zip(&lps.process_parameters)
            .map(|(value, parameter)| value.clone().unwrap_or_else(|| parameter.clone().into()))
            .collect();
        let body = ProcessExpression::IfThen(
            summand.condition.clone(),
            Box::new(ProcessExpression::Seq(
                Box::new(action),
                Box::new(ProcessExpression::Instance(process, next)),
            )),
        );
        if summand.summation_variables.is_empty() {
            body
        } else {
            ProcessExpression::Sum(summand.summation_variables.clone(), Box::new(body))
        }
    });
    let body = choice(summands.collect());

    Mcrl2ProcessSpecification {
        data_specification: lps.data_specification.clone(),
        number_encoding: spec.number_encoding,
        action_labels: lps.action_labels.clone(),
        global_variables: lps.global_variables.clone(),
        equations: vec![ProcessEquation {
            name: ATermString::new("P"),
            parameters: lps.process_parameters.clone(),
            body,
        }],
        init: ProcessExpression::Instance(process, lps.initial_state.clone()),
    }
}

/// The choice between `summands`, as a balanced tree, so that exploring a linear process with
/// many summands does not recurse as deep as it has summands; `delta` when there are none.
fn choice(mut summands: Vec<ProcessExpression>) -> ProcessExpression {
    match summands.len() {
        0 => ProcessExpression::Delta,
        1 => summands.pop().expect("one summand"),
        length => {
            let rhs = summands.split_off(length / 2);
            ProcessExpression::Choice(Box::new(choice(summands)), Box::new(choice(rhs)))
        }
    }
}

/// The label of a concrete multi-action.
fn label(actions: &[ConcreteAction]) -> ReferenceLabel {
    actions
        .iter()
        .map(|(name, arguments)| (name.to_string(), arguments.iter().map(ToString::to_string).collect()))
        .sorted()
        .collect()
}

/// The steps of the closed process expressions of one specification.
struct Explorer<'a, R> {
    spec: &'a Mcrl2ProcessSpecification,
    rewriter: &'a mut R,
}

impl<R: RewriteEngine> Explorer<'_, R> {
    /// The steps of the closed process expression `expr`, which is `depth` process instances deep
    /// without an action in between.
    fn steps(&mut self, expr: &ProcessExpression, depth: usize) -> Result<Vec<Step>, ReferenceError> {
        Ok(match expr {
            ProcessExpression::Action(action) => vec![(vec![self.concrete(action)?], None)],
            ProcessExpression::Tau => vec![(Vec::new(), None)],
            ProcessExpression::Delta => Vec::new(),
            ProcessExpression::Instance(process, arguments) => {
                if depth > UNFOLD_LIMIT {
                    return Err(ReferenceError::Unguarded);
                }
                let equation = &self.spec.equations[*process];
                let values = arguments
                    .iter()
                    .map(|argument| self.value(argument))
                    .collect::<Result<Vec<_>, _>>()?;
                let body = substitute(&equation.body, &bind(&equation.parameters, values));
                self.steps(&body, depth + 1)?
            }
            ProcessExpression::Sum(variables, body) => {
                let mut steps = Vec::new();
                for values in variables
                    .iter()
                    .map(|variable| self.values(variable))
                    .collect::<Result<Vec<_>, _>>()?
                    .into_iter()
                    .multi_cartesian_product()
                {
                    let body = substitute(body, &bind(variables, values));
                    steps.extend(self.steps(&body, depth)?);
                }
                if variables.is_empty() {
                    steps = self.steps(body, depth)?;
                }
                steps
            }
            ProcessExpression::Choice(lhs, rhs) => {
                let mut steps = self.steps(lhs, depth)?;
                steps.extend(self.steps(rhs, depth)?);
                steps
            }
            ProcessExpression::Seq(lhs, rhs) => self
                .steps(lhs, depth)?
                .into_iter()
                .map(|(actions, next)| {
                    let next = match next {
                        None => (**rhs).clone(),
                        Some(next) => ProcessExpression::Seq(Box::new(next), rhs.clone()),
                    };
                    (actions, Some(next))
                })
                .collect(),
            ProcessExpression::IfThen(condition, then) => {
                if self.condition(condition)? {
                    self.steps(then, depth)?
                } else {
                    Vec::new()
                }
            }
            ProcessExpression::IfThenElse(condition, then, else_) => {
                if self.condition(condition)? {
                    self.steps(then, depth)?
                } else {
                    self.steps(else_, depth)?
                }
            }
            ProcessExpression::Sync(lhs, rhs) => {
                let (left, right) = (self.steps(lhs, depth)?, self.steps(rhs, depth)?);
                synchronise(&left, &right)
            }
            ProcessExpression::Merge(lhs, rhs) => {
                let (left, right) = (self.steps(lhs, depth)?, self.steps(rhs, depth)?);
                let mut steps: Vec<Step> = left
                    .iter()
                    .map(|(actions, next)| (actions.clone(), Some(merge(next.clone(), Some((**rhs).clone())))))
                    .collect();
                steps.extend(
                    right
                        .iter()
                        .map(|(actions, next)| (actions.clone(), Some(merge(Some((**lhs).clone()), next.clone())))),
                );
                steps.extend(synchronise(&left, &right));
                steps
            }
            ProcessExpression::Allow(allowed, body) => self.wrap(
                body,
                depth,
                |actions| allow(allowed, actions),
                |body| ProcessExpression::Allow(allowed.clone(), body),
            )?,
            ProcessExpression::Block(blocked, body) => self.wrap(
                body,
                depth,
                |actions| (!actions.iter().any(|(name, _)| blocked.contains(name))).then_some(actions),
                |body| ProcessExpression::Block(blocked.clone(), body),
            )?,
            ProcessExpression::Hide(hidden, body) => self.wrap(
                body,
                depth,
                |actions| Some(actions.into_iter().filter(|(name, _)| !hidden.contains(name)).collect()),
                |body| ProcessExpression::Hide(hidden.clone(), body),
            )?,
            ProcessExpression::Rename(renames, body) => self.wrap(
                body,
                depth,
                |actions| Some(rename(renames, actions)),
                |body| ProcessExpression::Rename(renames.clone(), body),
            )?,
            ProcessExpression::Comm(communications, body) => self.wrap(
                body,
                depth,
                |actions| Some(communicate(communications, actions)),
                |body| ProcessExpression::Comm(communications.clone(), body),
            )?,
            ProcessExpression::LeftMerge(..) => return Err(ReferenceError::Unsupported("||_".to_string())),
            ProcessExpression::At(..) => return Err(ReferenceError::Unsupported("@".to_string())),
            ProcessExpression::Until(..) => return Err(ReferenceError::Unsupported("<<".to_string())),
            ProcessExpression::Stochastic(..) => return Err(ReferenceError::Unsupported("dist".to_string())),
        })
    }

    /// The steps of the operator `wrap(body)`: those of `body` whose multi-action `map` keeps,
    /// with the multi-action that it gives, and the operator applied to the process after them.
    fn wrap<M, W>(
        &mut self,
        body: &ProcessExpression,
        depth: usize,
        map: M,
        wrap: W,
    ) -> Result<Vec<Step>, ReferenceError>
    where
        M: Fn(Vec<ConcreteAction>) -> Option<Vec<ConcreteAction>>,
        W: Fn(Box<ProcessExpression>) -> ProcessExpression,
    {
        Ok(self
            .steps(body, depth)?
            .into_iter()
            .filter_map(|(actions, next)| map(actions).map(|actions| (actions, next.map(|next| wrap(Box::new(next))))))
            .collect())
    }

    /// The action `action` with its arguments in normal form.
    fn concrete(&mut self, action: &Action) -> Result<ConcreteAction, ReferenceError> {
        let arguments = action
            .arguments
            .iter()
            .map(|argument| self.value(argument))
            .collect::<Result<Vec<_>, _>>()?;
        Ok((action.label.name.clone(), arguments))
    }

    /// The normal form of the closed expression `expr`.
    fn value(&mut self, expr: &DataExpression) -> Result<DataExpression, ReferenceError> {
        Ok(self.rewriter.rewrite(expr))
    }

    /// The value of the closed condition `condition`.
    fn condition(&mut self, condition: &DataExpression) -> Result<bool, ReferenceError> {
        let value = self.rewriter.rewrite(condition);
        if is_bool_literal(&value, true) {
            Ok(true)
        } else if is_bool_literal(&value, false) {
            Ok(false)
        } else {
            Err(ReferenceError::Undecided(value.to_string()))
        }
    }

    /// The values of the sort of `variable`, see [Explorer::sort_values].
    fn values(&self, variable: &DataVariable) -> Result<Vec<DataExpression>, ReferenceError> {
        self.sort_values(&variable.sort().protect(), &mut Vec::new())
    }

    /// The values of `sort`: its constructors applied to every combination of values of their
    /// argument sorts. `visiting` are the sorts whose values are being computed, so that a
    /// recursive sort, such as a list, is reported as [ReferenceError::NotEnumerable] rather
    /// than enumerated forever.
    fn sort_values(
        &self,
        sort: &SortExpression,
        visiting: &mut Vec<SortExpression>,
    ) -> Result<Vec<DataExpression>, ReferenceError> {
        let not_enumerable = || ReferenceError::NotEnumerable(sort.to_string());
        if visiting.contains(sort) {
            return Err(not_enumerable());
        }

        let constructors: Vec<_> = self
            .spec
            .data_specification
            .constructors()
            .iter()
            .filter(|constructor| {
                let constructor_sort = constructor.sort();
                constructor_sort == sort.copy()
                    || (is_function_sort(&constructor_sort)
                        && SortArrowRef::from(ATermRef::from(constructor_sort.copy())).codomain() == sort.copy())
            })
            .collect();
        if constructors.is_empty() {
            return Err(not_enumerable());
        }

        visiting.push(sort.clone());
        let mut values = Vec::new();
        for constructor in constructors {
            let constructor_sort = constructor.sort();
            if !is_function_sort(&constructor_sort) {
                values.push(constructor.clone().into());
                continue;
            }
            let domain: Vec<SortExpression> = SortArrowRef::from(ATermRef::from(constructor_sort.copy()))
                .domain()
                .iter()
                .collect();
            let arguments = domain
                .iter()
                .map(|sort| self.sort_values(sort, visiting))
                .collect::<Result<Vec<_>, _>>();
            let arguments = match arguments {
                Ok(arguments) => arguments,
                Err(error) => {
                    visiting.pop();
                    return Err(error);
                }
            };
            for arguments in arguments.into_iter().multi_cartesian_product() {
                values.push(DataApplication::with_args(constructor, &arguments).into());
            }
        }
        visiting.pop();
        Ok(values)
    }
}

/// The process `lhs || rhs`, where `None` is a process that has terminated successfully, or
/// `None` when both have.
fn merge(lhs: Option<ProcessExpression>, rhs: Option<ProcessExpression>) -> ProcessExpression {
    match (lhs, rhs) {
        (Some(lhs), Some(rhs)) => ProcessExpression::Merge(Box::new(lhs), Box::new(rhs)),
        (Some(process), None) | (None, Some(process)) => process,
        (None, None) => unreachable!("handled by the callers"),
    }
}

/// The steps in which a step of `left` and a step of `right` happen at once.
fn synchronise(left: &[Step], right: &[Step]) -> Vec<Step> {
    left.iter()
        .cartesian_product(right)
        .map(|((lhs, lhs_next), (rhs, rhs_next))| {
            let next = match (lhs_next, rhs_next) {
                (None, None) => None,
                _ => Some(merge(lhs_next.clone(), rhs_next.clone())),
            };
            (lhs.iter().chain(rhs).cloned().collect(), next)
        })
        .collect()
}

/// The names of `actions`, sorted.
fn names(actions: &[ConcreteAction]) -> Vec<&str> {
    actions.iter().map(|(name, _)| name.value()).sorted().collect()
}

/// `actions` if `allowed` allows it: `tau`, or a multi-action whose names are a multiset of
/// `allowed`.
fn allow(allowed: &[MultiActionName], actions: Vec<ConcreteAction>) -> Option<Vec<ConcreteAction>> {
    let names = names(&actions);
    let allowed = names.is_empty()
        || allowed.iter().any(|allowed| {
            let mut allowed: Vec<&str> = allowed.0.iter().map(|name| name.value()).collect();
            allowed.sort_unstable();
            allowed == names
        });
    allowed.then_some(actions)
}

/// `actions` renamed by `renames`.
fn rename(renames: &[RenameExpression], actions: Vec<ConcreteAction>) -> Vec<ConcreteAction> {
    actions
        .into_iter()
        .map(|(name, arguments)| {
            let name = renames
                .iter()
                .find(|rename| rename.from == name)
                .map_or(name, |rename| rename.to.clone());
            (name, arguments)
        })
        .collect()
}

/// `actions` with every communication of `communications` applied as often as possible. The
/// actions of a communication have equal arguments, so for every list of arguments, a
/// communication applies as often as its left-hand side fits in the actions with those
/// arguments. Since no name occurs in the left-hand sides of two communications, the result does
/// not depend on their order.
fn communicate(communications: &[CommunicationExpression], actions: Vec<ConcreteAction>) -> Vec<ConcreteAction> {
    let mut result = Vec::new();
    let classes = actions
        .into_iter()
        .into_group_map_by(|(_, arguments)| arguments.clone());
    // The order of the classes does not matter, since a label sorts its actions.
    for (arguments, class) in classes {
        let mut names: Vec<ATermString> = class.into_iter().map(|(name, _)| name).collect();
        for communication in communications {
            loop {
                let mut remaining = names.clone();
                let fits = communication.from.0.iter().all(|name| {
                    remaining
                        .iter()
                        .position(|candidate| candidate == name)
                        .map(|position| remaining.remove(position))
                        .is_some()
                });
                if !fits {
                    break;
                }
                names = remaining;
                result.push((communication.to.clone(), arguments.clone()));
            }
        }
        result.extend(names.into_iter().map(|name| (name, arguments.clone())));
    }
    result
}

/// The values of variables, which are closed expressions.
type Values = AHashMap<DataVariable, DataExpression>;

/// The variables `variables` bound to `values`.
fn bind(variables: &[DataVariable], values: Vec<DataExpression>) -> Values {
    debug_assert_eq!(variables.len(), values.len(), "a value for every variable");
    variables.iter().cloned().zip(values).collect()
}

/// `values` without the variables `bound`, which a binder shadows.
fn shadowed(values: &Values, bound: &[DataVariable]) -> Values {
    values
        .iter()
        .filter(|(variable, _)| !bound.contains(variable))
        .map(|(variable, value)| (variable.clone(), value.clone()))
        .collect()
}

/// `expr` with the free occurrences of the variables of `values` replaced by their values.
///
/// The values are closed, so no bound variable can capture one of their variables, and a binder
/// only shadows the variables that it binds. This is simpler than the capture-avoiding
/// substitution of the linearisation, and shares no code with it.
fn substitute(expr: &ProcessExpression, values: &Values) -> ProcessExpression {
    let process = |expr: &ProcessExpression| Box::new(substitute(expr, values));
    let data = |expr: &DataExpression| substitute_data(&expr.copy(), values);
    let all = |exprs: &[DataExpression]| exprs.iter().map(data).collect::<Vec<_>>();
    match expr {
        ProcessExpression::Action(action) => {
            ProcessExpression::Action(Action::new(action.label.clone(), all(&action.arguments)))
        }
        ProcessExpression::Instance(process, arguments) => ProcessExpression::Instance(*process, all(arguments)),
        ProcessExpression::Delta => ProcessExpression::Delta,
        ProcessExpression::Tau => ProcessExpression::Tau,
        ProcessExpression::Sum(variables, body) => ProcessExpression::Sum(
            variables.clone(),
            Box::new(substitute(body, &shadowed(values, variables))),
        ),
        ProcessExpression::Stochastic(variables, weight, body) => {
            let inner = shadowed(values, variables);
            ProcessExpression::Stochastic(
                variables.clone(),
                substitute_data(&weight.copy(), &inner),
                Box::new(substitute(body, &inner)),
            )
        }
        ProcessExpression::Choice(lhs, rhs) => ProcessExpression::Choice(process(lhs), process(rhs)),
        ProcessExpression::Seq(lhs, rhs) => ProcessExpression::Seq(process(lhs), process(rhs)),
        ProcessExpression::Sync(lhs, rhs) => ProcessExpression::Sync(process(lhs), process(rhs)),
        ProcessExpression::Merge(lhs, rhs) => ProcessExpression::Merge(process(lhs), process(rhs)),
        ProcessExpression::LeftMerge(lhs, rhs) => ProcessExpression::LeftMerge(process(lhs), process(rhs)),
        ProcessExpression::Until(lhs, rhs) => ProcessExpression::Until(process(lhs), process(rhs)),
        ProcessExpression::IfThen(condition, then) => ProcessExpression::IfThen(data(condition), process(then)),
        ProcessExpression::IfThenElse(condition, then, else_) => {
            ProcessExpression::IfThenElse(data(condition), process(then), process(else_))
        }
        ProcessExpression::Allow(set, body) => ProcessExpression::Allow(set.clone(), process(body)),
        ProcessExpression::Block(set, body) => ProcessExpression::Block(set.clone(), process(body)),
        ProcessExpression::Hide(set, body) => ProcessExpression::Hide(set.clone(), process(body)),
        ProcessExpression::Rename(set, body) => ProcessExpression::Rename(set.clone(), process(body)),
        ProcessExpression::Comm(set, body) => ProcessExpression::Comm(set.clone(), process(body)),
        ProcessExpression::At(body, time) => ProcessExpression::At(process(body), data(time)),
    }
}

/// The data expression `expr` with the free occurrences of the variables of `values` replaced by
/// their values, see [substitute].
fn substitute_data(expr: &DataExpressionRef<'_>, values: &Values) -> DataExpression {
    match expr.kind() {
        DataExpressionKind::Variable(variable) => values
            .get(&variable.protect())
            .cloned()
            .unwrap_or_else(|| expr.protect()),
        DataExpressionKind::FunctionSymbol(_) | DataExpressionKind::MachineNumber(_) => expr.protect(),
        DataExpressionKind::Application(application) => {
            let head = substitute_data(&DataExpressionRef::from(application.arg(0)), values);
            let arguments: Vec<DataExpression> = application
                .data_arguments()
                .map(|argument| substitute_data(&DataExpressionRef::from(argument), values))
                .collect();
            DataApplication::with_args(&head, &arguments).into()
        }
        DataExpressionKind::Abstraction(abstraction) => {
            let bound: Vec<DataVariable> = abstraction.variables().iter().collect();
            let body = substitute_data(&abstraction.body(), &shadowed(values, &bound));
            DataAbstraction::new(abstraction.binder_type(), &bound, body).into()
        }
        DataExpressionKind::WhereClause(clause) => {
            let declarations: Vec<DataWhrDecl> = clause.declarations().iter().collect();
            let bound: Vec<DataVariable> = declarations
                .iter()
                .map(|declaration| declaration.variable().protect())
                .collect();
            let body = substitute_data(&clause.body(), &shadowed(values, &bound));
            let declarations: Vec<DataWhrDecl> = declarations
                .iter()
                .map(|declaration| {
                    DataWhrDecl::new(
                        declaration.variable().protect(),
                        substitute_data(&declaration.expression(), values),
                    )
                })
                .collect();
            DataWhereClause::new(body, &declarations).into()
        }
    }
}
