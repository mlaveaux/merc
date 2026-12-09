use merc_aterm::ATermString;

use crate::CommunicationExpression;
use crate::LinearisationError;
use crate::MultiActionName;
use crate::ProcessExpression;
use crate::RenameExpression;
use crate::preprocess::EquationId;
use crate::preprocess::ProcessTable;
use crate::preprocess::TableExpression;
use crate::process::for_each_subexpression;
use crate::utilities::Naming;
use crate::utilities::Substitution;

/// The operators on processes above the sequential processes of a specification, which Phase 10
/// applies to their linear processes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParallelTerm {
    /// A sequential process expression: its instances are of sequential equations, and it has no
    /// free variables except global ones.
    Component(TableExpression),
    Merge(Box<ParallelTerm>, Box<ParallelTerm>),
    Comm(Vec<CommunicationExpression>, Box<ParallelTerm>),
    Allow(Vec<MultiActionName>, Box<ParallelTerm>),
    Block(Vec<ATermString>, Box<ParallelTerm>),
    Hide(Vec<ATermString>, Box<ParallelTerm>),
    Rename(Vec<RenameExpression>, Box<ParallelTerm>),
}

/// The operators above the sequential processes of `table`, from `init`.
///
/// An equation is *parallel* when its body is an operator of [ParallelTerm], or an instance of a
/// parallel equation; every other equation is *sequential*. The instances of parallel equations
/// are inlined, so the result only refers to sequential equations.
///
/// Fails with [LinearisationError::ParallelInSequentialContext] when a parallel operator or an
/// instance of a parallel equation occurs under a sequential operator, as in `a . (P || Q)`,
/// and with [LinearisationError::Unguarded] when parallel equations instantiate each other
/// without a sequential process in between, as in `P = hide({a}, P)`.
///
/// Phase 4 of the linearisation.
///
/// # Preconditions
///
/// `table` contains only the operators that [check_fragment](crate::preprocess::check_fragment)
/// accepts.
///
/// # Postconditions
///
/// Every component of the result is a sequential term over the sequential equations of `table`,
/// and the result has the behaviour of `init`. A sequential term is one of FSAlib's
/// `ProcExpr.IsSequential`, extended with `tau` and the synchronisation of multi-actions, which
/// FSAlib counts as multi-actions.
pub fn classify(table: &ProcessTable, names: &mut Naming) -> Result<ParallelTerm, LinearisationError> {
    let parallel = parallel_equations(table);

    for (id, equation) in table.equations.iter().enumerate() {
        if !parallel[id] && has_parallel_subexpression(&equation.body, &parallel) {
            return Err(LinearisationError::ParallelInSequentialContext {
                process: equation.name.clone(),
            });
        }
    }

    let mut classifier = Classifier {
        table,
        parallel: &parallel,
        names,
        inlined: vec![table.init],
    };
    classifier.term(&table.equations[table.init].body)
}

/// Whether every equation of `table` is parallel: the least fixpoint, so that `P = Q; Q = P`
/// is sequential (and unguarded).
fn parallel_equations(table: &ProcessTable) -> Vec<bool> {
    let mut parallel = vec![false; table.equations.len()];
    let mut changed = true;
    while changed {
        changed = false;
        for (id, equation) in table.equations.iter().enumerate() {
            if !parallel[id] && is_parallel(&equation.body, &parallel) {
                parallel[id] = true;
                changed = true;
            }
        }
    }
    parallel
}

/// Returns true iff `expr` is an operator of [ParallelTerm], or an instance of a parallel
/// equation.
fn is_parallel(expr: &TableExpression, parallel: &[bool]) -> bool {
    match expr {
        ProcessExpression::Allow(..)
        | ProcessExpression::Block(..)
        | ProcessExpression::Hide(..)
        | ProcessExpression::Rename(..)
        | ProcessExpression::Comm(..)
        | ProcessExpression::Merge(..)
        | ProcessExpression::LeftMerge(..) => true,
        ProcessExpression::Instance(process, _) => parallel[*process],
        _ => false,
    }
}

/// Returns true iff `expr`, or a process expression in it, is parallel.
fn has_parallel_subexpression(expr: &TableExpression, parallel: &[bool]) -> bool {
    let mut found = false;
    for_each_subexpression(expr, &mut |expr| found |= is_parallel(expr, parallel));
    found
}

/// The inlining of the parallel equations of one table, from `init`.
struct Classifier<'a> {
    table: &'a ProcessTable,
    parallel: &'a [bool],
    names: &'a mut Naming,
    /// The parallel equations whose bodies are being inlined, innermost last.
    inlined: Vec<EquationId>,
}

impl Classifier<'_> {
    /// The parallel term of `expr`, which occurs in the parallel equation that was inlined last.
    fn term(&mut self, expr: &TableExpression) -> Result<ParallelTerm, LinearisationError> {
        let term = match expr {
            ProcessExpression::Allow(set, body) => ParallelTerm::Allow(set.clone(), Box::new(self.term(body)?)),
            ProcessExpression::Block(set, body) => ParallelTerm::Block(set.clone(), Box::new(self.term(body)?)),
            ProcessExpression::Hide(set, body) => ParallelTerm::Hide(set.clone(), Box::new(self.term(body)?)),
            ProcessExpression::Rename(set, body) => ParallelTerm::Rename(set.clone(), Box::new(self.term(body)?)),
            ProcessExpression::Comm(set, body) => ParallelTerm::Comm(set.clone(), Box::new(self.term(body)?)),
            ProcessExpression::Merge(lhs, rhs) => {
                ParallelTerm::Merge(Box::new(self.term(lhs)?), Box::new(self.term(rhs)?))
            }
            ProcessExpression::Instance(process, arguments) if self.parallel[*process] => {
                if let Some(start) = self.inlined.iter().position(|id| id == process) {
                    return Err(LinearisationError::Unguarded {
                        cycle: self.inlined[start..]
                            .iter()
                            .map(|id| self.table.equations[*id].name.clone())
                            .collect(),
                    });
                }

                let equation = &self.table.equations[*process];
                let body = Substitution::from_pairs(&equation.parameters, arguments.iter().cloned())
                    .apply_process(&equation.body, self.names);
                self.inlined.push(*process);
                let term = self.term(&body)?;
                self.inlined.pop();
                term
            }
            _ if has_parallel_subexpression(expr, self.parallel) => {
                let innermost = self.inlined.last().expect("init is always inlined");
                return Err(LinearisationError::ParallelInSequentialContext {
                    process: self.table.equations[*innermost].name.clone(),
                });
            }
            _ => ParallelTerm::Component(expr.clone()),
        };
        Ok(term)
    }
}

#[cfg(test)]
mod tests {
    use super::ParallelTerm;
    use super::classify;
    use crate::LinearisationError;
    use crate::ProcessExpression;
    use crate::test_utilities::table;
    use crate::utilities::Naming;

    #[test]
    #[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
    fn test_parallel_equations_are_inlined() {
        let (spec, table) = table("act a, b; proc P(n: Nat) = hide({a}, Q(n)); Q(n: Nat) = a . b . Q(n); init P(1);");
        let term = classify(&table, &mut Naming::new(&spec)).expect("P is guarded");

        let ParallelTerm::Hide(labels, component) = term else {
            panic!("expected hide, got {term:?}");
        };
        assert_eq!(labels.len(), 1);
        let ParallelTerm::Component(ProcessExpression::Instance(process, arguments)) = *component else {
            panic!("expected a component, got {component:?}");
        };
        assert_eq!(table.equations[process].name, "Q");
        assert_eq!(arguments.len(), 1);
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_parallel_cycle_is_unguarded() {
        let (spec, table) = table("act a; proc P = hide({a}, P); init P;");
        assert_eq!(
            classify(&table, &mut Naming::new(&spec)),
            Err(LinearisationError::Unguarded {
                cycle: vec!["P".to_string()]
            })
        );
    }
}
