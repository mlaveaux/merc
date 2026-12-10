use merc_data::BasicSort;
use merc_data::DataExpression;
use merc_data::DataFunctionSymbol;
use merc_data::DataVariable;
use merc_data::SortExpression;
use merc_equations::Arguments;
use merc_equations::EquationIndex;
use merc_equations::ParameterisedSystem;
use merc_equations::Visitor;
use merc_equations::eliminate_constant_parameters;
use merc_equations::remove_unused_parameters;
use merc_equations::retained;
use merc_sabre::RewriteSpecification;
use merc_sabre::SabreRewriter;

/// An instantiation of `target` with `arguments` under `guard`.
struct Call {
    guard: DataExpression,
    target: usize,
    arguments: Vec<DataExpression>,
}

/// A system whose equations observe some data and instantiate each other.
struct System {
    parameters: Vec<Vec<DataVariable>>,
    observed: Vec<Vec<DataExpression>>,
    calls: Vec<Vec<Call>>,
    initial: (EquationIndex, Vec<DataExpression>),
}

impl ParameterisedSystem for System {
    fn num_equations(&self) -> usize {
        self.parameters.len()
    }

    fn parameters(&self, equation: EquationIndex) -> &[DataVariable] {
        &self.parameters[equation.value()]
    }

    fn initial(&self) -> (EquationIndex, &[DataExpression]) {
        (self.initial.0, &self.initial.1)
    }

    fn global_variables(&self) -> &[DataVariable] {
        &[]
    }

    fn retain_global_variables(&mut self, keep: &[bool]) {
        debug_assert!(keep.is_empty(), "the system has no global variables");
    }

    fn map_initial<F: FnMut(&DataExpression) -> DataExpression>(&mut self, f: &mut F) {
        for argument in &mut self.initial.1 {
            *argument = f(argument);
        }
    }

    fn visit<V: Visitor>(&self, equation: EquationIndex, visitor: &mut V) {
        for expression in &self.observed[equation.value()] {
            visitor.observe(expression);
        }
        for call in &self.calls[equation.value()] {
            visitor.instantiation(
                std::slice::from_ref(&call.guard),
                &[],
                EquationIndex::new(call.target),
                Arguments::Full(&call.arguments),
            );
        }
    }

    fn map_data<F>(&mut self, equation: EquationIndex, f: &mut F)
    where
        F: FnMut(&[DataVariable], &DataExpression) -> DataExpression,
    {
        for expression in &mut self.observed[equation.value()] {
            *expression = f(&[], expression);
        }
        for call in &mut self.calls[equation.value()] {
            call.guard = f(&[], &call.guard);
            for argument in &mut call.arguments {
                *argument = f(&[], argument);
            }
        }
    }

    fn retain_parameters(&mut self, equation: EquationIndex, keep: &[bool]) {
        let index = equation.value();
        self.parameters[index] = retained(std::mem::take(&mut self.parameters[index]), keep);
        for calls in &mut self.calls {
            for call in calls.iter_mut().filter(|call| call.target == equation.value()) {
                call.arguments = retained(std::mem::take(&mut call.arguments), keep);
            }
        }
        if self.initial.0 == equation {
            self.initial.1 = retained(std::mem::take(&mut self.initial.1), keep);
        }
    }
}

fn d_sort() -> SortExpression {
    SortExpression::from(BasicSort::new("D"))
}

fn constant(name: &str) -> DataExpression {
    DataFunctionSymbol::with_sort(name, d_sort().copy()).into()
}

fn variable(name: &str) -> DataVariable {
    DataVariable::with_sort(name, d_sort().copy())
}

fn call(guard: bool, target: usize, arguments: &[DataExpression]) -> Call {
    Call {
        guard: DataExpression::bool_literal(guard),
        target,
        arguments: arguments.to_vec(),
    }
}

fn names(variables: &[DataVariable]) -> Vec<String> {
    variables.iter().map(|variable| variable.name().to_string()).collect()
}

/// `X(a, b) = observe(a) ∧ Y(a, b)` and `Y(c, d) = X(c, d)`: `a` is observed and `c` flows into
/// it, while `b` and `d` only flow into each other.
#[test]
#[cfg_attr(miri, ignore)]
fn test_parameters_that_only_feed_each_other_are_removed() {
    let (a, b, c, d) = (variable("a"), variable("b"), variable("c"), variable("d"));
    let mut system = System {
        parameters: vec![vec![a.clone(), b.clone()], vec![c.clone(), d.clone()]],
        observed: vec![vec![a.clone().into()], vec![]],
        calls: vec![
            vec![call(true, 1, &[a.into(), b.into()])],
            vec![call(true, 0, &[c.into(), d.into()])],
        ],
        initial: (EquationIndex::new(0), vec![constant("c1"), constant("c2")]),
    };

    let removed = remove_unused_parameters(&mut system);
    assert_eq!(names(&removed[0]), ["b"]);
    assert_eq!(names(&removed[1]), ["d"]);
    assert_eq!(names(&system.parameters[0]), ["a"]);
    assert_eq!(names(&system.parameters[1]), ["c"]);
    assert_eq!(system.initial.1, [constant("c1")]);
    assert_eq!(system.calls[0][0].arguments.len(), 1);
}

/// `X(a) = Y(c1) ∧ Y(a)`, `Y(b) = X(b) ∧ (false → X(c2))` and `Z(e)`, with `X(c1)` initial: the
/// value `c1` reaches every reachable parameter, the instantiation under `false` does not count,
/// and the parameter of the unreached `Z` stays.
#[test]
#[cfg_attr(miri, ignore)]
fn test_constants_propagate_between_equations() {
    let (a, b, e) = (variable("a"), variable("b"), variable("e"));
    let mut system = System {
        parameters: vec![vec![a.clone()], vec![b.clone()], vec![e.clone()]],
        observed: vec![vec![a.clone().into()], vec![b.clone().into()], vec![e.into()]],
        calls: vec![
            vec![call(true, 1, &[constant("c1")]), call(true, 1, &[a.into()])],
            vec![call(true, 0, &[b.clone().into()]), call(false, 0, &[constant("c2")])],
            vec![],
        ],
        initial: (EquationIndex::new(0), vec![constant("c1")]),
    };

    let mut rewriter = SabreRewriter::new(&RewriteSpecification::default());
    let eliminated = eliminate_constant_parameters(&mut system, &mut rewriter);
    assert_eq!(eliminated[0], [(variable("a"), constant("c1"))]);
    assert_eq!(eliminated[1], [(b, constant("c1"))]);
    assert!(eliminated[2].is_empty());
    assert_eq!(system.observed[0], [constant("c1")]);
    assert_eq!(names(&system.parameters[2]), ["e"]);
}

/// With `true → X(c2)` instead, `X` gets two values, and so does `Y`, through `Y(a)`.
#[test]
#[cfg_attr(miri, ignore)]
fn test_two_values_make_a_parameter_vary() {
    let (a, b) = (variable("a"), variable("b"));
    let mut system = System {
        parameters: vec![vec![a.clone()], vec![b.clone()]],
        observed: vec![vec![a.clone().into()], vec![b.clone().into()]],
        calls: vec![
            vec![call(true, 1, &[a.into()])],
            vec![call(true, 0, &[b.into()]), call(true, 0, &[constant("c2")])],
        ],
        initial: (EquationIndex::new(0), vec![constant("c1")]),
    };

    let mut rewriter = SabreRewriter::new(&RewriteSpecification::default());
    let eliminated = eliminate_constant_parameters(&mut system, &mut rewriter);
    assert!(eliminated.iter().all(Vec::is_empty));
    assert_eq!(system.parameters.iter().map(Vec::len).collect::<Vec<_>>(), [1, 1]);
}
