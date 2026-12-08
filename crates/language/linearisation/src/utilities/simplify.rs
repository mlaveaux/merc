use merc_data::DataExpression;
use merc_data::SortExpression;
use merc_utilities::Boolean;
use merc_utilities::optimized_and;
use merc_utilities::optimized_not;

/// How the conditions of summands are built.
///
/// Every stage that builds a condition goes through one simplifier, so that the naive
/// linearisation builds every condition as written, and the optimised one simplifies all of them
/// alike. A simplifier never changes the value of a condition, only its form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Simplifier {
    /// Builds the connectives as they are, and never recognises `false`.
    None,
    /// Folds `true` and `false` with [optimized_and] and [optimized_not], without a rewriter.
    Syntactic,
}

impl Simplifier {
    /// A term equal to `lhs && rhs`.
    pub fn and(self, lhs: &DataExpression, rhs: &DataExpression) -> DataExpression {
        match self {
            Simplifier::None => DataExpression::and(lhs, rhs),
            Simplifier::Syntactic => optimized_and(lhs.clone(), rhs.clone()),
        }
    }

    /// A term equal to `!expr`.
    pub fn not(self, expr: &DataExpression) -> DataExpression {
        match self {
            Simplifier::None => DataExpression::negation(expr),
            Simplifier::Syntactic => optimized_not(expr.clone()),
        }
    }

    /// A term equal to `lhs == rhs`, where both sides have sort `sort`.
    pub fn equal(self, sort: &SortExpression, lhs: &DataExpression, rhs: &DataExpression) -> DataExpression {
        match self {
            Simplifier::Syntactic if lhs == rhs => DataExpression::bool_literal(true),
            _ => DataExpression::equal(sort, lhs, rhs),
        }
    }

    /// Returns true only if `expr` is `false`; a false result does not mean that `expr` can be
    /// true. A summand whose condition is known to be false is dropped.
    pub fn is_false(self, expr: &DataExpression) -> bool {
        match self {
            Simplifier::None => false,
            Simplifier::Syntactic => expr.is_false(),
        }
    }
}
