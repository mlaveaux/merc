use std::collections::HashMap;

use merc_utilities::MercError;
use merc_utilities::optimized_and;
use merc_utilities::optimized_not;
use merc_utilities::optimized_or;

use crate::Pbes;
use crate::PbesExpression;
use crate::PbesFold;
use crate::fold_pbes_expr;

/// Moves the negations of every right-hand side of `pbes` inwards, and replaces the implications by
/// disjunctions.
///
/// # Postconditions
///
/// - The result has the same solution as `pbes`.
/// - No `=>` occurs outside of data expressions, and `!` is only applied to data expressions.
///
/// # Errors
///
/// Fails when an instantiation occurs under an odd number of negations, where the left-hand side of
/// an implication counts as one. The right-hand side is then not monotone.
pub fn normalise_pbes(pbes: &Pbes) -> Result<Pbes, MercError> {
    let mut cache = HashMap::new();
    let mut failed = None;
    let result = pbes.map_formulas(|formula| {
        normalise(formula, &mut cache).unwrap_or_else(|| {
            failed.get_or_insert_with(|| formula.clone());
            formula.clone()
        })
    });
    match failed {
        Some(formula) => Err(format!(
            "An instantiation occurs under an odd number of negations in the right-hand side {formula}"
        )
        .into()),
        None => Ok(result),
    }
}

/// An expression and its negation, both normalised. One is `None` when an instantiation would occur
/// under a negation in it.
#[derive(Clone)]
struct Normalised {
    positive: Option<PbesExpression>,
    negative: Option<PbesExpression>,
}

/// Normalises `formula`, or returns `None` when an instantiation remains under a negation.
fn normalise(formula: &PbesExpression, cache: &mut HashMap<PbesExpression, Normalised>) -> Option<PbesExpression> {
    fold_pbes_expr(&formula.copy(), cache, |expr, node| match node {
        PbesFold::True | PbesFold::False | PbesFold::Data(_) => Normalised {
            positive: Some(expr.protect()),
            negative: Some(optimized_not(expr.protect())),
        },
        PbesFold::Instantiation(_) => Normalised {
            positive: Some(expr.protect()),
            negative: None,
        },
        PbesFold::Not(body) => Normalised {
            positive: body.negative,
            negative: body.positive,
        },
        PbesFold::And(lhs, rhs) => Normalised {
            positive: lhs.positive.zip(rhs.positive).map(|(lhs, rhs)| optimized_and(lhs, rhs)),
            negative: lhs.negative.zip(rhs.negative).map(|(lhs, rhs)| optimized_or(lhs, rhs)),
        },
        PbesFold::Or(lhs, rhs) => Normalised {
            positive: lhs.positive.zip(rhs.positive).map(|(lhs, rhs)| optimized_or(lhs, rhs)),
            negative: lhs.negative.zip(rhs.negative).map(|(lhs, rhs)| optimized_and(lhs, rhs)),
        },
        PbesFold::Imp(lhs, rhs) => Normalised {
            positive: lhs.negative.zip(rhs.positive).map(|(lhs, rhs)| optimized_or(lhs, rhs)),
            negative: lhs.positive.zip(rhs.negative).map(|(lhs, rhs)| optimized_and(lhs, rhs)),
        },
        PbesFold::Forall(variables, body) => {
            let variables = variables.to_vec();
            Normalised {
                positive: body.positive.map(|body| PbesExpression::forall(&variables, &body)),
                negative: body.negative.map(|body| PbesExpression::exists(&variables, &body)),
            }
        }
        PbesFold::Exists(variables, body) => {
            let variables = variables.to_vec();
            Normalised {
                positive: body.positive.map(|body| PbesExpression::exists(&variables, &body)),
                negative: body.negative.map(|body| PbesExpression::forall(&variables, &body)),
            }
        }
    })
    .positive
}
