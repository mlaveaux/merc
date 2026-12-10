use merc_data::DataExpression;
use merc_data::DataVariable;
use merc_utilities::TagIndex;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EquationTag;

/// The index of an equation of a [ParameterisedSystem].
pub type EquationIndex = TagIndex<usize, EquationTag>;

/// A system of equations `X_i(d_i) = φ_i` over data parameters, such as an LPS (one equation,
/// whose summands instantiate it), a PBES or a PRES, as far as the transformations of its
/// parameters are concerned.
///
/// An equation is presented by [ParameterisedSystem::visit] as the data expressions that it
/// observes, such as the arguments of an action or the `val(e)` of a PBES, and the
/// instantiations `X_j(e)` that it contains, each with the guards and the bound variables on its
/// path.
pub trait ParameterisedSystem {
    /// The number of equations.
    fn num_equations(&self) -> usize;

    /// The parameters of `equation`.
    fn parameters(&self, equation: EquationIndex) -> &[DataVariable];

    /// The equation that the initial instantiation instantiates, and its arguments.
    fn initial(&self) -> (EquationIndex, &[DataExpression]);

    /// The global variables, which may occur free in every equation and in the initial
    /// instantiation, standing for arbitrary values.
    fn global_variables(&self) -> &[DataVariable];

    /// Removes the global variables whose position is not set in `keep`.
    fn retain_global_variables(&mut self, keep: &[bool]);

    /// Replaces every argument of the initial instantiation by its image under `f`.
    fn map_initial<F: FnMut(&DataExpression) -> DataExpression>(&mut self, f: &mut F);

    /// Calls `visitor` for every data expression that the right-hand side of `equation` observes
    /// and for every instantiation in it.
    fn visit<V: Visitor>(&self, equation: EquationIndex, visitor: &mut V);

    /// Replaces every data expression `e` of the right-hand side of `equation`, observed, guard or
    /// argument, by `f(bound, e)`, where `bound` holds the variables that binders of the
    /// right-hand side, such as summation variables and quantifiers, bind at the position of `e`.
    /// The parameters of `equation` are not in `bound`; a variable in `bound` shadows a parameter
    /// or global variable with the same name.
    fn map_data<F>(&mut self, equation: EquationIndex, f: &mut F)
    where
        F: FnMut(&[DataVariable], &DataExpression) -> DataExpression;

    /// Removes the parameters of `equation` whose position is not set in `keep`, from its
    /// declaration, from every instantiation of it and from the initial instantiation.
    fn retain_parameters(&mut self, equation: EquationIndex, keep: &[bool]);
}

/// Receives the parts of a right-hand side, see [ParameterisedSystem::visit].
pub trait Visitor {
    /// A data expression whose value the solution or the behaviour depends on.
    fn observe(&mut self, expression: &DataExpression);

    /// An instantiation of `target` with `arguments`, reached when all `guards` hold, inside
    /// binders of `bound`.
    fn instantiation(
        &mut self,
        guards: &[DataExpression],
        bound: &[DataVariable],
        target: EquationIndex,
        arguments: Arguments<'_>,
    );
}

/// The arguments of an instantiation, one for every parameter of its target.
#[derive(Clone, Copy)]
pub enum Arguments<'a> {
    /// An argument for every parameter.
    Full(&'a [DataExpression]),

    /// The next state of an LPS summand: `None` for a parameter that keeps its value, which only
    /// occurs in an instantiation of the equation itself.
    Partial(&'a [Option<DataExpression>]),
}

impl<'a> Arguments<'a> {
    /// The number of arguments.
    pub fn len(&self) -> usize {
        match self {
            Arguments::Full(arguments) => arguments.len(),
            Arguments::Partial(arguments) => arguments.len(),
        }
    }

    /// Returns true iff there are no arguments.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The argument at `position`, or `None` when the parameter keeps its value.
    pub fn get(&self, position: usize) -> Option<&'a DataExpression> {
        match self {
            Arguments::Full(arguments) => Some(&arguments[position]),
            Arguments::Partial(arguments) => arguments[position].as_ref(),
        }
    }
}

/// The elements of `values` whose position is set in `keep`, for the implementations of
/// [ParameterisedSystem::retain_parameters].
pub fn retained<T>(values: Vec<T>, keep: &[bool]) -> Vec<T> {
    debug_assert_eq!(values.len(), keep.len(), "one flag per value");
    values
        .into_iter()
        .zip(keep)
        .filter(|(_, keep)| **keep)
        .map(|(value, _)| value)
        .collect()
}
