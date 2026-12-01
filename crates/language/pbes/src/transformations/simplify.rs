use std::collections::HashMap;

use merc_data::DataVariable;
use merc_utilities::Boolean;
use merc_utilities::optimized_and;
use merc_utilities::optimized_implies;
use merc_utilities::optimized_not;
use merc_utilities::optimized_or;

use crate::PbesExpression;
use crate::PbesExpressionRef;
use crate::PbesFold;
use crate::PropositionalVariableInstantiationRef;
use crate::fold_pbes_expr;

/// Simplifies `expr` bottom-up for the constants `true` and `false`.
///
/// Quantified variables that do not occur in the body are not removed, and two
/// data operands of `&&` or `||` are not merged into a single data expression.
/// Neither changes whether a subexpression simplifies to a constant.
///
/// `cache` memoises the result for every subexpression, so it can be shared
/// between calls.
pub(crate) fn simplify(
    expr: &PbesExpressionRef<'_>,
    cache: &mut HashMap<PbesExpression, PbesExpression>,
) -> PbesExpression {
    replace_instantiations(expr, cache, |_| None)
}

/// Replaces every instantiation in `expr` for which `replace` returns an expression by that
/// expression, and simplifies the result.
///
/// `cache` memoises the result for every subexpression, and must only be shared between calls
/// whose `replace` agree.
pub fn replace_instantiations<F>(
    expr: &PbesExpressionRef<'_>,
    cache: &mut HashMap<PbesExpression, PbesExpression>,
    mut replace: F,
) -> PbesExpression
where
    F: FnMut(&PropositionalVariableInstantiationRef<'_>) -> Option<PbesExpression>,
{
    fold_pbes_expr(expr, cache, |expr, node| match node {
        PbesFold::Instantiation(instantiation) => replace(&instantiation).unwrap_or_else(|| expr.protect()),
        PbesFold::Not(body) => optimized_not(body),
        PbesFold::And(lhs, rhs) => optimized_and(lhs, rhs),
        PbesFold::Or(lhs, rhs) => optimized_or(lhs, rhs),
        PbesFold::Imp(lhs, rhs) => optimized_implies(lhs, rhs),
        PbesFold::Forall(variables, body) => optimized_quantifier(&variables.to_vec(), body, PbesExpression::forall),
        PbesFold::Exists(variables, body) => optimized_quantifier(&variables.to_vec(), body, PbesExpression::exists),
        PbesFold::True | PbesFold::False | PbesFold::Data(_) => expr.protect(),
    })
}

/// The quantification of `body` over `variables` built by `make`, simplified when there are no
/// variables or when the body is a constant. Like mCRL2, this assumes that every sort is non-empty.
fn optimized_quantifier(
    variables: &[DataVariable],
    body: PbesExpression,
    make: fn(&[DataVariable], &PbesExpression) -> PbesExpression,
) -> PbesExpression {
    if variables.is_empty() || body.is_true() || body.is_false() {
        body
    } else {
        make(variables, &body)
    }
}
