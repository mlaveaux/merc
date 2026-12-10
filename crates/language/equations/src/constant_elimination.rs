use ahash::AHashSet;
use log::info;
use merc_data::DataExpression;
use merc_data::DataVariable;
use merc_data::free_variables;
use merc_data::is_bool_literal;
use merc_data::is_closed;
use merc_sabre::RewriteEngine;
use merc_sabre::is_first_order;
use merc_sabre::utilities::SliceSubstitution;

use crate::Arguments;
use crate::EquationIndex;
use crate::ParameterisedSystem;
use crate::Visitor;

/// What is known about the value of a parameter in the reachable instantiations.
#[derive(Clone, PartialEq, Eq)]
enum Value {
    /// No reachable instantiation of its equation has been found.
    Unreached,
    /// Every reachable instantiation found so far gives it this closed value, in normal form.
    Constant(DataExpression),
    /// Two instantiations give it different values, or one gives it a value that is not closed.
    Varying,
}

impl Value {
    /// The least upper bound of `self` and `Constant(value)`, or `Varying` for `None`; returns
    /// true iff `self` changed.
    fn join(&mut self, value: Option<DataExpression>) -> bool {
        let joined = match (&*self, value) {
            (Value::Varying, _) => return false,
            (_, None) => Value::Varying,
            (Value::Unreached, Some(value)) => Value::Constant(value),
            (Value::Constant(current), Some(value)) if *current == value => return false,
            (Value::Constant(_), Some(_)) => Value::Varying,
        };
        *self = joined;
        true
    }
}

/// Replaces the parameters that have the same closed value in every reachable instantiation of
/// their equation by that value, and removes them, as mCRL2's `lpsconstelm`, `pbesconstelm` and
/// `presconstelm`. Returns the eliminated parameters of every equation with their values.
///
/// The values are propagated from the initial instantiation along the instantiations whose
/// guards are not `false` once the constants of their equation are substituted, which is a
/// least fixpoint in which every parameter goes from unreached to one value to varying. Values
/// are compared after rewriting by `rewriter`, so a parameter may be kept although it is
/// constant, but never removed when it is not. The parameters of an equation that is never
/// reached are kept.
///
/// The expressions that the rewriters do not support (see [is_first_order]) cannot be rewritten
/// after the substitution, so a parameter that occurs in one is kept, and such a guard counts as
/// true.
///
/// # Preconditions
///
/// No bound variable has the name of a parameter of its equation, and `rewriter` is built from a
/// data specification that contains the sorts and functions of `system`.
pub fn eliminate_constant_parameters<S: ParameterisedSystem, R: RewriteEngine>(
    system: &mut S,
    rewriter: &mut R,
) -> Vec<Vec<(DataVariable, DataExpression)>> {
    let equations = system.num_equations();
    let mut values: Vec<Vec<Value>> = (0..equations)
        .map(|equation| {
            let index = EquationIndex::new(equation);
            let mut unsupported = Unsupported::default();
            system.visit(index, &mut unsupported);
            system
                .parameters(index)
                .iter()
                .map(|parameter| {
                    if unsupported.variables.contains(parameter) {
                        Value::Varying
                    } else {
                        Value::Unreached
                    }
                })
                .collect()
        })
        .collect();

    let (initial, arguments) = system.initial();
    let mut pending = Vec::new();
    for (position, argument) in arguments.iter().enumerate() {
        let value = (is_closed(argument) && is_first_order(argument)).then(|| rewriter.rewrite(argument));
        values[initial.value()][position].join(value);
    }
    pending.push(initial.value());

    while let Some(equation) = pending.pop() {
        let index = EquationIndex::new(equation);
        let (variables, constants) = constants(system.parameters(index), &values[equation]);
        let sigma = SliceSubstitution::new(&variables, &constants);
        let mut propagation = Propagation {
            rewriter: &mut *rewriter,
            sigma: &sigma,
            equation,
            values: &values[equation],
            joins: Vec::new(),
        };
        system.visit(index, &mut propagation);

        for (target, position, value) in propagation.joins {
            if values[target][position].join(value) && !pending.contains(&target) {
                pending.push(target);
            }
        }
    }

    // Substitute the constants of every equation, then remove them everywhere.
    let mut eliminated = Vec::with_capacity(equations);
    for (equation, values) in values.iter().enumerate() {
        let index = EquationIndex::new(equation);
        let (variables, constants) = constants(system.parameters(index), values);
        if !variables.is_empty() {
            let sigma = SliceSubstitution::new(&variables, &constants);
            system.map_data(index, &mut |_, expression| {
                if is_first_order(expression) {
                    rewriter.rewrite_with(expression, &sigma)
                } else {
                    expression.clone()
                }
            });
        }
        eliminated.push(variables.into_iter().zip(constants).collect::<Vec<_>>());
    }
    for (equation, values) in values.iter().enumerate() {
        if values.iter().any(|value| matches!(value, Value::Constant(_))) {
            let keep: Vec<bool> = values
                .iter()
                .map(|value| !matches!(value, Value::Constant(_)))
                .collect();
            system.retain_parameters(EquationIndex::new(equation), &keep);
        }
    }

    info!(
        "Constant elimination removed {} parameter(s)",
        eliminated.iter().map(Vec::len).sum::<usize>()
    );
    eliminated
}

/// The parameters whose value is constant, and these values.
fn constants(parameters: &[DataVariable], values: &[Value]) -> (Vec<DataVariable>, Vec<DataExpression>) {
    parameters
        .iter()
        .zip(values)
        .filter_map(|(parameter, value)| match value {
            Value::Constant(value) => Some((parameter.clone(), value.clone())),
            Value::Unreached | Value::Varying => None,
        })
        .unzip()
}

/// Collects the free variables of the expressions that the rewriters do not support.
#[derive(Default)]
struct Unsupported {
    variables: AHashSet<DataVariable>,
}

impl Unsupported {
    fn collect(&mut self, expression: &DataExpression) {
        if !is_first_order(expression) {
            free_variables(expression, &mut self.variables);
        }
    }
}

impl Visitor for Unsupported {
    fn observe(&mut self, expression: &DataExpression) {
        self.collect(expression);
    }

    fn instantiation(
        &mut self,
        guards: &[DataExpression],
        _bound: &[DataVariable],
        _target: EquationIndex,
        arguments: Arguments<'_>,
    ) {
        for guard in guards {
            self.collect(guard);
        }
        for position in 0..arguments.len() {
            if let Some(argument) = arguments.get(position) {
                self.collect(argument);
            }
        }
    }
}

/// Computes the values that the instantiations of one equation give, under the constants `sigma`
/// of that equation.
struct Propagation<'a, R> {
    rewriter: &'a mut R,
    sigma: &'a SliceSubstitution<'a>,
    /// The equation whose right-hand side is visited.
    equation: usize,
    /// The values of the parameters of the equation, for the arguments that keep them.
    values: &'a [Value],
    /// `(target, position, value)`, with `None` for a value that is not constant.
    joins: Vec<(usize, usize, Option<DataExpression>)>,
}

impl<R: RewriteEngine> Visitor for Propagation<'_, R> {
    fn observe(&mut self, _expression: &DataExpression) {}

    fn instantiation(
        &mut self,
        guards: &[DataExpression],
        _bound: &[DataVariable],
        target: EquationIndex,
        arguments: Arguments<'_>,
    ) {
        debug_assert!(
            matches!(arguments, Arguments::Full(_)) || target.value() == self.equation,
            "an argument that keeps a value only occurs in an instantiation of the equation itself"
        );
        let disabled = guards.iter().any(|guard| {
            is_first_order(guard) && is_bool_literal(&self.rewriter.rewrite_with(guard, self.sigma), false)
        });
        if disabled {
            return;
        }

        for position in 0..arguments.len() {
            let value = match arguments.get(position) {
                // A value with a variable, also a bound one, differs between instantiations.
                Some(argument) if is_first_order(argument) => {
                    let value = self.rewriter.rewrite_with(argument, self.sigma);
                    is_closed(&value).then_some(value)
                }
                Some(_) => None,
                // The parameter keeps its value, which is only constant if it is constant here.
                None => match &self.values[position] {
                    Value::Constant(value) => Some(value.clone()),
                    Value::Unreached | Value::Varying => None,
                },
            };
            self.joins.push((target.value(), position, value));
        }
    }
}
