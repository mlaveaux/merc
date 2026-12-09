use std::collections::VecDeque;
use std::hash::Hash;

use ahash::AHashMap;
use merc_data::DataVariable;
use merc_utilities::TagIndex;

use crate::Mcrl2ProcessSpecification;
use crate::ProcessExpression;
use crate::process::instances;
use crate::process::instances_with_arity;
use crate::process::reindex;

/// The tag of [EquationId].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct EquationTag;

/// The index of an equation in [ProcessTable::equations].
pub type EquationId = TagIndex<usize, EquationTag>;

/// A process expression in a [ProcessTable], whose instances refer to the equations of the table.
pub type TableExpression = ProcessExpression<EquationId>;

/// A process equation in a [ProcessTable].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TableEquation {
    /// The name, only used in error messages and for debugging.
    pub name: String,
    pub parameters: Vec<DataVariable>,
    pub body: TableExpression,
}

impl TableEquation {
    /// The equation `name(parameters) = body`.
    pub fn new(name: String, parameters: Vec<DataVariable>, body: TableExpression) -> Self {
        Self { name, parameters, body }
    }
}

/// The process equations of a specification that are reachable from `init`, with `init` as an
/// equation without parameters. Every process instance names an equation of the table.
///
/// The result of Phase 1 of the linearisation, and per component of Phase 5.
#[derive(Clone, Debug)]
pub struct ProcessTable {
    pub equations: Vec<TableEquation>,
    pub init: EquationId,
}

impl ProcessTable {
    /// The table of `equations`, with `init` as the initial equation.
    ///
    /// # Preconditions
    ///
    /// The table is consistent, see [ProcessTable::is_consistent].
    pub fn from_equations(equations: Vec<TableEquation>, init: EquationId) -> Self {
        let table = Self { equations, init };
        debug_assert!(table.is_consistent(), "the process table is not consistent");
        table
    }

    /// The equations of `spec` that are reachable from `init`, in breadth-first order from `init`
    /// with the successors in the order of their first occurrence, which makes the result
    /// deterministic. `init` itself is the first equation.
    pub fn new(spec: &Mcrl2ProcessSpecification) -> Self {
        let table = Self::reachable("init", &spec.init, |process| {
            let equation = &spec.equations[process];
            (equation.name.value(), &equation.parameters, &equation.body)
        });
        debug_assert!(table.is_consistent(), "the process table is not consistent");
        table
    }

    /// The equations of this table that are reachable from `init`, with `init` as the first
    /// equation, named `name`, in the same order as [ProcessTable::new].
    pub fn component(&self, name: &str, init: &TableExpression) -> Self {
        let table = Self::reachable(name, init, |process| {
            let equation = &self.equations[process];
            (equation.name.as_str(), &equation.parameters, &equation.body)
        });
        debug_assert!(table.is_consistent(), "the process table is not consistent");
        table
    }

    /// The equations that are reachable from `init`, where `equation` gives the name, parameters
    /// and body of every equation that an instance refers to.
    fn reachable<'a, P, F>(name: &str, init: &'a ProcessExpression<P>, equation: F) -> Self
    where
        P: Copy + Eq + Hash + 'a,
        F: Fn(P) -> (&'a str, &'a [DataVariable], &'a ProcessExpression<P>),
    {
        // The original equation for every equation of the table, with None for init.
        let mut origin: Vec<Option<P>> = vec![None];
        let mut index: AHashMap<P, EquationId> = AHashMap::new();
        let mut queue = VecDeque::from([EquationId::new(0)]);

        while let Some(id) = queue.pop_front() {
            let body = match origin[id] {
                None => init,
                Some(process) => equation(process).2,
            };
            let mut called = Vec::new();
            instances(body, &mut called);
            for process in called {
                index.entry(process).or_insert_with(|| {
                    let id = EquationId::new(origin.len());
                    origin.push(Some(process));
                    queue.push_back(id);
                    id
                });
            }
        }

        let equations = origin
            .iter()
            .map(|origin| match origin {
                None => TableEquation::new(name.to_string(), Vec::new(), reindex(init, &index)),
                Some(process) => {
                    let (name, parameters, body) = equation(*process);
                    TableEquation::new(name.to_string(), parameters.to_vec(), reindex(body, &index))
                }
            })
            .collect();

        ProcessTable::from_equations(equations, EquationId::new(0))
    }

    /// Adds the equation `name(parameters) = body`, and returns its identifier.
    pub fn add_fresh(&mut self, name: String, parameters: Vec<DataVariable>, body: TableExpression) -> EquationId {
        self.equations.push(TableEquation::new(name, parameters, body));
        EquationId::new(self.equations.len() - 1)
    }

    /// The ids of the equations, in order.
    pub fn ids(&self) -> impl Iterator<Item = EquationId> + use<> {
        (0..self.equations.len()).map(EquationId::new)
    }

    /// Returns true iff every process instance names an equation of the table with as many
    /// parameters as it has arguments.
    pub fn is_consistent(&self) -> bool {
        self.init.value() < self.equations.len()
            && self.equations.iter().all(|equation| {
                let mut called = Vec::new();
                instances_with_arity(&equation.body, &mut called);
                called.iter().all(|(process, arity)| {
                    self.equations
                        .get(process.value())
                        .is_some_and(|equation| equation.parameters.len() == *arity)
                })
            })
    }
}

#[cfg(test)]
mod tests {
    use super::EquationId;
    use crate::ProcessExpression;
    use crate::test_utilities::table;

    #[test]
    #[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
    fn test_only_reachable_equations_in_breadth_first_order() {
        let (_, table) = table("act a; proc P = a . Q; Q = a . P; R = a . R; init P;");

        let names: Vec<&str> = table.equations.iter().map(|equation| equation.name.as_str()).collect();
        assert_eq!(names, ["init", "P", "Q"]);
        assert_eq!(
            table.equations[0].body,
            ProcessExpression::Instance(EquationId::new(1), Vec::new())
        );
        assert!(table.is_consistent());
    }
}
