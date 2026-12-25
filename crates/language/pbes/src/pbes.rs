use std::collections::HashSet;
use std::fmt;
use std::ops::ControlFlow;

use ahash::AHashSet;
use merc_data::DataExpression;
use merc_data::DataExpressionKind;
use merc_data::DataVariable;
use merc_data::Mcrl2DataSpecification;
use merc_data::SortNormaliser;
use merc_data::collect_variables;
use merc_utilities::MercError;
use merc_utilities::TermTraverse;

use crate::FixpointSymbol;
use crate::PbesExpression;
use crate::PbesKind;
use crate::PropositionalVariable;
use crate::PropositionalVariableInstantiation;
use crate::fmt_variables;

/// An equation `σ X(d: D) = φ`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PbesEquation {
    pub symbol: FixpointSymbol,
    pub variable: PropositionalVariable,
    pub formula: PbesExpression,
}

/// A parameterised boolean equation system, whose data is typed and lowered into the terms that a
/// rewriter is built from.
///
/// # Invariant
///
/// The sorts are normalised, see [Pbes::normalise_sorts], and the data specification is complete, see
/// [Pbes::complete_data_specification], so a rewriter can be built from it. This holds for every PBES
/// that is read. It is assumed, and not checked, for a PBES that is built in memory.
#[derive(Clone)]
pub struct Pbes {
    pub data_specification: Mcrl2DataSpecification,
    /// Variables that may occur free in the equations, standing for arbitrary values.
    pub global_variables: Vec<DataVariable>,
    pub equations: Vec<PbesEquation>,
    pub initial_state: PropositionalVariableInstantiation,
}

impl PbesEquation {
    pub fn new(symbol: FixpointSymbol, variable: PropositionalVariable, formula: PbesExpression) -> Self {
        PbesEquation {
            symbol,
            variable,
            formula,
        }
    }
}

impl Pbes {
    /// Returns the data specification of this PBES extended with the system defined part, from
    /// which a rewriter can be built. A PBES that is read has such a data specification already;
    /// this is for making one for a PBES that is built in memory. This is
    /// [merc_lowering::complete_data_specification] with the data expressions of the equations, the
    /// global variables and the initial state as its context. A `.pbes` file stores only the user
    /// defined part.
    ///
    /// # Preconditions
    ///
    /// - The sorts of this PBES are normalised; otherwise the user defined part and the generated
    ///   part use different symbols for the same operation.
    ///
    /// # Errors
    ///
    /// See [merc_lowering::complete_data_specification].
    pub fn complete_data_specification(&self) -> Result<Mcrl2DataSpecification, MercError> {
        merc_lowering::complete_data_specification(
            &self.data_specification,
            self.data_expressions(),
            std::iter::empty(),
        )
    }

    /// Rewrites every sort of this PBES to its normal form with respect to its aliases: every
    /// reference to an alias of a non-structured sort is replaced by the normal form of its
    /// right-hand side, and a reference to an alias of a structured sort keeps its name.
    ///
    /// A PBES that is read is normalised already. Doing it again unfolds an alias that refers to
    /// itself through an inline `struct` once more.
    ///
    /// # Postconditions
    ///
    /// - Every sort in the result is in normal form with respect to the aliases of this PBES, as
    ///   defined above.
    /// - The result denotes the same PBES: only sort annotations change, and each is replaced by an
    ///   equal sort.
    pub fn normalise_sorts(&self) -> Pbes {
        let normaliser = SortNormaliser::new(self.data_specification.aliases());
        Pbes::new(
            normaliser.apply_data_specification(&self.data_specification),
            self.global_variables
                .iter()
                .map(|variable| normaliser.apply(variable))
                .collect(),
            self.equations
                .iter()
                .map(|equation| {
                    PbesEquation::new(
                        equation.symbol,
                        normaliser.apply(&equation.variable),
                        normaliser.apply(&equation.formula),
                    )
                })
                .collect(),
            normaliser.apply(&self.initial_state),
        )
    }

    /// The names of all variables in this PBES, free or bound, also those that a binder declares
    /// without using them.
    pub(crate) fn variable_names(&self) -> AHashSet<String> {
        let mut variables = AHashSet::new();
        let expressions = self.data_expressions();
        let mut visited = AHashSet::new();
        for expression in &expressions {
            collect_variables(expression, &mut variables);
            let _: Option<()> = expression.copy().visit_distinct(&mut visited, |_, kind| {
                match kind {
                    DataExpressionKind::Abstraction(binder) => variables.extend(binder.variables().iter()),
                    DataExpressionKind::WhereClause(clause) => variables.extend(
                        clause
                            .declarations()
                            .iter()
                            .map(|declaration| declaration.variable().protect()),
                    ),
                    _ => {}
                }
                ControlFlow::Continue(())
            });
        }
        variables.iter().map(|variable| variable.name().to_string()).collect()
    }

    /// The data expressions outside the data specification: the declared variables, the data
    /// expressions and arguments in the equations, and the arguments of the initial state.
    pub(crate) fn data_expressions(&self) -> Vec<DataExpression> {
        let mut expressions: Vec<DataExpression> = self
            .global_variables
            .iter()
            .cloned()
            .map(DataExpression::from)
            .collect();
        expressions.extend(self.initial_state.arguments().iter());

        // Every distinct subexpression is inspected once, however often it is shared.
        let mut visited = HashSet::new();
        for equation in &self.equations {
            expressions.extend(equation.variable.parameters().iter().map(DataExpression::from));
            let _: Option<()> = equation.formula.copy().visit_distinct(&mut visited, |_, kind| {
                match kind {
                    PbesKind::Data(data) => expressions.push(data.protect()),
                    PbesKind::Instantiation(instantiation) => expressions.extend(instantiation.arguments().iter()),
                    PbesKind::Forall(variables, _) | PbesKind::Exists(variables, _) => {
                        expressions.extend(variables.iter().map(DataExpression::from))
                    }
                    _ => {}
                }
                ControlFlow::Continue(())
            });
        }
        expressions
    }

    /// Returns this PBES with `f` applied to the right-hand side of every equation, in order.
    pub(crate) fn map_formulas<F>(&self, mut f: F) -> Pbes
    where
        F: FnMut(&PbesExpression) -> PbesExpression,
    {
        let equations = self
            .equations
            .iter()
            .map(|equation| PbesEquation::new(equation.symbol, equation.variable.clone(), f(&equation.formula)))
            .collect();
        Pbes::new(
            self.data_specification.clone(),
            self.global_variables.clone(),
            equations,
            self.initial_state.clone(),
        )
    }

    pub fn new(
        data_specification: Mcrl2DataSpecification,
        global_variables: Vec<DataVariable>,
        equations: Vec<PbesEquation>,
        initial_state: PropositionalVariableInstantiation,
    ) -> Self {
        Pbes {
            data_specification,
            global_variables,
            equations,
            initial_state,
        }
    }
}

impl fmt::Display for PbesEquation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {} = {};", self.symbol, self.variable, self.formula)
    }
}

impl fmt::Display for Pbes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.data_specification.user_defined())?;
        if !self.global_variables.is_empty() {
            write!(f, "glob ")?;
            fmt_variables(f, &self.global_variables)?;
            writeln!(f, ";")?;
        }
        writeln!(f, "pbes")?;
        for equation in &self.equations {
            writeln!(f, "  {equation}")?;
        }
        writeln!(f, "init {};", self.initial_state)
    }
}
