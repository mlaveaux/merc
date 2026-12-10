use std::collections::HashMap;
use std::convert::Infallible;
use std::ops::ControlFlow;
use std::rc::Rc;

use merc_aterm::ATermList;

use merc_data::DataExpression;
use merc_data::DataExpressionRef;
use merc_data::DataVariable;
use merc_equations::Arguments;
use merc_equations::EquationIndex;
use merc_equations::ParameterisedSystem;
use merc_equations::Visitor;
use merc_equations::retained;
use merc_utilities::Step;
use merc_utilities::Visit;

use crate::Pbes;
use crate::PbesExpression;
use crate::PbesExpressionRef;
use crate::PbesExpressionVisitor;
use crate::PbesFold;
use crate::PbesKind;
use crate::PropositionalVariable;
use crate::PropositionalVariableInstantiation;
use crate::PropositionalVariableInstantiationRef;
use crate::fold_pbes_expr_in_context;

/// A [Pbes] as a [ParameterisedSystem], with its equations indexed by the name of their
/// propositional variable.
///
/// A data expression of a formula is observed, and the guard of an instantiation is every data
/// operand next to a subformula that contains it: `c` for `φ` in `c && φ` and `c => φ`, and `!c`
/// for `φ` in `c || φ` and `φ => c`. When the guard is `false`, the instantiation does not
/// influence the solution, whatever the polarity of the subformula.
pub struct IndexedPbes {
    pbes: Pbes,
    /// The index of the equation of every propositional variable.
    index: HashMap<String, usize>,
    /// The parameters of every equation, which [ParameterisedSystem::parameters] lends.
    parameters: Vec<Vec<DataVariable>>,
    /// The arguments of the initial instantiation.
    initial: Vec<DataExpression>,
}

impl IndexedPbes {
    /// Indexes the equations of `pbes`.
    pub fn new(pbes: Pbes) -> Self {
        let index = pbes
            .equations
            .iter()
            .enumerate()
            .map(|(index, equation)| (equation.variable.name().value().to_string(), index))
            .collect();
        let parameters = pbes
            .equations
            .iter()
            .map(|equation| equation.variable.parameters().iter().collect())
            .collect();
        let initial = pbes.initial_state.arguments().iter().collect();
        IndexedPbes {
            pbes,
            index,
            parameters,
            initial,
        }
    }

    /// Consumes `self`, returning the PBES.
    pub fn into_pbes(self) -> Pbes {
        self.pbes
    }

    /// The index of the equation of the propositional variable `name`.
    fn equation(&self, name: &str) -> EquationIndex {
        EquationIndex::new(
            *self
                .index
                .get(name)
                .unwrap_or_else(|| panic!("the propositional variable {name} has no equation")),
        )
    }
}

/// The data expression of `expr` when it is one, including the constants `true` and `false`.
fn as_data(expr: &PbesExpressionRef<'_>) -> Option<DataExpression> {
    match expr.kind() {
        PbesKind::True => Some(DataExpression::bool_literal(true)),
        PbesKind::False => Some(DataExpression::bool_literal(false)),
        PbesKind::Data(data) => Some(data.protect()),
        _ => None,
    }
}

/// A node on the path from the root of a formula, see [Walk].
struct Frame {
    parent: Option<usize>,
    guard: Option<DataExpression>,
    bound: Vec<DataVariable>,
}

/// Presents a formula to a [Visitor]. The context of the traversal is the index of a [Frame],
/// whose chain of parents gives the guards and bound variables on the path. A node passes one
/// context to both of its operands; that is enough for the guards, since the guard of `c && φ` is
/// the data operand `c`, which is a leaf without instantiations.
struct Walk<'a, V> {
    system: &'a IndexedPbes,
    visitor: &'a mut V,
    frames: Vec<Frame>,
}

impl<V> Walk<'_, V> {
    /// A frame below `parent` with `guard` and `bound`, or `parent` itself when both are empty.
    fn push(&mut self, parent: usize, guard: Option<DataExpression>, bound: Vec<DataVariable>) -> usize {
        if guard.is_none() && bound.is_empty() {
            return parent;
        }
        self.frames.push(Frame {
            parent: Some(parent),
            guard,
            bound,
        });
        self.frames.len() - 1
    }

    /// Continues into the operands with the frame `push` gives.
    fn into(
        &mut self,
        parent: usize,
        guard: Option<DataExpression>,
        bound: Vec<DataVariable>,
    ) -> Visit<Infallible, usize, Infallible, Infallible> {
        Ok(ControlFlow::Continue(Step::Into(self.push(parent, guard, bound))))
    }
}

impl<V: Visitor> PbesExpressionVisitor for Walk<'_, V> {
    type Context = usize;
    type Break = Infallible;
    type Error = Infallible;

    fn visit_data(
        &mut self,
        expr: &DataExpressionRef<'_>,
        context: usize,
    ) -> Visit<Infallible, usize, Infallible, Infallible> {
        self.visitor.observe(&expr.protect());
        Ok(ControlFlow::Continue(Step::Into(context)))
    }

    fn visit_instantiation(
        &mut self,
        instantiation: &PropositionalVariableInstantiationRef<'_>,
        context: usize,
    ) -> Visit<Infallible, usize, Infallible, Infallible> {
        let mut guards = Vec::new();
        let mut bound = Vec::new();
        let mut frame = Some(context);
        while let Some(index) = frame {
            let Frame {
                parent,
                guard,
                bound: variables,
            } = &self.frames[index];
            guards.extend(guard.iter().cloned());
            bound.extend(variables.iter().cloned());
            frame = *parent;
        }
        let arguments: Vec<DataExpression> = instantiation.arguments().iter().collect();
        self.visitor.instantiation(
            &guards,
            &bound,
            self.system.equation(instantiation.name().value()),
            Arguments::Full(&arguments),
        );
        Ok(ControlFlow::Continue(Step::Into(context)))
    }

    fn visit_and(
        &mut self,
        lhs: &PbesExpressionRef<'_>,
        rhs: &PbesExpressionRef<'_>,
        context: usize,
    ) -> Visit<Infallible, usize, Infallible, Infallible> {
        let guard = as_data(lhs).or_else(|| as_data(rhs));
        self.into(context, guard, Vec::new())
    }

    fn visit_or(
        &mut self,
        lhs: &PbesExpressionRef<'_>,
        rhs: &PbesExpressionRef<'_>,
        context: usize,
    ) -> Visit<Infallible, usize, Infallible, Infallible> {
        let guard = as_data(lhs)
            .or_else(|| as_data(rhs))
            .map(|data| DataExpression::negation(&data));
        self.into(context, guard, Vec::new())
    }

    fn visit_imp(
        &mut self,
        lhs: &PbesExpressionRef<'_>,
        rhs: &PbesExpressionRef<'_>,
        context: usize,
    ) -> Visit<Infallible, usize, Infallible, Infallible> {
        // `lhs => rhs` is `!lhs || rhs`.
        let guard = as_data(lhs).or_else(|| as_data(rhs).map(|data| DataExpression::negation(&data)));
        self.into(context, guard, Vec::new())
    }

    fn visit_forall(
        &mut self,
        variables: &ATermList<DataVariable>,
        _body: &PbesExpressionRef<'_>,
        context: usize,
    ) -> Visit<Infallible, usize, Infallible, Infallible> {
        self.into(context, None, variables.iter().collect())
    }

    fn visit_exists(
        &mut self,
        variables: &ATermList<DataVariable>,
        _body: &PbesExpressionRef<'_>,
        context: usize,
    ) -> Visit<Infallible, usize, Infallible, Infallible> {
        self.into(context, None, variables.iter().collect())
    }
}

impl ParameterisedSystem for IndexedPbes {
    fn num_equations(&self) -> usize {
        self.pbes.equations.len()
    }

    fn parameters(&self, equation: EquationIndex) -> &[DataVariable] {
        &self.parameters[equation.value()]
    }

    fn initial(&self) -> (EquationIndex, &[DataExpression]) {
        (self.equation(self.pbes.initial_state.name().value()), &self.initial)
    }

    fn global_variables(&self) -> &[DataVariable] {
        &self.pbes.global_variables
    }

    fn retain_global_variables(&mut self, keep: &[bool]) {
        self.pbes.global_variables = retained(std::mem::take(&mut self.pbes.global_variables), keep);
    }

    fn map_initial<F: FnMut(&DataExpression) -> DataExpression>(&mut self, f: &mut F) {
        self.initial = self.initial.iter().map(&mut *f).collect();
        self.pbes.initial_state =
            PropositionalVariableInstantiation::new(self.pbes.initial_state.name().value(), &self.initial);
    }

    fn visit<V: Visitor>(&self, equation: EquationIndex, visitor: &mut V) {
        let mut walk = Walk {
            system: self,
            visitor,
            frames: vec![Frame {
                parent: None,
                guard: None,
                bound: Vec::new(),
            }],
        };
        let formula = &self.pbes.equations[equation.value()].formula;
        walk.visit(&formula.copy(), 0);
    }

    fn map_data<F>(&mut self, equation: EquationIndex, f: &mut F)
    where
        F: FnMut(&[DataVariable], &DataExpression) -> DataExpression,
    {
        let formula = &mut self.pbes.equations[equation.value()].formula;
        *formula = rebuild(formula, f, None);
    }

    fn retain_parameters(&mut self, equation: EquationIndex, keep: &[bool]) {
        let target = self.pbes.equations[equation.value()]
            .variable
            .name()
            .value()
            .to_string();
        for other in &mut self.pbes.equations {
            other.formula = rebuild(
                &other.formula,
                &mut |_, expression: &DataExpression| expression.clone(),
                Some((&target, keep)),
            );
        }

        let parameters = retained(std::mem::take(&mut self.parameters[equation.value()]), keep);
        self.pbes.equations[equation.value()].variable = PropositionalVariable::new(&target, &parameters);
        self.parameters[equation.value()] = parameters;
        if self.pbes.initial_state.name().value() == target {
            self.initial = retained(std::mem::take(&mut self.initial), keep);
            self.pbes.initial_state = PropositionalVariableInstantiation::new(&target, &self.initial);
        }
    }
}

/// `formula` with every data expression `e`, also every argument of an instantiation, replaced by
/// `f(bound, e)`, where `bound` holds the variables of the quantifiers around `e`, and the arguments of the instantiations of `filter.0` restricted to the positions
/// set in `filter.1`.
fn rebuild<F>(formula: &PbesExpression, f: &mut F, filter: Option<(&str, &[bool])>) -> PbesExpression
where
    F: FnMut(&[DataVariable], &DataExpression) -> DataExpression,
{
    // The context is the variables bound by the enclosing quantifiers, outermost first.
    let enter = |kind: &PbesKind<'_>, bound: Rc<[DataVariable]>| match kind {
        PbesKind::Forall(variables, _) | PbesKind::Exists(variables, _) => {
            bound.iter().cloned().chain(variables.iter()).collect()
        }
        _ => bound,
    };

    let mut cache = HashMap::new();
    fold_pbes_expr_in_context(&formula.copy(), Rc::from([]), &mut cache, enter, |expr, node, bound| match node {
        PbesFold::True | PbesFold::False => expr.protect(),
        PbesFold::Data(value) => PbesExpression::from(f(&bound, &value.protect())),
        PbesFold::Instantiation(value) => {
            let name = value.name().value().to_string();
            let mut arguments: Vec<DataExpression> =
                value.arguments().iter().map(|argument| f(&bound, &argument)).collect();
            if let Some((target, keep)) = filter
                && name == target
            {
                arguments = retained(arguments, keep);
            }
            PropositionalVariableInstantiation::new(&name, &arguments).into()
        }
        PbesFold::Not(body) => PbesExpression::not(&body),
        PbesFold::And(lhs, rhs) => PbesExpression::and(&lhs, &rhs),
        PbesFold::Or(lhs, rhs) => PbesExpression::or(&lhs, &rhs),
        PbesFold::Imp(lhs, rhs) => PbesExpression::imp(&lhs, &rhs),
        PbesFold::Forall(variables, body) => PbesExpression::forall(&variables.iter().collect::<Vec<_>>(), &body),
        PbesFold::Exists(variables, body) => PbesExpression::exists(&variables.iter().collect::<Vec<_>>(), &body),
    })
}

#[cfg(test)]
mod tests {
    use merc_data::DataExpression;
    use merc_data::DataVariable;
    use merc_data::Mcrl2DataSpecification;
    use merc_data::SortExpression;
    use merc_equations::eliminate_constant_parameters;
    use merc_equations::instantiate_global_variables;
    use merc_equations::remove_unused_global_variables;
    use merc_equations::remove_unused_parameters;
    use merc_sabre::RewriteSpecification;
    use merc_sabre::SabreRewriter;

    use super::IndexedPbes;
    use crate::FixpointSymbol;
    use crate::Pbes;
    use crate::PbesEquation;
    use crate::PbesExpression;
    use crate::PropositionalVariable;
    use crate::PropositionalVariableInstantiation;

    fn boolean(name: &str) -> DataVariable {
        DataVariable::with_sort(name, SortExpression::bool().copy())
    }

    fn data(variable: &DataVariable) -> DataExpression {
        variable.clone().into()
    }

    fn instantiation(name: &str, arguments: &[DataExpression]) -> PbesExpression {
        PropositionalVariableInstantiation::new(name, arguments).into()
    }

    fn equation(name: &str, parameters: &[DataVariable], formula: PbesExpression) -> PbesEquation {
        PbesEquation::new(
            FixpointSymbol::Nu,
            PropositionalVariable::new(name, parameters),
            formula,
        )
    }

    fn indexed(equations: Vec<PbesEquation>, initial: &[DataExpression]) -> IndexedPbes {
        IndexedPbes::new(Pbes::new(
            Mcrl2DataSpecification::default(),
            Vec::new(),
            equations,
            PropositionalVariableInstantiation::new("X", initial),
        ))
    }

    /// `X(b) = b => Y(b, b)` and `Y(p, q) = val(p) || Y(p, q)`: `q` only feeds itself.
    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_parameter_that_only_feeds_itself_is_removed() {
        let (b, p, q) = (boolean("b"), boolean("p"), boolean("q"));
        let mut system = indexed(
            vec![
                equation(
                    "X",
                    std::slice::from_ref(&b),
                    PbesExpression::imp(&data(&b).into(), &instantiation("Y", &[data(&b), data(&b)])),
                ),
                equation(
                    "Y",
                    &[p.clone(), q.clone()],
                    PbesExpression::or(&data(&p).into(), &instantiation("Y", &[data(&p), data(&q)])),
                ),
            ],
            &[DataExpression::bool_literal(true)],
        );

        let removed = remove_unused_parameters(&mut system);
        assert!(removed[0].is_empty());
        assert_eq!(removed[1], [q]);
        let pbes = system.into_pbes();
        assert_eq!(
            pbes.equations[1].variable,
            PropositionalVariable::new("Y", std::slice::from_ref(&p))
        );
        assert_eq!(
            pbes.equations[0].formula,
            PbesExpression::imp(&data(&b).into(), &instantiation("Y", &[data(&b)]))
        );
    }

    /// `X(b, c) = val(c) && (b && X(b, !c))` with `X(false, true)`: the instantiation is guarded by
    /// `b`, which is `false`, so it does not count, and both parameters are constant.
    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_instantiation_under_a_false_guard_is_ignored() {
        let (b, c) = (boolean("b"), boolean("c"));
        let formula = PbesExpression::and(
            &data(&c).into(),
            &PbesExpression::and(
                &data(&b).into(),
                &instantiation("X", &[data(&b), DataExpression::negation(&data(&c))]),
            ),
        );
        let mut system = indexed(
            vec![equation("X", &[b.clone(), c.clone()], formula.clone())],
            &[DataExpression::bool_literal(false), DataExpression::bool_literal(true)],
        );

        let mut rewriter = SabreRewriter::new(&RewriteSpecification::default());
        let eliminated = eliminate_constant_parameters(&mut system, &mut rewriter);
        assert_eq!(eliminated[0].len(), 2);
        let pbes = system.into_pbes();
        assert!(pbes.equations[0].variable.parameters().is_empty());
        assert_eq!(pbes.initial_state, PropositionalVariableInstantiation::new("X", &[]));

        // With `b` true the instantiation counts, and `!true` differs from `true`.
        let mut system = indexed(
            vec![equation("X", &[b, c], formula)],
            &[DataExpression::bool_literal(true), DataExpression::bool_literal(true)],
        );
        let eliminated = eliminate_constant_parameters(&mut system, &mut rewriter);
        assert_eq!(eliminated[0].len(), 1, "only b is constant");
    }

    /// `glob g, h: Bool; X(b) = val(b) && X(b)` with `X(g)`: `h` occurs nowhere and is removed,
    /// `g` occurs in the initial instantiation, and instantiating it replaces it there.
    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_global_variables_are_removed_and_instantiated() {
        let (b, g, h) = (boolean("b"), boolean("g"), boolean("h"));
        let formula = PbesExpression::and(&data(&b).into(), &instantiation("X", &[data(&b)]));
        let mut system = IndexedPbes::new(Pbes::new(
            Mcrl2DataSpecification::default(),
            vec![g.clone(), h.clone()],
            vec![equation("X", std::slice::from_ref(&b), formula)],
            PropositionalVariableInstantiation::new("X", &[data(&g)]),
        ));

        assert_eq!(remove_unused_global_variables(&mut system), [h]);
        assert_eq!(system.pbes.global_variables, std::slice::from_ref(&g));

        let assignments = instantiate_global_variables(&mut system, |_| Some(DataExpression::bool_literal(false)))
            .expect("Bool has a value");
        assert_eq!(assignments.variables(), [g]);
        assert_eq!(assignments.values(), [DataExpression::bool_literal(false)]);
        assert!(system.pbes.global_variables.is_empty());
        assert_eq!(
            system.pbes.initial_state,
            PropositionalVariableInstantiation::new("X", &[DataExpression::bool_literal(false)])
        );
    }
}
