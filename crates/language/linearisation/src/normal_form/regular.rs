use std::collections::VecDeque;

use ahash::AHashMap;
use itertools::Itertools;
use merc_data::DataExpression;
use merc_data::DataVariable;
use merc_lps::MultiAction;
use merc_utilities::TagIndex;

use crate::LinearisationError;
use crate::normal_form::Call;
use crate::normal_form::GnfEquation;
use crate::normal_form::GnfSpecification;
use crate::normal_form::GnfSummand;
use crate::preprocess::EquationId;
use crate::utilities::Naming;
use crate::utilities::Substitution;

/// The tag of [StateId].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct StateTag;

/// The index of an equation in [RegularSpecification::equations], which is also its control
/// state in the linear process.
pub type StateId = TagIndex<usize, StateTag>;

/// A summand `Σ d. c -> α . P(…)`, or `Σ d. c -> α` when `next` is `None`, after which the
/// process terminates. Its instance refers to an equation by an id of type `P`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RegularSummand<P = StateId> {
    pub summation_variables: Vec<DataVariable>,
    pub condition: DataExpression,
    pub action: MultiAction,
    pub next: Option<Call<P>>,
}

impl<P> RegularSummand<P> {
    /// This summand with the process of its instance mapped by `f`.
    fn map_next<Q, F: Fn(&P) -> Q>(self, f: F) -> RegularSummand<Q> {
        RegularSummand {
            summation_variables: self.summation_variables,
            condition: self.condition,
            action: self.action,
            next: self.next.map(|call| {
                let process = f(&call.process);
                call.with_process(process)
            }),
        }
    }
}

/// An equation in regular form: every summand ends in at most one process instance.
#[derive(Clone, Debug)]
pub struct RegularEquation<P = StateId> {
    /// The name, only used for the names of fresh variables and for debugging.
    pub name: String,
    pub parameters: Vec<DataVariable>,
    pub summands: Vec<RegularSummand<P>>,
}

/// The equations that are reachable from the initial one, which is the first, in breadth-first
/// order.
#[derive(Clone, Debug)]
pub struct RegularSpecification {
    pub equations: Vec<RegularEquation>,
    /// The values of the parameters of the first equation in the initial state.
    pub initial: Vec<DataExpression>,
}

impl RegularSpecification {
    /// Returns true iff the initial values and every process instance have as many arguments as
    /// their equation has parameters, and every instance refers to an equation.
    pub fn is_consistent(&self) -> bool {
        self.equations
            .first()
            .is_some_and(|first| first.parameters.len() == self.initial.len())
            && self.equations.iter().all(|equation| {
                equation
                    .summands
                    .iter()
                    .filter_map(|summand| summand.next.as_ref())
                    .all(|call| {
                        self.equations
                            .get(call.process.value())
                            .is_some_and(|equation| equation.parameters.len() == call.arguments.len())
                    })
            })
    }
}

/// Replaces every tail `Q₁(g₁) . … . Qₙ(gₙ)` with n ≥ 2 by an instance of a fresh equation for the
/// sequence `Q₁ … Qₙ`, whose parameters are copies of the parameters of `Q₁` up to `Qₙ`. The
/// summands of that equation are those of `Q₁`, followed by `Q₂ … Qₙ`, which are regularised in
/// turn. An equation is created at most once for every sequence of processes, and more than
/// `bound` of them are reported as [LinearisationError::NotRegular].
///
/// FSAlib does not formalise this step: it linearises with a stack (`toStackLPS`), which also
/// handles the specifications that are reported here as [LinearisationError::NotRegular], such
/// as the book's Ex. 10.2.3.
///
/// Phase 8 of the linearisation.
///
/// # Preconditions
///
/// Every equation of `spec` is in GNF, and `start` has as many arguments as its equation has
/// parameters.
///
/// # Postconditions
///
/// The result has the equations that are reachable from `start`, which is a call of an equation
/// of `spec`. Every equation of the result is regular, the first is that of `start` with its
/// arguments as initial values, and the result started there has the same behaviour as `start`
/// in `spec`; or the error names the equation whose tails exceeded `bound`.
pub fn regularise(
    spec: GnfSpecification,
    start: Call,
    bound: usize,
    share: bool,
    names: &mut Naming,
) -> Result<RegularSpecification, LinearisationError> {
    debug_assert_eq!(
        start.arguments.len(),
        spec.equations[start.process].parameters.len(),
        "the start has the wrong number of arguments"
    );
    let mut regulariser = Regulariser {
        equations: spec.equations,
        sequences: AHashMap::new(),
        bound,
        share,
        names,
    };

    // The regular equation of every GNF equation that is reachable from init.
    let mut regular: AHashMap<EquationId, RegularEquation<EquationId>> = AHashMap::new();
    let mut order = Vec::new();
    let mut queue = VecDeque::from([start.process]);
    while let Some(process) = queue.pop_front() {
        if regular.contains_key(&process) {
            continue;
        }

        let equation = regulariser.equations[process].clone();
        let summands = equation
            .summands
            .iter()
            .map(|summand| {
                Ok(RegularSummand {
                    summation_variables: summand.summation_variables.clone(),
                    condition: summand.condition.clone(),
                    action: summand.action.clone(),
                    next: regulariser.next(&summand.tail, &equation.name)?,
                })
            })
            .collect::<Result<Vec<_>, LinearisationError>>()?;

        queue.extend(
            summands
                .iter()
                .filter_map(|summand| summand.next.as_ref())
                .map(|call| call.process),
        );
        order.push(process);
        regular.insert(
            process,
            RegularEquation {
                name: equation.name,
                parameters: equation.parameters,
                summands,
            },
        );
    }

    // Number the equations in the order in which they were reached.
    let index: AHashMap<EquationId, StateId> = order
        .iter()
        .enumerate()
        .map(|(index, process)| (*process, StateId::new(index)))
        .collect();
    let equations = order
        .iter()
        .map(|process| {
            let equation = regular.remove(process).expect("every reached process is regular");
            RegularEquation {
                name: equation.name,
                parameters: equation.parameters,
                summands: equation
                    .summands
                    .into_iter()
                    .map(|summand| summand.map_next(|process| index[process]))
                    .collect(),
            }
        })
        .collect();

    let regular = RegularSpecification {
        equations,
        initial: start.arguments,
    };
    debug_assert!(regular.is_consistent(), "the regular specification is not consistent");
    Ok(regular)
}

/// The regularisation of the tails of one GNF specification.
struct Regulariser<'a> {
    /// The GNF equations, followed by the equations of sequences.
    equations: Vec<GnfEquation>,
    /// The equation of every sequence of processes, with the classes of its equal arguments.
    sequences: AHashMap<(Vec<EquationId>, Vec<usize>), EquationId>,
    bound: usize,
    /// Whether equal arguments of a sequence share one parameter of its equation.
    share: bool,
    names: &'a mut Naming,
}

impl Regulariser<'_> {
    /// The single process instance that behaves as `tail`, in the equation `origin`.
    fn next(&mut self, tail: &[Call], origin: &str) -> Result<Option<Call>, LinearisationError> {
        match tail {
            [] => Ok(None),
            [call] => Ok(Some(call.clone())),
            _ => {
                let arguments: Vec<DataExpression> =
                    tail.iter().flat_map(|call| call.arguments.iter().cloned()).collect();
                // The class of every argument: the first position with an equal argument, or,
                // without sharing, its own position.
                let classes: Vec<usize> = arguments
                    .iter()
                    .enumerate()
                    .map(|(position, argument)| {
                        if self.share {
                            arguments.iter().position(|other| other == argument).unwrap_or(position)
                        } else {
                            position
                        }
                    })
                    .collect();
                let process = self.sequence(tail.iter().map(|call| call.process).collect(), classes.clone(), origin)?;
                Ok(Some(Call::new(
                    process,
                    arguments
                        .into_iter()
                        .zip(&classes)
                        .enumerate()
                        .filter(|(position, (_, class))| *position == **class)
                        .map(|(_, (argument, _))| argument)
                        .collect(),
                )))
            }
        }
    }

    /// The equation of the sequence of `processes`, whose arguments, in the order of the
    /// processes, are equal where `classes` gives them the same class: the first position with an
    /// equal argument. It has one parameter for every class, so that a value that is passed to
    /// several processes of the sequence, such as the `p` of a philosopher, stays one parameter.
    /// Sequences of the same processes with other classes get another equation, so every call
    /// keeps its meaning.
    fn sequence(
        &mut self,
        processes: Vec<EquationId>,
        classes: Vec<usize>,
        origin: &str,
    ) -> Result<EquationId, LinearisationError> {
        debug_assert!(
            classes
                .iter()
                .enumerate()
                .all(|(position, class)| *class <= position && classes[*class] == *class),
            "a class is not its first position"
        );
        let key = (processes, classes);
        if let Some(process) = self.sequences.get(&key) {
            return Ok(*process);
        }
        let (processes, classes) = key;
        if self.sequences.len() >= self.bound {
            return Err(LinearisationError::NotRegular {
                process: origin.to_string(),
                bound: self.bound,
            });
        }

        // A fresh copy of the parameter at the first position of every class, which the other
        // positions of the class share.
        let mut flat: Vec<DataVariable> = Vec::with_capacity(classes.len());
        for process in &processes {
            for parameter in self.equations[*process].parameters.clone() {
                let position = flat.len();
                let copy = if classes[position] == position {
                    self.names.variable(&parameter, &self.equations[*process].name)
                } else {
                    flat[classes[position]].clone()
                };
                flat.push(copy);
            }
        }
        let mut remaining = flat.iter().cloned();
        let copies: Vec<Vec<DataVariable>> = processes
            .iter()
            .map(|process| {
                (&mut remaining)
                    .take(self.equations[*process].parameters.len())
                    .collect()
            })
            .collect();
        let parameters: Vec<DataVariable> = flat
            .iter()
            .enumerate()
            .filter(|(position, _)| classes[*position] == *position)
            .map(|(_, copy)| copy.clone())
            .collect();

        let first = &self.equations[processes[0]];
        let sigma = Substitution::from_pairs(&first.parameters, copies[0].iter().cloned().map(DataExpression::from));
        let rest: Vec<Call> = processes[1..]
            .iter()
            .zip(&copies[1..])
            .map(|(process, copies)| Call::new(*process, copies.iter().cloned().map(DataExpression::from).collect()))
            .collect();

        let summands = first
            .summands
            .clone()
            .iter()
            .map(|summand| {
                GnfSummand::new(
                    summand.summation_variables.clone(),
                    sigma.apply(&summand.condition, self.names),
                    sigma.apply_multi_action(&summand.action, self.names),
                    summand
                        .tail
                        .iter()
                        .map(|call| Call::new(call.process, sigma.apply_all(&call.arguments, self.names)))
                        .chain(rest.iter().cloned())
                        .collect(),
                )
            })
            .collect();

        let name = processes
            .iter()
            .map(|process| self.equations[*process].name.as_str())
            .join("_");
        self.equations.push(GnfEquation::new(name, parameters, summands));
        let process = EquationId::new(self.equations.len() - 1);
        self.sequences.insert((processes, classes), process);
        Ok(process)
    }
}

#[cfg(test)]
mod tests {
    use super::regularise;
    use crate::LinearisationError;
    use crate::LineariseOptions;
    use crate::normal_form::Call;
    use crate::normal_form::to_gnf;
    use crate::normal_form::to_pre_gnf;
    use crate::test_utilities::table;
    use crate::utilities::Naming;
    use crate::utilities::Simplifier;

    /// The names of the regular equations of `text`, or the error of regularisation with `bound`.
    fn regular(text: &str, bound: usize) -> Result<Vec<String>, LinearisationError> {
        let (spec, table) = table(text);
        let start = Call::new(table.init, Vec::new());
        let globals = &spec.global_variables;
        let options = LineariseOptions::default();
        let mut names = Naming::new(&spec);
        let pre_gnf = to_pre_gnf(table, globals, &options, Simplifier::Syntactic);
        let gnf = to_gnf(pre_gnf, globals, &options, &mut names, Simplifier::Syntactic)?;
        let regular = regularise(gnf, start, bound, true, &mut names)?;
        Ok(regular.equations.into_iter().map(|equation| equation.name).collect())
    }

    /// The GNF of `P` has the tail `R . P`, which becomes an equation for the sequence.
    #[test]
    #[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
    fn test_a_sequence_becomes_an_equation() {
        let names = regular("act a, b; proc P = Q . P; Q = a . R; R = b; init P;", 10).expect("P is regular");
        assert_eq!(names[0], "init");
        assert!(names.contains(&"R_P".to_string()), "{names:?}");
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_a_growing_tail_is_not_regular() {
        assert!(matches!(
            regular("act a, b; proc P = a . P . b; init P;", 10),
            Err(LinearisationError::NotRegular { bound: 10, .. })
        ));
    }
}
