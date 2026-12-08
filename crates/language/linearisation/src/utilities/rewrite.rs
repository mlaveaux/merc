use merc_data::DataExpression;
use merc_sabre::RewriteEngine;
use merc_sabre::is_first_order;
use merc_utilities::Boolean;

/// Rewrites the conditions of summands to normal form, or leaves them as they are when rewriting
/// is disabled.
///
/// Rewriting decides conditions that syntactic simplification cannot, such as `0 == 6` or
/// `n + 1 == n + 2`, so that the summands with such a condition are dropped. A rewriter never
/// changes the value of a condition, only its form.
pub struct ConditionRewriter<'a, R> {
    rewriter: Option<&'a mut R>,
}

impl<'a, R: RewriteEngine> ConditionRewriter<'a, R> {
    /// Rewrites with `rewriter`, which must be built from a data specification that contains the
    /// sorts and functions of the conditions.
    pub fn new(rewriter: &'a mut R) -> Self {
        Self {
            rewriter: Some(rewriter),
        }
    }

    /// Leaves every condition as it is.
    pub fn disabled() -> Self {
        Self { rewriter: None }
    }

    /// A term equal to `condition`: its normal form, or `condition` itself when rewriting is
    /// disabled.
    pub fn rewrite(&mut self, condition: DataExpression) -> DataExpression {
        match &mut self.rewriter {
            Some(rewriter) if is_first_order(&condition) => rewriter.rewrite(&condition),
            _ => condition,
        }
    }

    /// The rewriter, or `None` when rewriting is disabled.
    pub fn engine(&mut self) -> Option<&mut R> {
        self.rewriter.as_deref_mut()
    }

    /// Returns true only if rewriting is enabled and `condition` is `false`. A condition that
    /// rewrites to `false` has no transitions, so its summand is dropped.
    pub fn is_false(&self, condition: &DataExpression) -> bool {
        self.rewriter.is_some() && condition.is_false()
    }
}
