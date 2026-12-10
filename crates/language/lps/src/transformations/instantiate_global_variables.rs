use merc_data::Mcrl2DataSpecification;
use merc_sabre::utilities::VecSubstitution;
use merc_utilities::MercError;

use crate::LinearProcessSpecification;
use crate::transformations::representative_generator::RepresentativeGenerator;

/// Replaces every global variable by a representative of its sort, returning the value that was
/// chosen for every variable. This is [merc_equations::instantiate_global_variables] with the
/// representatives of [RepresentativeGenerator], so a global variable that a process parameter or
/// summation variable shadows is not replaced in its scope.
///
/// # Errors
///
/// Fails when a global variable has a sort without a representative.
pub fn instantiate_global_variables(
    mut lps: LinearProcessSpecification,
    data_specification: &Mcrl2DataSpecification,
) -> Result<(LinearProcessSpecification, VecSubstitution), MercError> {
    let mut generator = RepresentativeGenerator::new(data_specification);
    let sigma = merc_equations::instantiate_global_variables(&mut lps, |sort| generator.representative(sort))?;
    Ok((lps, sigma))
}
