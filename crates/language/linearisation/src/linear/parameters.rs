use ahash::AHashSet;
use merc_data::DataVariable;

use crate::utilities::Naming;
use crate::utilities::Substitution;

/// The parameters of a linear process that represents several equations, and where every
/// parameter of every equation is stored, in Phase 9.
///
/// Invariant: the parameters have distinct names; `positions[e][i]` is the parameter that holds
/// parameter `i` of equation `e`; within one equation the positions are distinct; and
/// `renamings[e]` maps every parameter of equation `e` that is stored under another name to that
/// parameter.
pub struct ParameterLayout {
    /// The control parameters, followed by the parameters that the equations need.
    pub parameters: Vec<DataVariable>,
    /// The number of control parameters at the start of `parameters`, which no equation shares.
    control: usize,
    /// For every equation, the index in `parameters` of each of its parameters.
    pub positions: Vec<Vec<usize>>,
    /// For every equation, the renaming of its parameters to the parameters that store them.
    pub renamings: Vec<Substitution>,
    /// The names of `parameters`.
    names: AHashSet<String>,
}

impl ParameterLayout {
    /// The layout of the control parameters `control` followed by the parameters of `equations`,
    /// given with the name of their equation.
    ///
    /// With `share` set, a parameter of an equation is stored in a parameter of the same sort that
    /// no other parameter of the same equation is stored in: the one with the same name if there
    /// is one, and otherwise the first such parameter. Two equations are never active at the same
    /// time, and a step to an equation assigns all its parameters, so this keeps the behaviour,
    /// and the parameter that a call passes on unchanged, such as the `p` of a philosopher to the
    /// fresh equations of its body, stays in one parameter, which constant elimination can then
    /// see. Otherwise, and without `share`, the parameter gets a fresh parameter, named by
    /// `names`, so with `share` unset the equations have disjoint parameters.
    pub fn new<'a, I>(control: &[DataVariable], equations: I, share: bool, names: &mut Naming) -> Self
    where
        I: IntoIterator<Item = (&'a str, &'a [DataVariable])>,
    {
        let mut layout = ParameterLayout {
            parameters: control.to_vec(),
            control: control.len(),
            positions: Vec::new(),
            renamings: Vec::new(),
            names: control.iter().map(|parameter| parameter.name().to_string()).collect(),
        };

        for (equation_name, equation) in equations {
            let mut position = Vec::new();
            let mut renaming = Substitution::default();
            for parameter in equation {
                let free = |index: &usize| *index >= layout.control && !position.contains(index);
                let same_name = layout
                    .parameters
                    .iter()
                    .position(|existing| existing == parameter)
                    .filter(free);
                let same_sort = || {
                    (layout.control..layout.parameters.len())
                        .find(|index| free(index) && layout.parameters[*index].sort() == parameter.sort())
                };
                let shared = if share { same_name.or_else(same_sort) } else { None };
                match shared {
                    Some(index) => {
                        if layout.parameters[index] != *parameter {
                            renaming.insert(parameter.clone(), layout.parameters[index].clone().into());
                        }
                        position.push(index);
                    }
                    None if layout.contains_name(parameter.name()) => {
                        let fresh = names.variable(parameter, equation_name);
                        renaming.insert(parameter.clone(), fresh.clone().into());
                        position.push(layout.push(fresh));
                    }
                    None => position.push(layout.push(parameter.clone())),
                }
            }
            layout.positions.push(position);
            layout.renamings.push(renaming);
        }

        layout
    }

    /// Returns true iff a parameter is named `name`.
    pub fn contains_name(&self, name: &str) -> bool {
        self.names.contains(name)
    }

    /// Adds `parameter`, whose name must be new, and returns its index.
    fn push(&mut self, parameter: DataVariable) -> usize {
        let fresh = self.names.insert(parameter.name().to_string());
        debug_assert!(fresh, "the parameter {} already exists", parameter.name());
        self.parameters.push(parameter);
        self.parameters.len() - 1
    }
}

#[cfg(test)]
mod tests {
    use merc_data::DataVariable;
    use merc_data::SortExpression;

    use super::ParameterLayout;
    use crate::utilities::Naming;

    fn nat(name: &str) -> DataVariable {
        DataVariable::with_sort(name, SortExpression::nat().copy())
    }

    fn layout(equations: &[(&str, Vec<DataVariable>)], share: bool) -> ParameterLayout {
        let control = [DataVariable::with_sort("s", SortExpression::pos().copy())];
        ParameterLayout::new(
            &control,
            equations
                .iter()
                .map(|(name, parameters)| (*name, parameters.as_slice())),
            share,
            &mut Naming::avoiding(["s".to_string(), "n".to_string()]),
        )
    }

    fn names(layout: &ParameterLayout) -> Vec<&str> {
        layout.parameters.iter().map(DataVariable::name).collect()
    }

    #[test]
    fn test_equal_parameters_are_shared() {
        let equations = [("P", vec![nat("n")]), ("Q", vec![nat("n")])];

        let shared = layout(&equations, true);
        assert_eq!(names(&shared), ["s", "n"]);
        assert_eq!(shared.positions, [vec![1], vec![1]]);

        let unshared = layout(&equations, false);
        assert_eq!(names(&unshared), ["s", "n", "n_Q"]);
        assert_eq!(unshared.positions, [vec![1], vec![2]]);
    }

    #[test]
    fn test_parameters_of_another_sort_are_not_shared() {
        let b = DataVariable::with_sort("n", SortExpression::bool().copy());
        let shared = layout(&[("P", vec![nat("n")]), ("Q", vec![b])], true);
        assert_eq!(names(&shared), ["s", "n", "n_Q"]);
    }

    /// Parameters of the same sort are shared whatever their names, preferring the same name, and
    /// two parameters of one equation are never stored together.
    #[test]
    fn test_parameters_of_the_same_sort_are_shared() {
        let equations = [
            ("P", vec![nat("n"), nat("m")]),
            ("Q", vec![nat("m"), nat("k")]),
            ("R", vec![nat("a"), nat("b"), nat("c")]),
        ];
        let shared = layout(&equations, true);
        assert_eq!(names(&shared), ["s", "n", "m", "c"]);
        assert_eq!(shared.positions, [vec![1, 2], vec![2, 1], vec![1, 2, 3]]);
        assert!(!shared.renamings[1].is_empty(), "k is stored in n");
    }
}
