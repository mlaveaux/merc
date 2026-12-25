use std::collections::HashMap;
use std::rc::Rc;

use merc_data::DataExpression;
use merc_data::DataVariable;
use merc_sabre::utilities::VecSubstitution;
use merc_sabre::utilities::apply_substitution;

use crate::Pbes;
use crate::PbesExpression;
use crate::PbesFold;
use crate::PbesKind;
use crate::PropositionalVariableInstantiation;
use crate::fold_pbes_expr_in_context;

/// The variables in scope with their new names, from the outermost to the innermost.
type Scope = Rc<[(DataVariable, DataVariable)]>;

/// Renames the quantified variables of `pbes` that have the name of a variable that is already in
/// scope. Nothing else changes; in particular data expressions are not rewritten, and the variables that
/// they bind themselves keep their names.
///
/// # Preconditions
///
/// `pbes` is well typed, see [Pbes::check_well_typed]. This is only checked in debug builds.
///
/// # Postconditions
///
/// The result has the same solution as `pbes`, and satisfies [Pbes::check_no_shadowing].
pub fn rename_shadowing_variables(pbes: &Pbes) -> Pbes {
    debug_assert_eq!(pbes.check_well_typed(), Ok(()), "the PBES is not well typed");
    let names = pbes.variable_names();

    // Extends `scope` with `variables`. The new names only depend on the arguments, so that the
    // quantifier and the expressions below it agree on them.
    let bind = |scope: &Scope, variables: Vec<DataVariable>| -> Scope {
        let mut result = scope.to_vec();
        for variable in variables {
            let is_free = |result: &[(DataVariable, DataVariable)], name: &str| {
                result.iter().all(|(_, renamed)| renamed.name() != name)
                    && pbes.global_variables.iter().all(|global| global.name() != name)
            };
            let name = variable.name().to_string();
            let renamed = if is_free(&result, &name) {
                variable.clone()
            } else {
                let fresh = (0..)
                    .map(|index| format!("{name}_{index}"))
                    .find(|candidate| !names.contains(candidate) && is_free(&result, candidate))
                    .expect("finitely many names are used");
                DataVariable::with_sort(fresh.as_str(), variable.sort())
            };
            result.push((variable, renamed));
        }
        result.into()
    };

    // Gives the variables that are free in a data expression their new names.
    let rename = |scope: &Scope, expression: &DataExpression| -> DataExpression {
        // The innermost binding of a variable is the last one in the scope, and the substitution uses the first.
        let sigma: VecSubstitution = scope
            .iter()
            .rev()
            .map(|(variable, renamed)| (variable.clone(), renamed.clone().into()))
            .collect();
        apply_substitution(expression, &sigma)
    };

    let mut cache = HashMap::new();
    let mut result = pbes.clone();
    for equation in &mut result.equations {
        let parameters = equation.variable.parameters().iter();
        let scope: Scope = parameters.map(|parameter| (parameter.clone(), parameter)).collect();
        equation.formula = fold_pbes_expr_in_context(
            &equation.formula.copy(),
            scope,
            &mut cache,
            |kind, scope| match kind {
                PbesKind::Forall(variables, _) | PbesKind::Exists(variables, _) => bind(&scope, variables.to_vec()),
                _ => scope,
            },
            |expr, node, scope| {
                let renamed = |variables: Vec<DataVariable>| -> Vec<DataVariable> {
                    bind(&scope, variables)[scope.len()..]
                        .iter()
                        .map(|(_, renamed)| renamed.clone())
                        .collect()
                };
                match node {
                    PbesFold::True | PbesFold::False => expr.protect(),
                    PbesFold::Data(data) => rename(&scope, &data.protect()).into(),
                    PbesFold::Instantiation(instantiation) => {
                        let arguments: Vec<DataExpression> = instantiation
                            .arguments()
                            .iter()
                            .map(|argument| rename(&scope, &argument))
                            .collect();
                        PropositionalVariableInstantiation::with_name(&instantiation.name().protect(), &arguments)
                            .into()
                    }
                    PbesFold::Not(body) => PbesExpression::not(&body),
                    PbesFold::And(lhs, rhs) => PbesExpression::and(&lhs, &rhs),
                    PbesFold::Or(lhs, rhs) => PbesExpression::or(&lhs, &rhs),
                    PbesFold::Imp(lhs, rhs) => PbesExpression::imp(&lhs, &rhs),
                    PbesFold::Forall(variables, body) => PbesExpression::forall(&renamed(variables.to_vec()), &body),
                    PbesFold::Exists(variables, body) => PbesExpression::exists(&renamed(variables.to_vec()), &body),
                }
            },
        );
    }

    debug_assert_eq!(
        result.check_no_shadowing(),
        Ok(()),
        "a variable still shadows another one"
    );
    result
}
