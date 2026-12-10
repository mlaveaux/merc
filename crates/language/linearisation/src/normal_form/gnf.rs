use ahash::AHashSet;
use merc_data::DataExpression;
use merc_data::DataVariable;
use merc_lps::MultiAction;

use crate::LinearisationError;
use crate::LineariseOptions;
use crate::normal_form::Call;
use crate::normal_form::Head;
use crate::normal_form::PreGnfSpecification;
use crate::normal_form::PreGnfSummand;
use crate::preprocess::EquationId;
use crate::utilities::Naming;
use crate::utilities::Simplifier;
use crate::utilities::Substitution;
use crate::utilities::free_variables;

/// A summand `Σ d. c -> α . P₁(…) . … . Pₙ(…)`, whose first step is a multi-action.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct GnfSummand {
    pub summation_variables: Vec<DataVariable>,
    pub condition: DataExpression,
    pub action: MultiAction,
    pub tail: Vec<Call>,
}

impl GnfSummand {
    /// The summand `Σ summation_variables . condition -> action . tail`.
    pub fn new(
        summation_variables: Vec<DataVariable>,
        condition: DataExpression,
        action: MultiAction,
        tail: Vec<Call>,
    ) -> Self {
        Self {
            summation_variables,
            condition,
            action,
            tail,
        }
    }
}

/// An equation whose body is the choice between its summands, each of which starts with a
/// multi-action.
#[derive(Clone, Debug)]
pub struct GnfEquation {
    pub name: String,
    pub parameters: Vec<DataVariable>,
    pub summands: Vec<GnfSummand>,
}

impl GnfEquation {
    /// The equation `name(parameters) = summands₁ + … + summandsₙ`.
    pub fn new(name: String, parameters: Vec<DataVariable>, summands: Vec<GnfSummand>) -> Self {
        Self {
            name,
            parameters,
            summands,
        }
    }
}

/// The equations in GNF, indexed by [EquationId].
#[derive(Clone, Debug)]
pub struct GnfSpecification {
    pub equations: Vec<GnfEquation>,
}

/// Brings every equation into GNF, by replacing a process instance at the head of a summand by
/// the summands of that process. This terminates when every cycle of the head-call graph, which
/// has an edge from `P` to `Q` when an instance of `Q` heads a summand of `P`, has been ruled
/// out: such a cycle is reported as [LinearisationError::Unguarded].
///
/// With [LineariseOptions::memoise_gnf], every equation is brought into GNF once, after the
/// equations at the heads of its summands. Otherwise the GNF of an equation is computed again for
/// every head that calls it, as the book's procedure substitutes it again.
///
/// This is FSAlib's `toGNF`, which is proved bisimilar to its input (`GNFCorrect.lean`). The
/// unguarded cycles that are reported are those of FSAlib's `PreGNF.Spec.HeadCall`, whose
/// well-foundedness is `PreGNF.Spec.Guarded`; FSAlib shows that it follows from the guardedness of
/// the input, `ProcSpec.Guarded`, in which `tau` guards (`OccursGuarded`). Every summand counts,
/// also one whose condition is `false`, which is dropped only after its head instance has been
/// visited, so guardedness is syntactic, as in FSAlib and the toolset.
///
/// A composed summand renames the summation variables of the inner summand that clash with a
/// variable in scope of the outer one, its free variables included. FSAlib's `renameSumVars`
/// renames every one of them; both avoid capture, and with hygienic input the clashing ones are
/// the only ones that need a new name.
///
/// Phase 7 of the linearisation.
///
/// # Preconditions
///
/// Every equation of `spec` is in pre-GNF, and its variables are hygienic.
///
/// # Postconditions
///
/// Every equation of the result is in GNF and has the same behaviour as in `spec`, or the error
/// names a cycle of unguarded instances.
pub fn to_gnf(
    spec: PreGnfSpecification,
    globals: &[DataVariable],
    options: &LineariseOptions,
    names: &mut Naming,
    simplifier: Simplifier,
) -> Result<GnfSpecification, LinearisationError> {
    let mut gnf = Gnf {
        spec: &spec,
        globals,
        memoise: options.memoise_gnf,
        names,
        simplifier,
        state: vec![State::Pending; spec.equations.len()],
        stack: Vec::new(),
    };

    let mut equations = Vec::with_capacity(spec.equations.len());
    for (process, equation) in spec.equations.iter().enumerate() {
        equations.push(GnfEquation::new(
            equation.name.clone(),
            equation.parameters.clone(),
            gnf.visit(EquationId::new(process))?,
        ));
    }
    Ok(GnfSpecification { equations })
}

/// Where the computation of the GNF of an equation is.
#[derive(Clone)]
enum State {
    Pending,
    InProgress,
    Done(Vec<GnfSummand>),
}

/// The depth-first computation of the GNF of every equation.
struct Gnf<'a> {
    spec: &'a PreGnfSpecification,
    globals: &'a [DataVariable],
    /// Whether the GNF of every equation is kept once it has been computed.
    memoise: bool,
    names: &'a mut Naming,
    simplifier: Simplifier,
    state: Vec<State>,
    /// The equations in progress, for the error message of an unguarded cycle.
    stack: Vec<EquationId>,
}

impl Gnf<'_> {
    /// The summands of the GNF of `process`.
    fn visit(&mut self, process: EquationId) -> Result<Vec<GnfSummand>, LinearisationError> {
        match &self.state[process] {
            State::Done(summands) => return Ok(summands.clone()),
            State::InProgress => {
                let start = self
                    .stack
                    .iter()
                    .position(|other| *other == process)
                    .expect("an equation in progress is on the stack");
                return Err(LinearisationError::Unguarded {
                    cycle: self.stack[start..]
                        .iter()
                        .map(|process| self.spec.equations[*process].name.clone())
                        .collect(),
                });
            }
            State::Pending => {}
        }

        self.state[process] = State::InProgress;
        self.stack.push(process);

        let equation = &self.spec.equations[process];
        let mut summands = Vec::new();
        for summand in &equation.summands {
            match &summand.head {
                // Pre-GNF keeps the summands with a false condition, so that the instances at
                // their heads are visited and guardedness does not depend on simplification.
                Head::MultiAction(_) if self.simplifier.is_false(&summand.condition) => {}
                Head::MultiAction(action) => summands.push(GnfSummand::new(
                    summand.summation_variables.clone(),
                    summand.condition.clone(),
                    action.clone(),
                    summand.tail.clone(),
                )),
                Head::Call(call) => {
                    for inner in &self.visit(call.process)? {
                        if let Some(composed) = self.compose(&equation.parameters, summand, call, inner) {
                            summands.push(composed);
                        }
                    }
                }
            }
        }

        self.stack.pop();
        self.state[process] = if self.memoise {
            State::Done(summands.clone())
        } else {
            State::Pending
        };
        Ok(summands)
    }

    /// The summand `Σ d, e. c && c' -> α . t' . t` of `outer = Σ d. c -> call . t` in an equation
    /// with `parameters`, and `inner = Σ e. c' -> α . t'` of the process of `call`. The variables
    /// `e` are renamed apart from the variables in scope of `outer`.
    fn compose(
        &mut self,
        parameters: &[DataVariable],
        outer: &PreGnfSummand,
        call: &Call,
        inner: &GnfSummand,
    ) -> Option<GnfSummand> {
        // The variables in scope of `outer`, and those that occur free in it, as FSAlib's
        // `composeAvoid`: a summation variable of `inner` with one of these names is renamed.
        let mut free = AHashSet::new();
        free_variables(&outer.condition, &mut free);
        for argument in call
            .arguments
            .iter()
            .chain(outer.tail.iter().flat_map(|call| &call.arguments))
        {
            free_variables(argument, &mut free);
        }
        let in_scope: AHashSet<&str> = parameters
            .iter()
            .chain(&outer.summation_variables)
            .chain(self.globals)
            .chain(&free)
            .map(DataVariable::name)
            .collect();

        let mut sigma = Substitution::from_pairs(
            &self.spec.equations[call.process].parameters,
            call.arguments.iter().cloned(),
        );
        let mut summation_variables = outer.summation_variables.clone();
        for variable in &inner.summation_variables {
            if in_scope.contains(variable.name()) {
                let fresh = self.names.variable(variable, &self.spec.equations[call.process].name);
                sigma.insert(variable.clone(), fresh.clone().into());
                summation_variables.push(fresh);
            } else {
                summation_variables.push(variable.clone());
            }
        }

        let condition = sigma.apply(&inner.condition, self.names);
        let condition = self.simplifier.and(&outer.condition, &condition);
        if self.simplifier.is_false(&condition) {
            return None;
        }

        let action = sigma.apply_multi_action(&inner.action, self.names);
        let tail = inner
            .tail
            .iter()
            .map(|call| Call::new(call.process, sigma.apply_all(&call.arguments, self.names)))
            .chain(outer.tail.iter().cloned())
            .collect();

        Some(GnfSummand::new(summation_variables, condition, action, tail))
    }
}

#[cfg(test)]
mod tests {
    use itertools::Itertools;

    use super::GnfSpecification;
    use super::to_gnf;
    use crate::LinearisationError;
    use crate::LineariseOptions;
    use crate::normal_form::to_pre_gnf;
    use crate::test_utilities::table;
    use crate::utilities::Naming;
    use crate::utilities::Simplifier;

    fn gnf(text: &str) -> Result<GnfSpecification, LinearisationError> {
        gnf_with(text, Simplifier::Syntactic)
    }

    /// The GNF of `text`, with the conditions simplified by `simplifier`.
    fn gnf_with(text: &str, simplifier: Simplifier) -> Result<GnfSpecification, LinearisationError> {
        let (spec, table) = table(text);
        let globals = &spec.global_variables;
        let options = LineariseOptions::default();
        let pre_gnf = to_pre_gnf(table, globals, &options, simplifier);
        to_gnf(pre_gnf, globals, &options, &mut Naming::new(&spec), simplifier)
    }

    #[test]
    #[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
    fn test_head_instances_are_expanded() {
        let gnf = gnf("act a, b; proc P = Q + b . P; Q = a . P; init P;").expect("P is guarded");
        let p = gnf
            .equations
            .iter()
            .find(|equation| equation.name == "P")
            .expect("P is reachable");
        assert_eq!(p.summands.len(), 2);
    }

    /// The summands of the equation `name` of `gnf`, each as its multi-action followed by the
    /// names of the equations of its tail, as in `a . X . Y`.
    fn summands(gnf: &GnfSpecification, name: &str) -> Vec<String> {
        let equation = gnf
            .equations
            .iter()
            .find(|equation| equation.name == name)
            .unwrap_or_else(|| panic!("{name} is reachable"));
        equation
            .summands
            .iter()
            .map(|summand| {
                let action = if summand.action.actions.is_empty() {
                    "tau".to_string()
                } else {
                    summand
                        .action
                        .actions
                        .iter()
                        .map(|action| action.label.name.to_string())
                        .join("|")
                };
                std::iter::once(action)
                    .chain(summand.tail.iter().map(|call| gnf.equations[call.process].name.clone()))
                    .join(" . ")
            })
            .collect()
    }

    /// Groote and Mousavi, Ex. 10.2.2, as in FSAlib's `ex1022_gnf`: in `X = a . (X + Y)`,
    /// `Y = b . Y`, the right operand `X + Y` gets a fresh equation, whose GNF is
    /// `a . (X + Y) + b . Y`.
    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_book_example_10_2_2() {
        let gnf = gnf("act a, b; proc X = a . (X + Y); Y = b . Y; init X;").expect("X is guarded");
        let fresh = &summands(&gnf, "X")[0];
        assert_eq!(summands(&gnf, "X"), std::slice::from_ref(fresh));
        let fresh = fresh.strip_prefix("a . ").expect("X starts with a");
        assert_eq!(summands(&gnf, fresh), [format!("a . {fresh}"), "b . Y".to_string()]);
        assert_eq!(summands(&gnf, "Y"), ["b . Y"]);
    }

    /// Groote and Mousavi, Ex. 10.2.3, as in FSAlib's `ex1023_guarded` and `ex1023_gnf`:
    /// `X = a . X . b + c`, `Y = X . delta` is guarded although `X` is unguarded in `Y`, and the
    /// GNF of `Y` is `a . X . B . Z + c . Z` for the fresh equations `B = b` and `Z = delta`.
    /// The book's `a . X . b` is `(a . X) . b`; mCRL2's `.` associates to the right.
    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_book_example_10_2_3() {
        let gnf = gnf("act a, b, c; proc X = (a . X) . b + c; Y = X . delta; init Y;").expect("Y is guarded");
        let x = summands(&gnf, "X");
        assert_eq!(x.len(), 2);
        let b = x[0].strip_prefix("a . X . ").expect("X starts with a . X");
        assert_eq!(x[1], "c");
        assert_eq!(summands(&gnf, b), ["b"]);

        let y = summands(&gnf, "Y");
        let z = y[1].strip_prefix("c . ").expect("the second summand of Y is c . Z");
        assert_eq!(y, [format!("a . X . {b} . {z}"), format!("c . {z}")]);
        // Without time, the deadlock summand of Z = delta is dropped.
        assert!(summands(&gnf, z).is_empty());
    }

    /// `X = tau . X` is guarded, since `tau` guards, as in FSAlib's `OccursGuarded` and in
    /// `mcrl22lps`.
    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_tau_guards() {
        let gnf = gnf("proc X = tau . X; init X;").expect("X is guarded");
        assert_eq!(summands(&gnf, "X"), ["tau . X"]);
    }

    /// `X = Y`, `Y = X` is not guarded, although neither equation is unguarded in itself: the
    /// guardedness of FSAlib's `ProcSpec.Guarded` is the well-foundedness of the unguarded
    /// calls.
    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_book_unguarded_cycle() {
        assert_eq!(
            gnf("act a; proc X = Y; Y = X; init X;").err(),
            Some(LinearisationError::Unguarded {
                cycle: vec!["X".to_string(), "Y".to_string()]
            })
        );
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_unguarded_cycle_is_reported() {
        assert_eq!(
            gnf("act a; proc P = Q + a; Q = P; init P;").err(),
            Some(LinearisationError::Unguarded {
                cycle: vec!["P".to_string(), "Q".to_string()]
            })
        );
    }

    /// Guardedness is syntactic, as FSAlib's `PreGNF.Spec.HeadCall`: an instance under the
    /// condition `false` still heads a summand, whether or not the conditions are simplified.
    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_guardedness_does_not_depend_on_simplification() {
        for simplifier in [Simplifier::None, Simplifier::Syntactic] {
            assert_eq!(
                gnf_with("act a; proc P = (false -> P) + a . P; init P;", simplifier).err(),
                Some(LinearisationError::Unguarded {
                    cycle: vec!["P".to_string()]
                }),
                "{simplifier:?}"
            );
        }
    }

    /// A summand whose condition is `false` is dropped once its head instance is visited.
    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_false_summands_are_dropped_after_the_head_instances() {
        let gnf =
            gnf("act a, b; proc P = (false -> Q) + (false -> b) + a . P; Q = a . P; init P;").expect("P is guarded");
        assert_eq!(summands(&gnf, "P"), ["a . P"]);
    }
}
