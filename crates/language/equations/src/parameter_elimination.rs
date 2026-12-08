use ahash::AHashSet;
use log::info;
use merc_data::DataExpression;
use merc_data::DataVariable;
use merc_data::free_variables;

use crate::Arguments;
use crate::EquationIndex;
use crate::ParameterisedSystem;
use crate::Visitor;

/// Removes the parameters that the solution or the behaviour of `system` does not depend on, as
/// mCRL2's `lpsparelm`, `pbesparelm` and `presparelm`. Returns the removed parameters of every
/// equation.
///
/// Parameter `j` of equation `X` is used when it occurs free in an observed data expression or a
/// guard of the right-hand side of `X`, or in the argument at position `k` of an instantiation of
/// `Y` in it whose parameter `k` is used. An argument that keeps the value of parameter `k` of
/// the equation itself makes parameter `k` depend on itself. The used parameters are the least
/// such set, and the others are removed, with their arguments.
///
/// A bound variable with the name and sort of a parameter is the same variable for
/// [free_variables], so its occurrences make that parameter used. That only keeps a parameter.
pub fn remove_unused_parameters<S: ParameterisedSystem>(system: &mut S) -> Vec<Vec<DataVariable>> {
    let equations = system.num_equations();

    // The parameters that are observed, and the dependencies `(X, j)` of every parameter `(Y, k)`.
    let mut used: Vec<Vec<bool>> = (0..equations)
        .map(|equation| vec![false; system.parameters(EquationIndex::new(equation)).len()])
        .collect();
    let mut dependencies: Vec<Vec<Vec<(usize, usize)>>> = used
        .iter()
        .map(|parameters| vec![Vec::new(); parameters.len()])
        .collect();
    for (equation, observed) in used.iter_mut().enumerate() {
        let index = EquationIndex::new(equation);
        let mut collector = Collector {
            observed: AHashSet::new(),
            arguments: Vec::new(),
        };
        system.visit(index, &mut collector);

        let parameters = system.parameters(index);
        for (position, parameter) in parameters.iter().enumerate() {
            if collector.observed.contains(parameter) {
                observed[position] = true;
            }
        }
        for (target, position, variables) in collector.arguments {
            match variables {
                Read::Variables(variables) => {
                    for (source, parameter) in parameters.iter().enumerate() {
                        if variables.contains(parameter) {
                            dependencies[target][position].push((equation, source));
                        }
                    }
                }
                Read::Unchanged => dependencies[target][position].push((equation, position)),
            }
        }
    }

    // The least fixpoint, by a work list of the parameters that became used.
    let mut pending: Vec<(usize, usize)> = used
        .iter()
        .enumerate()
        .flat_map(|(equation, parameters)| {
            parameters
                .iter()
                .enumerate()
                .filter(|(_, used)| **used)
                .map(move |(position, _)| (equation, position))
        })
        .collect();
    while let Some((equation, position)) = pending.pop() {
        for &(source, parameter) in &dependencies[equation][position] {
            if !used[source][parameter] {
                used[source][parameter] = true;
                pending.push((source, parameter));
            }
        }
    }

    let mut removed = Vec::with_capacity(equations);
    for (equation, keep) in used.iter().enumerate() {
        let index = EquationIndex::new(equation);
        let unused: Vec<DataVariable> = system
            .parameters(index)
            .iter()
            .zip(keep)
            .filter(|(_, keep)| !**keep)
            .map(|(parameter, _)| parameter.clone())
            .collect();
        if !unused.is_empty() {
            system.retain_parameters(index, keep);
        }
        removed.push(unused);
    }

    info!(
        "Parameter elimination removed {} parameter(s)",
        removed.iter().map(Vec::len).sum::<usize>()
    );
    removed
}

/// What the argument at one position of an instantiation reads.
enum Read {
    /// The free variables of the argument.
    Variables(AHashSet<DataVariable>),
    /// The parameter at the same position keeps its value.
    Unchanged,
}

/// Collects the free variables of the observed expressions and guards, and what every argument
/// reads.
struct Collector {
    observed: AHashSet<DataVariable>,
    arguments: Vec<(usize, usize, Read)>,
}

impl Visitor for Collector {
    fn observe(&mut self, expression: &DataExpression) {
        free_variables(expression, &mut self.observed);
    }

    fn instantiation(
        &mut self,
        guards: &[DataExpression],
        _bound: &[DataVariable],
        target: EquationIndex,
        arguments: Arguments<'_>,
    ) {
        for guard in guards {
            free_variables(guard, &mut self.observed);
        }
        for position in 0..arguments.len() {
            let read = match arguments.get(position) {
                Some(argument) => {
                    let mut variables = AHashSet::new();
                    free_variables(argument, &mut variables);
                    Read::Variables(variables)
                }
                None => Read::Unchanged,
            };
            self.arguments.push((target.value(), position, read));
        }
    }
}
