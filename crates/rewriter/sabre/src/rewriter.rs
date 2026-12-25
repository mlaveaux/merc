use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;

use merc_data::DataExpression;

use crate::utilities::RewriteSubstitution;
use crate::utilities::apply_substitution;

/// Rewrites terms to normal form.
///
/// The rewriters of this crate are split into an [InnerRewriter], which threads can share, and its
/// context. A [BoundRewriter] combines both into a [Rewriter].
pub trait Rewriter {
    /// Rewrites the given term into normal form.
    fn rewrite(&mut self, term: &DataExpression) -> DataExpression;

    /// Rewrites the given term into normal form, replacing its free variables according to
    /// `sigma`.
    ///
    /// `sigma` must map every variable in its domain to a term already in normal form, since
    /// replacements are spliced in without being rewritten again; substitution happens exactly
    /// once per free variable occurrence, but rewrite rules can still fire across the
    /// substitution boundary, so `rewrite_with(plus(x, 0), {x -> 5})` yields `5` rather than
    /// `plus(5, 0)`. Variables outside the domain of `sigma` are left unchanged.
    ///
    /// # Panics
    ///
    /// Panics if `term` contains a binder or where clause, whose bound variables would need
    /// capture-avoiding renaming.
    fn rewrite_with<S: RewriteSubstitution>(&mut self, term: &DataExpression, sigma: &S) -> DataExpression {
        self.rewrite(&apply_substitution(term, sigma))
    }
}

/// The part of a rewriter that does not change while rewriting, such as its automaton, so that
/// threads can share it by reference. Everything that changes is in a [InnerRewriter::Context], of
/// which every thread creates its own.
pub trait InnerRewriter: Sync {
    /// The state that rewriting changes: stacks, caches and metrics.
    type Context;

    /// Returns a new context for this rewriter.
    fn create_context(&self) -> Self::Context;

    /// Rewrites the given term into normal form, see [InnerRewriter::rewrite_with].
    fn rewrite(&self, context: &mut Self::Context, term: &DataExpression) -> DataExpression;

    /// Rewrites the given term into normal form, replacing its free variables according to
    /// `sigma`, as [Rewriter::rewrite_with] does.
    ///
    /// # Preconditions
    ///
    /// - `context` was created by [InnerRewriter::create_context] of this rewriter. Its caches hold
    ///   normal forms for the rules of the rewriter that it belongs to.
    /// - Those of [Rewriter::rewrite_with].
    ///
    /// # Postconditions
    ///
    /// - Up to the names of bound variables, the result is the one that a new context gives. What
    ///   the context was used for before only affects the time that rewriting takes.
    /// - Concurrent calls with different contexts do not affect each other's results.
    fn rewrite_with<S: RewriteSubstitution>(
        &self,
        context: &mut Self::Context,
        term: &DataExpression,
        sigma: &S,
    ) -> DataExpression {
        self.rewrite(context, &apply_substitution(term, sigma))
    }
}

/// A [Rewriter] that borrows an [InnerRewriter] and a context of it, for example to use a shared
/// rewriter where a [Rewriter] is expected.
pub struct BoundRewriter<'a, R: InnerRewriter> {
    /// The shared rewriter.
    pub rewriter: &'a R,
    /// The context that `rewriter` created.
    pub context: &'a mut R::Context,
}

impl<'a, R: InnerRewriter> BoundRewriter<'a, R> {
    /// Combines `rewriter` with `context`, which it must have created, see
    /// [InnerRewriter::rewrite_with].
    pub fn new(rewriter: &'a R, context: &'a mut R::Context) -> Self {
        BoundRewriter { rewriter, context }
    }
}

impl<R: InnerRewriter> Rewriter for BoundRewriter<'_, R> {
    fn rewrite(&mut self, term: &DataExpression) -> DataExpression {
        self.rewriter.rewrite(self.context, term)
    }

    fn rewrite_with<S: RewriteSubstitution>(&mut self, term: &DataExpression, sigma: &S) -> DataExpression {
        self.rewriter.rewrite_with(self.context, term, sigma)
    }
}

/// Identifies a rewriter or an enumerator, to check that a context is used with the one that
/// created it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OwnerId(usize);

impl OwnerId {
    /// Returns an id that no other call returns.
    pub fn unique() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        // Only the uniqueness of the value matters, so it orders nothing.
        OwnerId(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}
