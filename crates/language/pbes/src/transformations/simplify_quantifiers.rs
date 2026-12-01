use std::collections::HashMap;

use ahash::AHashSet;
use merc_data::DataVariable;
use merc_data::collect_variables;
use merc_utilities::Boolean;
use merc_utilities::optimized_and;
use merc_utilities::optimized_conjunction;
use merc_utilities::optimized_disjunction;
use merc_utilities::optimized_implies;
use merc_utilities::optimized_not;
use merc_utilities::optimized_or;

use crate::Pbes;
use crate::PbesEquation;
use crate::PbesExpression;
use crate::PbesExpressionRef;
use crate::PbesFold;
use crate::PbesKind;
use crate::fold_pbes_expr;
use crate::split_and;
use crate::split_or;

/// Applies [simplify_quantifiers] to the right-hand side of every equation of `pbes`.
pub fn simplify_quantifiers_pbes(pbes: &Pbes) -> Pbes {
    let mut cache = HashMap::new();
    let equations = pbes
        .equations
        .iter()
        .map(|equation| {
            PbesEquation::new(
                equation.symbol,
                equation.variable.clone(),
                simplify_quantifiers_with(&equation.formula.copy(), &mut cache),
            )
        })
        .collect();

    Pbes::new(
        pbes.data_specification.clone(),
        pbes.global_variables.clone(),
        equations,
        pbes.initial_state.clone(),
    )
}

/// Simplifies the quantifiers of `expr` bottom-up:
///
/// - The constants `true` and `false` are absorbed by `!`, `&&`, `||` and `=>`,
///   as in
///   [crate::replace_instantiations], so a quantifier whose body becomes
///   constant is removed too.
/// - A quantified variable that does not occur in the body is removed, and a
///   quantifier without variables, or over a constant body, is replaced by its
///   body.
/// - `exists v . a || b` becomes `(exists v . a) || (exists v . b)`, and dually
///   `forall` is
///   distributed over `&&`.
/// - `exists v . a && b` becomes `a && exists v . b` when `a` does not use `v`,
///   and dually for `forall` over `||`.
///
/// Assumes that every sort is non-empty, since `exists v . a` is only
/// equivalent to `a` when `v` has a value.
///
/// Whether a variable occurs is decided conservatively: an occurrence that is
/// bound by a nested quantifier or data binder counts as well, which can only
/// keep a variable that could have been removed.
pub fn simplify_quantifiers(expr: &PbesExpressionRef<'_>) -> PbesExpression {
    simplify_quantifiers_with(expr, &mut HashMap::new())
}

fn simplify_quantifiers_with(
    expr: &PbesExpressionRef<'_>,
    cache: &mut HashMap<PbesExpression, PbesExpression>,
) -> PbesExpression {
    fold_pbes_expr(expr, cache, |expr, node| match node {
        PbesFold::Not(body) => optimized_not(body),
        PbesFold::And(lhs, rhs) => optimized_and(lhs, rhs),
        PbesFold::Or(lhs, rhs) => optimized_or(lhs, rhs),
        PbesFold::Imp(lhs, rhs) => optimized_implies(lhs, rhs),
        PbesFold::Forall(variables, body) => quantify(false, &variables.to_vec(), body),
        PbesFold::Exists(variables, body) => quantify(true, &variables.to_vec(), body),
        PbesFold::True | PbesFold::False | PbesFold::Data(_) | PbesFold::Instantiation(_) => expr.protect(),
    })
}

/// Returns `exists variables . body`, or `forall` when `is_exists` is false, simplified as
/// described in [simplify_quantifiers]. The body has already been simplified.
fn quantify(is_exists: bool, variables: &[DataVariable], body: PbesExpression) -> PbesExpression {
    let variables = occurring(variables, &body);
    if variables.is_empty() || body.is_true() || body.is_false() {
        return body;
    }

    // `exists` distributes over `||` and `forall` over `&&`.
    let distributes = if is_exists {
        matches!(body.kind(), PbesKind::Or(..))
    } else {
        matches!(body.kind(), PbesKind::And(..))
    };

    if distributes {
        let operands = if is_exists {
            split_or(&body.copy())
        } else {
            split_and(&body.copy())
        };
        let quantified = operands
            .into_iter()
            .map(|operand| quantify(is_exists, &variables, operand.protect()));
        return if is_exists {
            optimized_disjunction(quantified)
        } else {
            optimized_conjunction(quantified)
        };
    }

    // The operands of `exists v . a && b` (or `forall v . a || b`) that do not use the variables
    // are moved out of the quantifier.
    let narrows = if is_exists {
        matches!(body.kind(), PbesKind::And(..))
    } else {
        matches!(body.kind(), PbesKind::Or(..))
    };
    
    if narrows {
        let operands = if is_exists {
            split_and(&body.copy())
        } else {
            split_or(&body.copy())
        };
        let (inside, outside): (Vec<PbesExpression>, Vec<PbesExpression>) = operands
            .into_iter()
            .map(|operand| operand.protect())
            .partition(|operand| !occurring(&variables, operand).is_empty());

        if !outside.is_empty() {
            let (inside, outside) = if is_exists {
                (optimized_conjunction(inside), optimized_conjunction(outside))
            } else {
                (optimized_disjunction(inside), optimized_disjunction(outside))
            };
            let quantified = quantify(is_exists, &variables, inside);
            return if is_exists {
                optimized_conjunction([outside, quantified])
            } else {
                optimized_disjunction([outside, quantified])
            };
        }
    }

    if is_exists {
        PbesExpression::exists(&variables, &body)
    } else {
        PbesExpression::forall(&variables, &body)
    }
}

/// The `variables` that occur in `expr`, in their original order. See [simplify_quantifiers] for
/// what counts as an occurrence.
fn occurring(variables: &[DataVariable], expr: &PbesExpression) -> Vec<DataVariable> {
    let mut occurring = AHashSet::new();
    // Occurrences under a nested quantifier that binds the same variable count as well, which is
    // conservative; see [simplify_quantifiers].
    fold_pbes_expr(&expr.copy(), &mut HashMap::new(), |_, node| match node {
        PbesFold::Data(data) => collect_variables(&data, &mut occurring),
        PbesFold::Instantiation(instantiation) => {
            for argument in instantiation.arguments().iter() {
                collect_variables(&argument, &mut occurring);
            }
        }
        _ => {}
    });

    variables
        .iter()
        .filter(|variable| occurring.contains(*variable))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use merc_data::DataExpression;
    use merc_data::DataVariable;
    use merc_data::SortExpression;

    use crate::PbesExpression;
    use crate::PropositionalVariableInstantiation;

    use super::simplify_quantifiers;

    fn variable(name: &str) -> DataVariable {
        DataVariable::with_sort(name, SortExpression::nat().copy())
    }

    fn x(arguments: &[DataVariable]) -> PbesExpression {
        let arguments: Vec<DataExpression> = arguments.iter().cloned().map(DataExpression::from).collect();
        PropositionalVariableInstantiation::new("X", &arguments).into()
    }

    fn y(arguments: &[DataVariable]) -> PbesExpression {
        let arguments: Vec<DataExpression> = arguments.iter().cloned().map(DataExpression::from).collect();
        PropositionalVariableInstantiation::new("Y", &arguments).into()
    }

    #[test]
    fn test_removes_unused_variables() {
        let (n, m) = (variable("n"), variable("m"));
        let expr = PbesExpression::exists(&[n.clone(), m], &x(std::slice::from_ref(&n)));
        assert_eq!(
            simplify_quantifiers(&expr.copy()),
            PbesExpression::exists(std::slice::from_ref(&n), &x(std::slice::from_ref(&n)))
        );

        let expr = PbesExpression::forall(&[variable("m")], &x(&[]));
        assert_eq!(simplify_quantifiers(&expr.copy()), x(&[]));
    }

    #[test]
    fn test_moves_operands_out() {
        let n = variable("n");
        let n_ = std::slice::from_ref(&n);

        // exists n . X && Y(n) becomes X && exists n . Y(n).
        let expr = PbesExpression::exists(n_, &PbesExpression::and(&x(&[]), &y(n_)));
        assert_eq!(
            simplify_quantifiers(&expr.copy()),
            PbesExpression::and(&x(&[]), &PbesExpression::exists(n_, &y(n_)))
        );

        // forall n . X || Y(n) becomes X || forall n . Y(n).
        let expr = PbesExpression::forall(n_, &PbesExpression::or(&x(&[]), &y(n_)));
        assert_eq!(
            simplify_quantifiers(&expr.copy()),
            PbesExpression::or(&x(&[]), &PbesExpression::forall(n_, &y(n_)))
        );
    }

    #[test]
    fn test_distributes() {
        let (n, m) = (variable("n"), variable("m"));

        // exists n, m . X(n) || Y(m) becomes (exists n . X(n)) || (exists m . Y(m)).
        let expr = PbesExpression::exists(
            &[n.clone(), m.clone()],
            &PbesExpression::or(&x(std::slice::from_ref(&n)), &y(std::slice::from_ref(&m))),
        );
        assert_eq!(
            simplify_quantifiers(&expr.copy()),
            PbesExpression::or(
                &PbesExpression::exists(std::slice::from_ref(&n), &x(std::slice::from_ref(&n))),
                &PbesExpression::exists(std::slice::from_ref(&m), &y(std::slice::from_ref(&m)))
            )
        );

        // forall n . X(n) && Y(n) becomes (forall n . X(n)) && (forall n . Y(n)).
        let n_ = std::slice::from_ref(&n);
        let expr = PbesExpression::forall(n_, &PbesExpression::and(&x(n_), &y(n_)));
        assert_eq!(
            simplify_quantifiers(&expr.copy()),
            PbesExpression::and(&PbesExpression::forall(n_, &x(n_)), &PbesExpression::forall(n_, &y(n_)))
        );
    }

    /// The operands that use different variables stay together under one quantifier.
    #[test]
    fn test_keeps_shared_operands() {
        let n = variable("n");
        let n_ = std::slice::from_ref(&n);
        let expr = PbesExpression::exists(n_, &PbesExpression::and(&x(n_), &y(n_)));
        assert_eq!(simplify_quantifiers(&expr.copy()), expr);
    }
}
