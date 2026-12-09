use ahash::AHashSet;
use merc_data::DataVariable;

use crate::ProcessExpression;
use crate::preprocess::ProcessTable;
use crate::preprocess::TableExpression;
use crate::process::for_each_subexpression;
use crate::utilities::Naming;
use crate::utilities::Substitution;

/// Renames the parameters and the variables bound by `sum` apart, so that no parameter has the
/// name of a global variable, and every summation variable is bound exactly once in the whole
/// table and has neither the name of a parameter nor of a global variable. The result has the
/// same behaviour as `table`, and satisfies [is_hygienic].
///
/// Variables bound by data binders are not renamed: [Substitution] avoids capture by itself.
///
/// Phase 5 of the linearisation.
pub fn make_hygienic(mut table: ProcessTable, globals: &[DataVariable], names: &mut Naming) -> ProcessTable {
    // A parameter with the name of a global variable would make the global and the parameter
    // indistinguishable when they also have the same sort.
    let global_names: AHashSet<&str> = globals.iter().map(DataVariable::name).collect();
    for equation in &mut table.equations {
        let mut sigma = Substitution::default();
        for parameter in &mut equation.parameters {
            if global_names.contains(parameter.name()) {
                let fresh = names.variable(parameter, &equation.name);
                sigma.insert(parameter.clone(), fresh.clone().into());
                *parameter = fresh;
            }
        }
        if !sigma.is_empty() {
            equation.body = sigma.apply_process(&equation.body, names);
        }
    }

    // The names that a summation variable may not have.
    let mut used: AHashSet<String> = globals
        .iter()
        .chain(table.equations.iter().flat_map(|equation| &equation.parameters))
        .map(|variable| variable.name().to_string())
        .collect();

    for equation in &mut table.equations {
        equation.body = rename(&equation.body, &equation.name, &mut used, names);
    }

    debug_assert!(is_hygienic(&table, globals), "the table is not hygienic");
    table
}

/// `expr`, an expression of the equation `process_name`, with every summation variable whose
/// name is in `used` renamed to a fresh variable. Adds the names of the summation variables of the
/// result to `used`.
fn rename(
    expr: &TableExpression,
    process_name: &str,
    used: &mut AHashSet<String>,
    names: &mut Naming,
) -> TableExpression {
    if let ProcessExpression::Sum(variables, body) = expr {
        let mut sigma = Substitution::default();
        let variables = variables
            .iter()
            .map(|variable| {
                if used.insert(variable.name().to_string()) {
                    variable.clone()
                } else {
                    let fresh = names.variable(variable, process_name);
                    used.insert(fresh.name().to_string());
                    sigma.insert(variable.clone(), fresh.clone().into());
                    fresh
                }
            })
            .collect();
        let body = sigma.apply_process(body, names);
        return ProcessExpression::Sum(variables, Box::new(rename(&body, process_name, used, names)));
    }

    let mut process = |expr: &TableExpression| Box::new(rename(expr, process_name, used, names));
    match expr {
        ProcessExpression::Sum(..) => unreachable!("handled above"),
        ProcessExpression::Action(_)
        | ProcessExpression::Instance(..)
        | ProcessExpression::Delta
        | ProcessExpression::Tau => expr.clone(),
        ProcessExpression::Choice(lhs, rhs) => ProcessExpression::Choice(process(lhs), process(rhs)),
        ProcessExpression::Seq(lhs, rhs) => ProcessExpression::Seq(process(lhs), process(rhs)),
        ProcessExpression::IfThen(condition, then) => ProcessExpression::IfThen(condition.clone(), process(then)),
        ProcessExpression::IfThenElse(condition, then, else_) => {
            ProcessExpression::IfThenElse(condition.clone(), process(then), process(else_))
        }
        ProcessExpression::Sync(lhs, rhs) => ProcessExpression::Sync(process(lhs), process(rhs)),
        ProcessExpression::Merge(lhs, rhs) => ProcessExpression::Merge(process(lhs), process(rhs)),
        ProcessExpression::LeftMerge(lhs, rhs) => ProcessExpression::LeftMerge(process(lhs), process(rhs)),
        ProcessExpression::Allow(set, body) => ProcessExpression::Allow(set.clone(), process(body)),
        ProcessExpression::Block(set, body) => ProcessExpression::Block(set.clone(), process(body)),
        ProcessExpression::Hide(set, body) => ProcessExpression::Hide(set.clone(), process(body)),
        ProcessExpression::Rename(set, body) => ProcessExpression::Rename(set.clone(), process(body)),
        ProcessExpression::Comm(set, body) => ProcessExpression::Comm(set.clone(), process(body)),
        ProcessExpression::At(body, time) => ProcessExpression::At(process(body), time.clone()),
        ProcessExpression::Until(lhs, rhs) => ProcessExpression::Until(process(lhs), process(rhs)),
        ProcessExpression::Stochastic(variables, weight, body) => {
            ProcessExpression::Stochastic(variables.clone(), weight.clone(), process(body))
        }
    }
}

/// Returns true iff no parameter in `table` has the name of a global variable, and every variable
/// bound by a `sum` is bound exactly once and has neither the name of a parameter nor that of a
/// global variable.
///
/// This implies FSAlib's `ProcSpec.Hygienic` together with `ProcSpec.NoShadowedGlobals`, the
/// precondition under which FSAlib proves pre-GNF and GNF correct. It is stronger in two ways: a
/// summation variable is unique in the whole table rather than in its body, and differs from
/// every parameter rather than from those of its equation, so that the fresh equations of
/// Phase 6, whose parameters are summation variables, stay hygienic.
pub fn is_hygienic(table: &ProcessTable, globals: &[DataVariable]) -> bool {
    let global_names: AHashSet<&str> = globals.iter().map(DataVariable::name).collect();
    if table
        .equations
        .iter()
        .flat_map(|equation| &equation.parameters)
        .any(|parameter| global_names.contains(parameter.name()))
    {
        return false;
    }

    let mut used: AHashSet<String> = globals
        .iter()
        .chain(table.equations.iter().flat_map(|equation| &equation.parameters))
        .map(|variable| variable.name().to_string())
        .collect();

    let mut hygienic = true;
    for equation in &table.equations {
        for_each_subexpression(&equation.body, &mut |expr| {
            if let ProcessExpression::Sum(variables, _) = expr {
                for variable in variables {
                    hygienic &= used.insert(variable.name().to_string());
                }
            }
        });
    }
    hygienic
}

#[cfg(test)]
mod tests {
    use super::is_hygienic;
    use super::make_hygienic;
    use crate::test_utilities::table;
    use crate::utilities::Naming;

    /// Checks that hygiene establishes its postcondition on `text`, which does not satisfy it.
    fn check(text: &str) {
        let (spec, table) = table(text);
        let globals = &spec.global_variables;
        assert!(!is_hygienic(&table, globals));
        let table = make_hygienic(table, globals, &mut Naming::new(&spec));
        assert!(is_hygienic(&table, globals));
    }

    #[test]
    #[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
    fn test_summation_variables_are_renamed_apart() {
        check("act a: Nat; proc P = sum d: Nat . a(d) . sum d: Nat . a(d) . P; init P;");
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_parameters_are_renamed_apart_from_globals() {
        check("act a: Nat; glob x: Nat; proc P(x: Nat) = a(x) . P(x + 1); init P(1);");
    }
}
