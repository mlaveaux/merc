use ahash::AHashMap;
use ahash::AHashSet;
use merc_data::DataExpression;
use merc_data::DataVariable;
use merc_lps::MultiAction;

use crate::LineariseOptions;
use crate::ProcessExpression;
use crate::preprocess::EquationId;
use crate::preprocess::ProcessTable;
use crate::preprocess::TableExpression;
use crate::utilities::Naming;
use crate::utilities::Simplifier;
use crate::utilities::Substitution;
use crate::utilities::process_free_variables;

/// A process instance `P(e₁, …, eₙ)` of the equation with id `process`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Call<P = EquationId> {
    pub process: P,
    pub arguments: Vec<DataExpression>,
}

impl<P> Call<P> {
    /// The instance `process(arguments)`.
    pub fn new(process: P, arguments: Vec<DataExpression>) -> Self {
        Self { process, arguments }
    }

    /// This instance of the equation with id `process` instead.
    pub fn with_process<Q>(self, process: Q) -> Call<Q> {
        Call::new(process, self.arguments)
    }
}

/// The first step of a pre-GNF summand.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Head {
    MultiAction(MultiAction),
    Call(Call),
}

/// A summand `Σ d. c -> h . P₁(…) . … . Pₙ(…)`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PreGnfSummand {
    pub summation_variables: Vec<DataVariable>,
    pub condition: DataExpression,
    pub head: Head,
    pub tail: Vec<Call>,
}

/// An equation whose body is the choice between its summands, or `delta` without summands.
#[derive(Clone, Debug)]
pub struct PreGnfEquation {
    pub name: String,
    pub parameters: Vec<DataVariable>,
    pub summands: Vec<PreGnfSummand>,
}

/// The equations in pre-GNF, indexed by [EquationId].
#[derive(Clone, Debug)]
pub struct PreGnfSpecification {
    pub equations: Vec<PreGnfEquation>,
}

/// Brings every equation of the hygienic `table` into pre-GNF.
///
/// - `c -> p <> q` becomes `c -> p + !c -> q`, and nested conditions are conjoined.
/// - Sums move outward, which hygiene makes sound.
/// - With [LineariseOptions::distribute_conditions], `p . (c -> q <> r)` becomes
///   `c -> p . q + !c -> p . r`, recursively, and `p . (c -> q)` becomes
///   `c -> p . q + !c -> p . delta`, as `mcrl22lps` does. The condition does not change while
///   `p` runs, since `p` binds no variable that occurs in it, so this keeps the behaviour, and
///   branches that are process instances need no fresh equation.
/// - Every right operand of `.` that is not a process instance becomes a fresh equation. Its
///   parameters are the variables that occur free in it with
///   [LineariseOptions::minimal_fresh_parameters], and every variable in scope otherwise, as in
///   the book. With [LineariseOptions::share_fresh_equations], equal operands share one equation.
/// - `delta` summands are dropped: without time they do not contribute to the behaviour.
///
/// This is FSAlib's `toPreGNFSpecWith`, which is proved bisimilar to its input
/// (`toPreGNFWith_bisimilar`). Its parameter selection `sel` is `fun scope _ => scope`, every
/// variable in scope, without [LineariseOptions::minimal_fresh_parameters], and the variables
/// that occur, as `toPreGNF'`, with it. FSAlib keeps the `delta` summands and removes them from
/// the linear process (`LPS.deltaElim`); dropping them here is sound for the same reason,
/// `deltaElim_tickBisimilar`: without time a `delta` summand has no transitions.
///
/// Phase 6 of the linearisation.
///
/// # Preconditions
///
/// `table` satisfies the postcondition of [make_hygienic](crate::preprocess::make_hygienic) for
/// `globals`, and its bodies are sequential terms.
///
/// # Postconditions
///
/// Every equation of the result is in pre-GNF, and the equations of `table` keep their indices
/// and behaviour; fresh equations follow them.
pub fn to_pre_gnf(
    table: ProcessTable,
    globals: &[DataVariable],
    options: &LineariseOptions,
    simplifier: Simplifier,
) -> PreGnfSpecification {
    let mut normaliser = Normaliser {
        table,
        globals: globals.iter().cloned().collect(),
        options,
        fresh: AHashMap::new(),
        scope: Vec::new(),
        simplifier,
    };

    // The table grows while it is normalised.
    let mut equations = Vec::new();
    while equations.len() < normaliser.table.equations.len() {
        let equation = normaliser.table.equations[equations.len()].clone();
        normaliser.scope.clone_from(&equation.parameters);
        let summands = normaliser.normalise(&equation.body, &equation.name);
        equations.push(PreGnfEquation {
            name: equation.name,
            parameters: equation.parameters,
            summands,
        });
    }

    PreGnfSpecification { equations }
}

/// Replaces every instance in a tail of `spec` by the instance that it forwards to (see
/// [forward]), so that an equation whose body is an instance, such as `S = RM(bit0)`, does not
/// become a control state of its own with a copy of the summands of the equation it calls.
///
/// This is sound since `P(g)` and `Q(e[d := g])` have the same behaviour when `P(d) = Q(e)`: it
/// is an instance of the equation of `P`. The instances at the heads of the summands are kept, so
/// guardedness is decided as before.
///
/// Phase 6 of the linearisation, with [LineariseOptions::forward_instances].
pub fn forward_instances(mut spec: PreGnfSpecification, names: &mut Naming) -> PreGnfSpecification {
    // The tails are computed before any is replaced, so that every instance is forwarded with
    // the equations of `spec` as they are.
    let mut tails = Vec::new();
    for equation in &spec.equations {
        for summand in &equation.summands {
            let mut tail = Vec::with_capacity(summand.tail.len());
            for call in &summand.tail {
                tail.push(forward(&spec, call.clone(), names));
            }
            tails.push(tail);
        }
    }
    for (summand, tail) in spec
        .equations
        .iter_mut()
        .flat_map(|equation| equation.summands.iter_mut())
        .zip(tails)
    {
        summand.tail = tail;
    }
    spec
}

/// The instance that `call` forwards to: while the equation of the instance is `P(d) = Q(e)`,
/// whose only summand is `true -> Q(e)`, the instance `Q(e[d := g])` of the next equation, with
/// the arguments `g` of the instance for the parameters `d`. An instance on a cycle of such
/// equations, which is unguarded, is returned as it is, so that Phase 7 reports the cycle.
pub fn forward(spec: &PreGnfSpecification, call: Call, names: &mut Naming) -> Call {
    let mut visited = AHashSet::new();
    let mut forwarded = call.clone();
    while let Some(next) = forwarding(&spec.equations[forwarded.process]) {
        if !visited.insert(forwarded.process) {
            return call;
        }
        let sigma = Substitution::from_pairs(
            &spec.equations[forwarded.process].parameters,
            forwarded.arguments.iter().cloned(),
        );
        forwarded = Call::new(next.process, sigma.apply_all(&next.arguments, names));
    }
    forwarded
}

/// The instance `Q(e)` when `equation` is `P(d) = Q(e)`: its only summand is `true -> Q(e)`,
/// without summation variables and tail.
fn forwarding(equation: &PreGnfEquation) -> Option<&Call> {
    match equation.summands.as_slice() {
        [summand] if summand.summation_variables.is_empty() && summand.tail.is_empty() => match &summand.head {
            Head::Call(call) if summand.condition == DataExpression::bool_literal(true) => Some(call),
            _ => None,
        },
        _ => None,
    }
}

/// The normalisation of the bodies of one table into pre-GNF.
struct Normaliser<'a> {
    table: ProcessTable,
    globals: AHashSet<DataVariable>,
    options: &'a LineariseOptions,
    /// The fresh equation for every right operand of `.` and its parameters, when they are shared.
    fresh: AHashMap<(TableExpression, Vec<DataVariable>), EquationId>,
    /// The parameters of the equation and the summation variables that are in scope.
    scope: Vec<DataVariable>,
    simplifier: Simplifier,
}

impl Normaliser<'_> {
    /// The summands of `expr`, which occurs in the equation `origin`.
    fn normalise(&mut self, expr: &TableExpression, origin: &str) -> Vec<PreGnfSummand> {
        let summand = |head| PreGnfSummand {
            summation_variables: Vec::new(),
            condition: DataExpression::bool_literal(true),
            head,
            tail: Vec::new(),
        };

        match expr {
            ProcessExpression::Action(_) | ProcessExpression::Tau | ProcessExpression::Sync(..) => {
                let mut actions = Vec::new();
                collect_actions(expr, &mut actions);
                vec![summand(Head::MultiAction(MultiAction::untimed(actions)))]
            }
            ProcessExpression::Instance(process, arguments) => {
                vec![summand(Head::Call(Call::new(*process, arguments.clone())))]
            }
            ProcessExpression::Delta => Vec::new(),
            ProcessExpression::Sum(variables, body) => {
                let depth = self.scope.len();
                self.scope.extend(variables.iter().cloned());
                let mut summands = self.normalise(body, origin);
                self.scope.truncate(depth);
                for summand in &mut summands {
                    summand.summation_variables.splice(0..0, variables.iter().cloned());
                }
                summands
            }
            ProcessExpression::Choice(lhs, rhs) => {
                let mut summands = self.normalise(lhs, origin);
                summands.extend(self.normalise(rhs, origin));
                summands
            }
            ProcessExpression::IfThen(condition, then) => self.guarded(condition, then, origin),
            ProcessExpression::IfThenElse(condition, then, else_) => {
                let negation = self.simplifier.not(condition);
                let mut summands = self.guarded(condition, then, origin);
                summands.extend(self.guarded(&negation, else_, origin));
                summands
            }
            ProcessExpression::Seq(lhs, rhs) if self.options.distribute_conditions && is_conditional(rhs) => {
                let mut branches = Vec::new();
                self.branches(&DataExpression::bool_literal(true), rhs, &mut branches);
                let calls: Vec<(DataExpression, Call)> = branches
                    .into_iter()
                    .map(|(condition, branch)| (condition, self.call(&branch, origin)))
                    .collect();
                let left = self.normalise(lhs, origin);
                let simplifier = self.simplifier;
                calls
                    .into_iter()
                    .flat_map(|(condition, call)| {
                        left.iter().map(move |summand| {
                            let mut summand = summand.clone();
                            summand.condition = simplifier.and(&summand.condition, &condition);
                            summand.tail.push(call.clone());
                            summand
                        })
                    })
                    .collect()
            }
            ProcessExpression::Seq(lhs, rhs) => {
                let call = self.call(rhs, origin);
                let mut summands = self.normalise(lhs, origin);
                for summand in &mut summands {
                    summand.tail.push(call.clone());
                }
                summands
            }
            _ => unreachable!("check_fragment rejects {expr:?}"),
        }
    }

    /// Appends to `branches` every branch of the conditional `expr` under `condition`, with the
    /// condition under which it is taken: the branches of `c -> p <> q` are those of `p` under
    /// `condition && c` and those of `q` under `condition && !c`, `c -> p` has `delta` as its
    /// second branch, and any other expression is a branch of its own.
    fn branches(
        &self,
        condition: &DataExpression,
        expr: &TableExpression,
        branches: &mut Vec<(DataExpression, TableExpression)>,
    ) {
        match expr {
            ProcessExpression::IfThen(c, then) => {
                self.branches(&self.simplifier.and(condition, c), then, branches);
                branches.push((
                    self.simplifier.and(condition, &self.simplifier.not(c)),
                    ProcessExpression::Delta,
                ));
            }
            ProcessExpression::IfThenElse(c, then, else_) => {
                self.branches(&self.simplifier.and(condition, c), then, branches);
                self.branches(
                    &self.simplifier.and(condition, &self.simplifier.not(c)),
                    else_,
                    branches,
                );
            }
            _ => branches.push((condition.clone(), expr.clone())),
        }
    }

    /// The summands of `condition -> expr`.
    ///
    /// A summand whose condition becomes `false` is kept, as in FSAlib's `norm`, so that the
    /// instances at the heads of the summands, and with them guardedness, do not depend on how far
    /// the conditions are simplified. Phase 7 drops it.
    fn guarded(&mut self, condition: &DataExpression, expr: &TableExpression, origin: &str) -> Vec<PreGnfSummand> {
        let mut summands = self.normalise(expr, origin);
        for summand in &mut summands {
            summand.condition = self.simplifier.and(condition, &summand.condition);
        }
        summands
    }

    /// A process instance that behaves as `expr`: `expr` itself if it is one, and otherwise an
    /// instance of a fresh equation with body `expr`.
    fn call(&mut self, expr: &TableExpression, origin: &str) -> Call {
        if let ProcessExpression::Instance(process, arguments) = expr {
            return Call::new(*process, arguments.clone());
        }

        // The parameters in scope that occur in `expr`, in the order of the scope, as FSAlib's
        // `toPreGNF'`; or all of them, as the book's `toPreGNF`.
        let parameters: Vec<DataVariable> = if self.options.minimal_fresh_parameters {
            let mut free = AHashSet::new();
            process_free_variables(expr, &mut free);
            debug_assert!(
                free.iter()
                    .all(|variable| self.globals.contains(variable) || self.scope.contains(variable)),
                "a free variable of {expr:?} is neither global nor in scope"
            );
            self.scope
                .iter()
                .filter(|variable| free.contains(*variable))
                .cloned()
                .collect()
        } else {
            self.scope.clone()
        };

        let key = (expr.clone(), parameters.clone());
        let shared = self
            .options
            .share_fresh_equations
            .then(|| self.fresh.get(&key).copied())
            .flatten();
        let process = match shared {
            Some(process) => process,
            None => {
                let name = format!("{origin}_{}", self.table.equations.len());
                let process = self.table.add_fresh(name, parameters.clone(), expr.clone());
                self.fresh.insert(key, process);
                process
            }
        };

        Call::new(process, parameters.into_iter().map(DataExpression::from).collect())
    }
}

/// Returns true iff `expr` is `c -> p` or `c -> p <> q`.
fn is_conditional(expr: &TableExpression) -> bool {
    matches!(expr, ProcessExpression::IfThen(..) | ProcessExpression::IfThenElse(..))
}

/// Appends the actions of the multi-action `expr` to `actions`.
fn collect_actions(expr: &TableExpression, actions: &mut Vec<merc_lps::Action>) {
    match expr {
        ProcessExpression::Action(action) => actions.push(action.clone()),
        ProcessExpression::Tau => {}
        ProcessExpression::Sync(lhs, rhs) => {
            collect_actions(lhs, actions);
            collect_actions(rhs, actions);
        }
        _ => unreachable!("check_fragment only allows | between multi-actions"),
    }
}

#[cfg(test)]
mod tests {
    use super::Head;
    use super::forward_instances;
    use super::to_pre_gnf;
    use crate::LineariseOptions;
    use crate::test_utilities::table;
    use crate::utilities::Naming;
    use crate::utilities::Simplifier;

    /// The number of equations of the pre-GNF of `text`, and the number of summands of `P`.
    fn shape(text: &str, options: &LineariseOptions, simplifier: Simplifier) -> (usize, usize) {
        let (spec, table) = table(text);
        let pre_gnf = to_pre_gnf(table, &spec.global_variables, options, simplifier);
        let p = pre_gnf
            .equations
            .iter()
            .find(|equation| equation.name == "P")
            .expect("P is reachable");
        (pre_gnf.equations.len(), p.summands.len())
    }

    /// The right operand `c . P` becomes a fresh equation. The `else` branch is kept under the
    /// condition `!true`, also when that is simplified to `false`, as FSAlib's `norm` keeps it, so
    /// that guardedness does not depend on simplification; Phase 7 drops it.
    #[test]
    #[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
    fn test_conditions_and_fresh_equations() {
        let text = "act a, b, c; proc P = (true -> a <> b) . c . P; init P;";
        let options = LineariseOptions::default();
        assert_eq!(shape(text, &options, Simplifier::Syntactic), (3, 2));
        assert_eq!(shape(text, &options, Simplifier::None), (3, 2));
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_equal_right_operands_share_an_equation() {
        let text = "act a, b; proc P = a . (b . P) + a . (b . P); init P;";
        let unshared = LineariseOptions {
            share_fresh_equations: false,
            ..LineariseOptions::default()
        };
        assert_eq!(shape(text, &LineariseOptions::default(), Simplifier::Syntactic), (3, 2));
        assert_eq!(shape(text, &unshared, Simplifier::Syntactic), (4, 2));
    }

    /// The left operand of `.` is distributed over a conditional right operand, so that its
    /// branches, which are instances, need no fresh equation; `c -> q` has `delta` as its second
    /// branch, which gets one.
    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_conditions_are_distributed_over_the_left_operand() {
        let undistributed = LineariseOptions {
            distribute_conditions: false,
            ..LineariseOptions::default()
        };
        let both = "act a, b; proc P(n: Nat) = a . ((n > 0) -> P(n) <> Q); Q = b . Q; init P(1);";
        let (equations, _) = shape(both, &undistributed, Simplifier::Syntactic);
        assert_eq!(shape(both, &undistributed, Simplifier::Syntactic), (equations, 1));
        assert_eq!(
            shape(both, &LineariseOptions::default(), Simplifier::Syntactic),
            (equations - 1, 2)
        );

        let then = "act a, b; proc P(n: Nat) = (a + b) . ((n > 0) -> P(n)); init P(1);";
        let (equations, _) = shape(then, &undistributed, Simplifier::Syntactic);
        assert_eq!(shape(then, &undistributed, Simplifier::Syntactic), (equations, 2));
        assert_eq!(
            shape(then, &LineariseOptions::default(), Simplifier::Syntactic),
            (equations, 4)
        );
    }

    /// The parameters of the fresh equations of `text`, in the order in which they were made.
    fn fresh_parameters(text: &str, options: &LineariseOptions) -> Vec<Vec<String>> {
        let (spec, table) = table(text);
        let original = table.equations.len();
        let pre_gnf = to_pre_gnf(table, &spec.global_variables, options, Simplifier::Syntactic);
        pre_gnf.equations[original..]
            .iter()
            .map(|equation| {
                equation
                    .parameters
                    .iter()
                    .map(|parameter| parameter.name().to_string())
                    .collect()
            })
            .collect()
    }

    /// Groote and Mousavi, Ex. 10.2.2, as in FSAlib's `ex1022_fresh`: in `X = a . (X + Y)` the
    /// right operand `X + Y` gets one fresh equation.
    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_book_example_10_2_2_has_one_fresh_equation() {
        let text = "act a, b; proc X = a . (X + Y); Y = b . Y; init X;";
        assert_eq!(
            fresh_parameters(text, &LineariseOptions::default()),
            [Vec::<String>::new()]
        );
    }

    /// In `X(e0) = sum e1 . a(e1) . (b(e1) . X(e1))`, the fresh equation for `b(e1) . X(e1)`
    /// has every variable in scope as a parameter, as in the book and FSAlib's `paramEqn_book`,
    /// or only those that occur in it, as in FSAlib's `toPreGNF'` and `paramEqn_fv`.
    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_parameters_of_fresh_equations() {
        let text = "act a, b: Nat; proc X(e0: Nat) = sum e1: Nat . a(e1) . (b(e1) . X(e1)); init X(0);";
        let book = LineariseOptions {
            minimal_fresh_parameters: false,
            ..LineariseOptions::default()
        };
        assert_eq!(fresh_parameters(text, &book), [["e0", "e1"]]);
        assert_eq!(fresh_parameters(text, &LineariseOptions::default()), [["e1"]]);
    }

    /// The tail instances of `P` after [forward_instances], as `name(arguments)`.
    fn forwarded_tails(text: &str) -> Vec<String> {
        let (spec, table) = table(text);
        let mut names = Naming::new(&spec);
        let pre_gnf = to_pre_gnf(
            table,
            &spec.global_variables,
            &LineariseOptions::default(),
            Simplifier::Syntactic,
        );
        let pre_gnf = forward_instances(pre_gnf, &mut names);
        let p = pre_gnf
            .equations
            .iter()
            .find(|equation| equation.name == "P")
            .expect("P is reachable");
        p.summands
            .iter()
            .flat_map(|summand| &summand.tail)
            .map(|call| {
                let arguments: Vec<String> = call.arguments.iter().map(|argument| argument.to_string()).collect();
                format!("{}({})", pre_gnf.equations[call.process].name, arguments.join(", "))
            })
            .collect()
    }

    /// The tail `S(n)` is forwarded through `S(m) = R(m, m)` and `R(k, l) = Q(k + l)` to
    /// `Q(n + n)`, with the arguments substituted at every step.
    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_instances_are_forwarded_through_equations_that_only_call() {
        let text = "act a: Nat;             proc P(n: Nat) = a(n) . S(n);             S(m: Nat) = R(m, m);             R(k: Nat, l: Nat) = Q(k + l);             Q(i: Nat) = a(i) . P(i);             init P(0);";
        assert_eq!(forwarded_tails(text), ["Q(+(n, n))"]);
    }

    /// An instance on an unguarded cycle of equations that only call is kept, so that Phase 7
    /// reports the cycle.
    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_unguarded_cycles_are_not_forwarded() {
        let text = "act a; proc P = a . S; S = R; R = S; init P;";
        assert_eq!(forwarded_tails(text), ["S()"]);
        let (spec, table) = table(text);
        let pre_gnf = to_pre_gnf(
            table,
            &spec.global_variables,
            &LineariseOptions::default(),
            Simplifier::Syntactic,
        );
        let s = pre_gnf
            .equations
            .iter()
            .find(|equation| equation.name == "S")
            .expect("S is reachable");
        assert!(matches!(s.summands[0].head, Head::Call(_)));
    }
}
