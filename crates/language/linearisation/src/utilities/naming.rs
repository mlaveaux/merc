use ahash::AHashSet;
use merc_data::DataExpression;
use merc_data::DataVariable;
use merc_data::SortExpression;
use merc_utilities::FreshNameGenerator;

use crate::Mcrl2ProcessSpecification;
use crate::ProcessExpression;
use crate::process::for_each_subexpression;
use crate::utilities::variable_names;

/// Chooses every name that the linearisation introduces. Every name is fresh: it differs from
/// every name of the specification, data function symbols included, and from every name chosen
/// before. Where possible, a name says where it comes from, so that the linear process can be
/// related to the specification: `n_P` for a copy of the variable `n` of process `P`, `s_P` for
/// the control state of a process `P`, and `dc_n` for an arbitrary initial value of a parameter
/// `n`. A number is appended only to make the name fresh.
///
/// The names only depend on the order of the requests, so the output is deterministic.
pub struct Naming {
    generator: FreshNameGenerator,
}

impl Naming {
    /// The names for `spec`, which avoid every name that occurs in it.
    pub fn new(spec: &Mcrl2ProcessSpecification) -> Self {
        Self::avoiding(specification_names(spec))
    }

    /// The names that avoid exactly the names in `used`.
    pub fn avoiding<I>(used: I) -> Self
    where
        I: IntoIterator<Item = String>,
    {
        Self {
            generator: FreshNameGenerator::new(used),
        }
    }

    /// A fresh copy `n_P` of the variable `n` of the process `process`, with the same sort.
    pub fn variable(&mut self, variable: &DataVariable, process: &str) -> DataVariable {
        let name = self.generator.generate(&format!("{}_{process}", variable.name()));
        DataVariable::with_sort(name.as_str(), variable.sort())
    }

    /// A fresh copy of a bound variable that is renamed apart without a process to name it after,
    /// as by a capture-avoiding substitution. It keeps the name of `variable`, with a number when
    /// that is needed.
    pub fn bound(&mut self, variable: &DataVariable) -> DataVariable {
        DataVariable::with_sort(self.generator.generate(variable.name()).as_str(), variable.sort())
    }

    /// The fresh control parameter `s_P` of sort `sort` for the process `process`.
    pub fn control(&mut self, process: &str, sort: SortExpression) -> DataVariable {
        DataVariable::with_sort(self.generator.generate(&format!("s_{process}")).as_str(), sort.copy())
    }

    /// The fresh variable `dc_n` that stands for an arbitrary initial value of the parameter `n`.
    pub fn dont_care(&mut self, parameter: &DataVariable) -> DataVariable {
        let name = self.generator.generate(&format!("dc_{}", parameter.name()));
        DataVariable::with_sort(name.as_str(), parameter.sort())
    }
}

/// Every name that a fresh variable must avoid: the names of the variables of `spec`, bound or
/// free, and of the function symbols of its data specification.
fn specification_names(spec: &Mcrl2ProcessSpecification) -> AHashSet<String> {
    let mut names: AHashSet<String> = spec
        .data_specification
        .constructors()
        .iter()
        .chain(spec.data_specification.mappings())
        .map(|symbol| symbol.name().value().to_string())
        .collect();

    let declared = spec
        .global_variables
        .iter()
        .chain(spec.equations.iter().flat_map(|equation| &equation.parameters));
    names.extend(declared.map(|variable: &DataVariable| variable.name().to_string()));

    for body in spec.equations.iter().map(|equation| &equation.body).chain([&spec.init]) {
        for_each_subexpression(body, &mut |expr| {
            let exprs: Vec<&DataExpression> = match expr {
                ProcessExpression::Action(action) => action.arguments.iter().collect(),
                ProcessExpression::Instance(_, arguments) => arguments.iter().collect(),
                ProcessExpression::IfThen(condition, _) | ProcessExpression::IfThenElse(condition, _, _) => {
                    vec![condition]
                }
                ProcessExpression::At(_, time) => vec![time],
                ProcessExpression::Sum(variables, _) => {
                    names.extend(variables.iter().map(|variable| variable.name().to_string()));
                    Vec::new()
                }
                ProcessExpression::Stochastic(variables, weight, _) => {
                    names.extend(variables.iter().map(|variable| variable.name().to_string()));
                    vec![weight]
                }
                _ => Vec::new(),
            };
            for expr in exprs {
                variable_names(expr, &mut names);
            }
        });
    }

    names
}

#[cfg(test)]
mod tests {
    use merc_data::DataVariable;
    use merc_data::SortExpression;

    use super::Naming;
    use crate::test_utilities::specification;

    #[test]
    fn test_names_say_where_they_come_from() {
        let n = DataVariable::with_sort("n", SortExpression::nat().copy());
        let mut names = Naming::avoiding(["n".to_string()]);

        assert_eq!(names.variable(&n, "P").name(), "n_P");
        assert_eq!(names.variable(&n, "P").name(), "n_P0");
        assert_eq!(names.bound(&n).name(), "n0");
        assert_eq!(names.control("P", SortExpression::pos()).name(), "s_P");
        assert_eq!(names.dont_care(&n).name(), "dc_n");
    }

    #[test]
    #[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
    fn test_names_of_the_specification_are_avoided() {
        let spec = specification("act a: Nat; proc P(n: Nat, n_P: Nat) = a(n) . P(n, n_P); init P(0, 0);");
        let n = DataVariable::with_sort("n", SortExpression::nat().copy());
        assert_eq!(Naming::new(&spec).variable(&n, "P").name(), "n_P0");
    }
}
