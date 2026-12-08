use ahash::AHashSet;
use merc_data::DataExpression;
use merc_data::DataVariable;
pub use merc_data::free_variables;

use crate::ProcessExpression;

/// Inserts every data variable that occurs free in the process expression `expr` into
/// `variables`. A `sum` and a `dist` bind their variables.
pub fn process_free_variables<P>(expr: &ProcessExpression<P>, variables: &mut AHashSet<DataVariable>) {
    match expr {
        ProcessExpression::Action(action) => {
            for argument in &action.arguments {
                free_variables(argument, variables);
            }
        }
        ProcessExpression::Instance(_, arguments) => {
            for argument in arguments {
                free_variables(argument, variables);
            }
        }
        ProcessExpression::Delta | ProcessExpression::Tau => {}
        ProcessExpression::Sum(bound, body) => bind(bound, |inner| process_free_variables(body, inner), variables),
        ProcessExpression::Stochastic(bound, weight, body) => bind(
            bound,
            |inner| {
                free_variables(weight, inner);
                process_free_variables(body, inner);
            },
            variables,
        ),
        ProcessExpression::IfThen(condition, then) => {
            free_variables(condition, variables);
            process_free_variables(then, variables);
        }
        ProcessExpression::IfThenElse(condition, then, else_) => {
            free_variables(condition, variables);
            process_free_variables(then, variables);
            process_free_variables(else_, variables);
        }
        ProcessExpression::At(body, time) => {
            free_variables(time, variables);
            process_free_variables(body, variables);
        }
        ProcessExpression::Allow(_, body)
        | ProcessExpression::Block(_, body)
        | ProcessExpression::Hide(_, body)
        | ProcessExpression::Rename(_, body)
        | ProcessExpression::Comm(_, body) => process_free_variables(body, variables),
        ProcessExpression::Choice(lhs, rhs)
        | ProcessExpression::Seq(lhs, rhs)
        | ProcessExpression::Sync(lhs, rhs)
        | ProcessExpression::Merge(lhs, rhs)
        | ProcessExpression::LeftMerge(lhs, rhs)
        | ProcessExpression::Until(lhs, rhs) => {
            process_free_variables(lhs, variables);
            process_free_variables(rhs, variables);
        }
    }
}

/// Inserts the variables that `body` inserts into a set, except those in `bound`, into `variables`.
fn bind<F>(bound: &[DataVariable], body: F, variables: &mut AHashSet<DataVariable>)
where
    F: FnOnce(&mut AHashSet<DataVariable>),
{
    let mut inner = AHashSet::new();
    body(&mut inner);
    for variable in bound {
        inner.remove(variable);
    }
    variables.extend(inner);
}

/// Inserts the name of every variable that occurs in `expr`, free or bound, into `names`.
pub fn variable_names(expr: &DataExpression, names: &mut AHashSet<String>) {
    let mut variables = AHashSet::new();
    merc_data::collect_variables(expr, &mut variables);
    names.extend(variables.iter().map(|variable| variable.name().to_string()));
}
