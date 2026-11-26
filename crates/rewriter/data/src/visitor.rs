use std::convert::Infallible;
use std::ops::ControlFlow;

use merc_aterm::Symb;
use merc_aterm::Term;
use merc_utilities::Step;
use merc_utilities::Visit;

use crate::DataExpressionKind;
use crate::DataExpressionRef;

/// A top-down traversal over data expressions that threads a context down the term.
///
/// A visitor implements [DataExpressionVisitor::visit_node], which is called with the
/// [DataExpressionKind] of every node and matches on the kinds it cares about; the remaining ones
/// keep descending by returning [Step::Into]. Every call returns a [Visit], so a traversal that
/// has found what it was looking for stops without walking the rest of the term, and subterms
/// that cannot contribute are skipped with [Step::Prune]. The context is passed from a node to its
/// children, which lets a visitor track where it is without maintaining a stack of its own.
///
/// Terms are maximally shared, so the same subterm is typically reachable along many paths. A
/// visitor whose work per node is not trivial should remember the nodes it has seen and prune the
/// repeats, which keeps the traversal linear in the size of the term graph rather than of the tree
/// it unfolds to. Every node is a subterm of the visited expression and is passed with its
/// lifetime `'a`, so it can be kept as such a [DataExpressionRef] for as long as the expression is
/// borrowed.
///
/// The traversal only inspects terms; [Step::Replace] is uninhabited here because a rewritten
/// term has to be rebuilt bottom-up, which is what `TermBuilder` is for.
///
/// The children of a node are the arguments of an application (not its head), the body of a
/// binder, and the values of the declarations of a where clause followed by its body. Variables,
/// function symbols and machine numbers have none, so the [Step] returned for them is ignored.
/// The variables bound by binders and where clauses are not visited as variables, only their
/// occurrences in the body are, so a visitor that needs to tell bound occurrences from free ones
/// handles [DataExpressionKind::Abstraction] and [DataExpressionKind::WhereClause] itself.
pub trait DataExpressionVisitor<'a> {
    /// Threaded from a node to its children.
    type Context: Copy;

    /// Produced when the traversal stops early.
    type Break;

    type Error;

    /// Called on every node that is reached, before its children.
    fn visit_node(
        &mut self,
        kind: &DataExpressionKind<'a>,
        context: Self::Context,
    ) -> Visit<Infallible, Self::Context, Self::Break, Self::Error>;

    /// Visits `expr` and, unless [DataExpressionVisitor::visit_node] breaks or prunes, its
    /// subexpressions.
    fn try_visit(
        &mut self,
        expr: &DataExpressionRef<'a>,
        context: Self::Context,
    ) -> Result<Option<Self::Break>, Self::Error> {
        traverse(expr, context, |_expr, kind, context| self.visit_node(kind, context))
    }

    /// See [DataExpressionVisitor::try_visit], for visitors that cannot fail.
    fn visit(&mut self, expr: &DataExpressionRef<'a>, context: Self::Context) -> Option<Self::Break>
    where
        Self: DataExpressionVisitor<'a, Error = Infallible>,
    {
        match self.try_visit(expr, context) {
            Ok(result) => result,
            Err(error) => match error {},
        }
    }
}

/// Visits `expr` and its subexpressions top-down, calling `visitor` on every node.
///
/// See [DataExpressionVisitor] for the meaning of the context and the return value; implement
/// that trait directly when the node kinds need to be treated differently.
pub fn try_visit_data_expr<'a, C, T, E, F>(
    expr: &DataExpressionRef<'a>,
    context: C,
    mut visitor: F,
) -> Result<Option<T>, E>
where
    C: Copy,
    F: FnMut(&DataExpressionRef<'a>, C) -> Visit<Infallible, C, T, E>,
{
    traverse(expr, context, |expr, _kind, context| visitor(expr, context))
}

/// See [try_visit_data_expr], for visitors that cannot fail.
pub fn visit_data_expr<'a, C, T, F>(expr: &DataExpressionRef<'a>, context: C, mut visitor: F) -> Option<T>
where
    C: Copy,
    F: FnMut(&DataExpressionRef<'a>, C) -> ControlFlow<T, Step<Infallible, C>>,
{
    match try_visit_data_expr::<C, T, Infallible, _>(expr, context, |expr, context| Ok(visitor(expr, context))) {
        Ok(result) => result,
        Err(error) => match error {},
    }
}

/// The single traversal behind [DataExpressionVisitor] and [try_visit_data_expr]. It keeps its
/// own worklist rather than using the call stack, so a term that is deeper than the stack can
/// hold is still traversed.
fn traverse<'a, C, T, E, F>(expr: &DataExpressionRef<'a>, context: C, mut visitor: F) -> Result<Option<T>, E>
where
    C: Copy,
    F: FnMut(&DataExpressionRef<'a>, &DataExpressionKind<'a>, C) -> Visit<Infallible, C, T, E>,
{
    let mut stack: Vec<(DataExpressionRef<'a>, C)> = vec![(expr.copy(), context)];

    while let Some((expr, context)) = stack.pop() {
        let kind = expr.kind();
        let context = match visitor(&expr, &kind, context)? {
            ControlFlow::Break(result) => return Ok(Some(result)),
            ControlFlow::Continue(Step::Prune) => continue,
            ControlFlow::Continue(Step::Replace(replacement)) => match replacement {},
            ControlFlow::Continue(Step::Into(context)) => context,
        };

        // The children are pushed in reverse, so that they are visited left to right.
        match kind {
            DataExpressionKind::Variable(_)
            | DataExpressionKind::FunctionSymbol(_)
            | DataExpressionKind::MachineNumber(_) => {}
            DataExpressionKind::Application(_) => {
                // Reuses the classification above, `expr.data_arguments()` would classify again.
                stack.extend(kind.data_arguments().rev().map(|argument| (argument, context)));
            }
            DataExpressionKind::Abstraction(_) => stack.push((expr.arg(2).into(), context)),
            DataExpressionKind::WhereClause(_) => {
                stack.push((expr.arg(0).into(), context));
                // The declarations form a cons list of `DataVarIdInit(variable, value)`.
                let mut declarations = Vec::new();
                let mut list = expr.arg(1);
                while list.get_head_symbol().arity() == 2 {
                    declarations.push(list.arg(0).arg(1));
                    list = list.arg(1);
                }
                for value in declarations.into_iter().rev() {
                    stack.push((value.into(), context));
                }
            }
        }
    }

    Ok(None)
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;
    use std::ops::ControlFlow;

    use ahash::AHashSet;
    use merc_utilities::Step;
    use merc_utilities::Visit;

    use crate::BinderType;
    use crate::DataAbstraction;
    use crate::DataExpression;
    use crate::DataExpressionKind;
    use crate::DataExpressionRef;
    use crate::DataVariable;
    use crate::DataWhereClause;
    use crate::DataWhrDecl;
    use crate::SortExpression;
    use crate::visitor::DataExpressionVisitor;
    use crate::visitor::visit_data_expr;

    /// Collects the name of every function symbol in the order in which it is visited.
    #[derive(Default)]
    struct SymbolNames {
        names: Vec<String>,
    }

    impl<'a> DataExpressionVisitor<'a> for SymbolNames {
        type Context = ();
        type Break = Infallible;
        type Error = Infallible;

        fn visit_node(
            &mut self,
            kind: &DataExpressionKind<'a>,
            context: (),
        ) -> Visit<Infallible, (), Infallible, Infallible> {
            match kind {
                DataExpressionKind::FunctionSymbol(symbol) => self.names.push(symbol.name().value().to_string()),
                DataExpressionKind::Application(application) => self
                    .names
                    .push(application.data_function_symbol().name().value().to_string()),
                _ => {}
            }
            Ok(ControlFlow::Continue(Step::Into(context)))
        }
    }

    #[test]
    fn test_visit_order_is_top_down() {
        let term = DataExpression::from_string("f(g(a), b)").unwrap();

        let mut visitor = SymbolNames::default();
        assert!(visitor.visit(&term.copy(), ()).is_none());
        assert_eq!(visitor.names, ["f", "g", "a", "b"]);
    }

    #[test]
    fn test_visit_breaks_early() {
        let variables = AHashSet::from_iter(["x".to_string()]);
        let term = DataExpression::from_string_untyped("f(g(x), h(x))", &variables).unwrap();

        // Counting the applications visited before the break shows that `h` is never reached.
        let mut visited = 0;
        let found = visit_data_expr(&term.copy(), (), |expr, context| {
            visited += 1;
            if let DataExpressionKind::Variable(variable) = expr.kind() {
                ControlFlow::Break(variable.protect())
            } else {
                ControlFlow::Continue(Step::Into(context))
            }
        });

        assert!(found.is_some_and(|variable| variable.name() == "x"));
        assert_eq!(visited, 3, "expected f, g and x to be visited");
    }

    #[test]
    fn test_visit_prunes_subterms() {
        let term = DataExpression::from_string("f(g(a), b)").unwrap();

        let mut visited = Vec::new();
        let result: Option<Infallible> = visit_data_expr(&term.copy(), (), |expr, _context| {
            visited.push(format!("{expr}"));

            // Everything below `g` is skipped, so `a` is never visited.
            if format!("{expr}").starts_with("g") {
                ControlFlow::Continue(Step::Prune)
            } else {
                ControlFlow::Continue(Step::Into(()))
            }
        });

        assert!(result.is_none());
        assert_eq!(visited, ["f(g(a), b)", "g(a)", "b"]);
    }

    #[test]
    fn test_visit_threads_context() {
        let term = DataExpression::from_string("f(g(a), b)").unwrap();

        // The context is the depth of the node, which is one more than its parent's.
        let mut depths = Vec::new();
        let result: Option<Infallible> = visit_data_expr(&term.copy(), 0, |expr: &DataExpressionRef<'_>, depth| {
            depths.push((format!("{expr}"), depth));
            ControlFlow::Continue(Step::Into(depth + 1))
        });

        assert!(result.is_none());
        assert_eq!(
            depths,
            [
                ("f(g(a), b)".to_string(), 0),
                ("g(a)".to_string(), 1),
                ("a".to_string(), 2),
                ("b".to_string(), 1)
            ]
        );
    }

    /// Binders and where clauses are traversed: their bodies and declared values are visited, the
    /// binding occurrences of their variables are not.
    #[test]
    fn test_visit_binder_and_where_clause() {
        let x = DataVariable::with_sort("x", SortExpression::bool().copy());
        let y = DataVariable::with_sort("y", SortExpression::bool().copy());
        let lambda: DataExpression =
            DataAbstraction::new(BinderType::Lambda, std::slice::from_ref(&x), y.clone().into()).into();
        let clause: DataExpression =
            DataWhereClause::new(lambda, &[DataWhrDecl::new(y.clone(), x.clone().into())]).into();

        let mut variables = Vec::new();
        let _: Option<()> = visit_data_expr(&clause.copy(), (), |expr, context| {
            if let DataExpressionKind::Variable(variable) = expr.kind() {
                variables.push(variable.name().to_string());
            }
            ControlFlow::Continue(Step::Into(context))
        });
        assert_eq!(variables, ["x", "y"]);
    }
}
