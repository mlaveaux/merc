use merc_data::RepresentativeGenerator;
use merc_equations::instantiate_global_variables;
use merc_equations::replace_constants_by_variables;
use merc_equations::restore_constants;
use merc_rewriter::InnerDataRewriter;
use merc_sabre::BoundRewriter;
use merc_sabre::InnerRewriter;
use merc_sabre::utilities::VecSubstitution;
use merc_utilities::MercError;

use crate::IndexedPbes;
use crate::Pbes;
use crate::normalise_pbes;
use crate::one_point_rule_rewrite;
use crate::quantifiers_inside;
use crate::rename_shadowing_variables;
use crate::simplify_pbes;
use crate::transformations::order_quantified_variables::order_quantified_variables;

/// A transformation that [TransformedPbes::new] can apply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PbesTransformation {
    /// Replaces the global variables by values of their sorts, see
    /// [merc_equations::instantiate_global_variables]. The solution of the PBES must not depend on
    /// these values.
    InstantiateGlobalVariables,

    /// Renames the quantified variables that shadow another variable, see
    /// [rename_shadowing_variables]. The conversion to standard recursive form requires this.
    RenameShadowing,

    /// Moves the negations inwards and replaces the implications, see [normalise_pbes]. The
    /// conversion to standard recursive form requires this.
    Normalise,

    /// Absorbs the Boolean constants and removes the quantified variables that do not occur, see
    /// [simplify_pbes].
    Simplify,

    /// Moves the quantifiers inwards, see [quantifiers_inside]. The one-point rule finds the most
    /// after this.
    QuantifiersInside,

    /// Eliminates the quantified variables whose value a data operand determines, see
    /// [one_point_rule_rewrite].
    OnePointRuleRewrite,

    /// Puts the variables of every quantifier in the order in which they are best enumerated, see
    /// [merc_enumerate::EnumerationPlans::order_for_enumeration].
    OrderQuantifiedVariables,

    /// Replaces constants by variables, so that these are only rewritten once, see
    /// [merc_equations::replace_constants_by_variables]. The result is only meaningful together with
    /// [TransformedPbes::sigma], so this must be the last transformation.
    ReplaceConstantsByVariables,
}

/// The usual transformations before exploring a PBES explicitly, in the order in which they are
/// applied. Quantifiers are not moved, since that changes the formulas more.
pub const EXPLICIT_PBES_PREPROCESSING: &[PbesTransformation] = &[
    PbesTransformation::InstantiateGlobalVariables,
    PbesTransformation::Simplify,
    PbesTransformation::OnePointRuleRewrite,
    PbesTransformation::OrderQuantifiedVariables,
    PbesTransformation::ReplaceConstantsByVariables,
];

/// The usual transformations before converting a PBES to standard recursive form and exploring it
/// symbolically, in the order in which they are applied.
pub const SYMBOLIC_PBES_PREPROCESSING: &[PbesTransformation] = &[
    PbesTransformation::InstantiateGlobalVariables,
    PbesTransformation::RenameShadowing,
    PbesTransformation::Normalise,
    PbesTransformation::Simplify,
    PbesTransformation::OnePointRuleRewrite,
];

/// A transformation that has been applied, with the information that it produced.
#[derive(Clone)]
pub enum AppliedPbesTransformation {
    /// See [PbesTransformation::InstantiateGlobalVariables].
    InstantiateGlobalVariables {
        /// The value that was chosen for every global variable.
        assignments: VecSubstitution,
    },
    /// See [PbesTransformation::RenameShadowing].
    RenameShadowing,
    /// See [PbesTransformation::Normalise].
    Normalise,
    /// See [PbesTransformation::Simplify].
    Simplify,
    /// See [PbesTransformation::QuantifiersInside].
    QuantifiersInside,
    /// See [PbesTransformation::OnePointRuleRewrite].
    OnePointRuleRewrite,
    /// See [PbesTransformation::OrderQuantifiedVariables].
    OrderQuantifiedVariables,
    /// See [PbesTransformation::ReplaceConstantsByVariables]. The values of the variables that it
    /// introduced are [TransformedPbes::sigma].
    ReplaceConstantsByVariables,
}

impl AppliedPbesTransformation {
    /// The transformation that was applied.
    pub fn kind(&self) -> PbesTransformation {
        match self {
            Self::InstantiateGlobalVariables { .. } => PbesTransformation::InstantiateGlobalVariables,
            Self::RenameShadowing => PbesTransformation::RenameShadowing,
            Self::Normalise => PbesTransformation::Normalise,
            Self::Simplify => PbesTransformation::Simplify,
            Self::QuantifiersInside => PbesTransformation::QuantifiersInside,
            Self::OnePointRuleRewrite => PbesTransformation::OnePointRuleRewrite,
            Self::OrderQuantifiedVariables => PbesTransformation::OrderQuantifiedVariables,
            Self::ReplaceConstantsByVariables => PbesTransformation::ReplaceConstantsByVariables,
        }
    }
}

/// A PBES in the form in which it is explored: the equations, a substitution `sigma` with the values of
/// the constants that were replaced by variables, and a record of the transformations that were
/// applied.
///
/// The equations on their own have no meaning, since the variables of `sigma` occur free in them.
/// [TransformedPbes::to_pbes] gives an ordinary PBES.
///
/// # Invariant
///
/// The PBES has no global variables, and the only free variables of its equations are those of
/// `sigma`, whose values are closed and in normal form. The initial instantiation is closed.
#[derive(Clone)]
pub struct TransformedPbes {
    pbes: IndexedPbes,
    sigma: VecSubstitution,
    transformations: Vec<AppliedPbesTransformation>,
}

impl TransformedPbes {
    /// Prepares `pbes` for exploration: applies `transformations` one by one, and records them, see
    /// [EXPLICIT_PBES_PREPROCESSING] for the usual ones.
    ///
    /// Some transformations use `rewriter` on closed data expressions in a part of the PBES that is
    /// never reached, or on the guards of quantifiers with variables in them. When the equations of
    /// the user do not terminate on those, the exploration only terminates without these
    /// transformations.
    ///
    /// # Preconditions
    ///
    /// - `pbes` is well typed, see [Pbes::check_well_typed]. This is only checked in debug builds, as
    ///   far as it is not mentioned below.
    /// - The sorts of `pbes` are normalised and its data specification is complete, see [Pbes].
    /// - `rewriter` was built from the data specification of `pbes`.
    /// - The sort of every quantified variable is non-empty.
    /// - The solution of `pbes` does not depend on the values of its global variables.
    ///
    /// # Postconditions
    ///
    /// [TransformedPbes::to_pbes] has the same solution as `pbes`.
    ///
    /// # Errors
    ///
    /// Fails when:
    ///
    /// - two equations define the same propositional variable, or an instantiation does not match an
    ///   equation, see [IndexedPbes::new];
    /// - a global variable has a sort without a representative, or the result has global variables;
    /// - [PbesTransformation::Normalise] fails, see [normalise_pbes];
    /// - a transformation comes after [PbesTransformation::ReplaceConstantsByVariables].
    pub fn new(
        pbes: &Pbes,
        rewriter: &InnerDataRewriter,
        transformations: &[PbesTransformation],
    ) -> Result<Self, MercError> {
        let pbes = IndexedPbes::new(pbes.clone())?;
        debug_assert_eq!(pbes.pbes().check_well_typed(), Ok(()), "the PBES is not well typed");

        let mut result = TransformedPbes {
            pbes,
            sigma: VecSubstitution::default(),
            transformations: Vec::with_capacity(transformations.len()),
        };
        let mut context = rewriter.create_context();
        let mut rewriter = BoundRewriter::new(rewriter, &mut context);
        for &transformation in transformations {
            result.transform(transformation, &mut rewriter)?;
        }

        if let Some(variable) = result.pbes().global_variables.first() {
            return Err(format!("The global variable {variable} must be instantiated before the exploration").into());
        }
        Ok(result)
    }

    /// Applies `transformation` and records it.
    fn transform(
        &mut self,
        transformation: PbesTransformation,
        rewriter: &mut BoundRewriter<'_, InnerDataRewriter>,
    ) -> Result<(), MercError> {
        if let Some(AppliedPbesTransformation::ReplaceConstantsByVariables) = self.transformations.last() {
            return Err(
                format!("Cannot apply {transformation:?} after the constants are replaced by variables").into(),
            );
        }

        let applied = match transformation {
            PbesTransformation::InstantiateGlobalVariables => {
                // The generator borrows the data specification of the PBES that is changed.
                let data_specification = self.pbes().data_specification.clone();
                let mut generator = RepresentativeGenerator::new(&data_specification);
                let assignments = instantiate_global_variables(&mut self.pbes, |sort| generator.representative(sort))?;
                AppliedPbesTransformation::InstantiateGlobalVariables { assignments }
            }
            PbesTransformation::RenameShadowing => {
                self.pbes = IndexedPbes::new(rename_shadowing_variables(self.pbes.pbes()))?;
                AppliedPbesTransformation::RenameShadowing
            }
            PbesTransformation::Normalise => {
                self.pbes = IndexedPbes::new(normalise_pbes(self.pbes.pbes())?)?;
                AppliedPbesTransformation::Normalise
            }
            PbesTransformation::Simplify => {
                self.pbes = IndexedPbes::new(simplify_pbes(self.pbes.pbes()))?;
                AppliedPbesTransformation::Simplify
            }
            PbesTransformation::QuantifiersInside => {
                self.pbes = IndexedPbes::new(quantifiers_inside(self.pbes.pbes()))?;
                AppliedPbesTransformation::QuantifiersInside
            }
            PbesTransformation::OnePointRuleRewrite => {
                self.pbes = IndexedPbes::new(one_point_rule_rewrite(self.pbes.pbes(), rewriter))?;
                AppliedPbesTransformation::OnePointRuleRewrite
            }
            PbesTransformation::OrderQuantifiedVariables => {
                self.pbes = IndexedPbes::new(order_quantified_variables(self.pbes.pbes()))?;
                AppliedPbesTransformation::OrderQuantifiedVariables
            }
            PbesTransformation::ReplaceConstantsByVariables => {
                let names = self.pbes.pbes().variable_names();
                self.sigma = replace_constants_by_variables(&mut self.pbes, names, rewriter);
                AppliedPbesTransformation::ReplaceConstantsByVariables
            }
        };
        self.transformations.push(applied);
        Ok(())
    }

    /// The transformations that were applied, in order, with the information that they produced.
    pub fn transformations(&self) -> &[AppliedPbesTransformation] {
        &self.transformations
    }

    /// The PBES, in which the variables of [TransformedPbes::sigma] occur free. Its data
    /// specification is the one of the input.
    pub fn pbes(&self) -> &Pbes {
        self.pbes.pbes()
    }

    /// The values of the variables that replace constants.
    pub fn sigma(&self) -> &VecSubstitution {
        &self.sigma
    }

    /// The PBES with its constants put back, in normal form. This is an ordinary PBES that can be
    /// printed, written to a file and explored.
    pub fn to_pbes(&self) -> Pbes {
        let mut pbes = self.pbes.clone();
        restore_constants(&mut pbes, &self.sigma);
        pbes.into_pbes()
    }
}
