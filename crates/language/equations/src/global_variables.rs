use log::info;
use merc_data::DataExpression;
use merc_data::DataVariable;
use merc_data::SortExpression;
use merc_sabre::utilities::SliceSubstitution;
use merc_sabre::utilities::apply_substitution;
use merc_utilities::MercError;

use crate::EquationIndex;
use crate::ParameterisedSystem;

/// Replaces every global variable of `system` by the value that `representative` gives for its
/// sort, and returns the chosen values. This removes the arbitrary values, so the result has fewer
/// behaviours or solutions than the system read with every value of the global variables, but is
/// one of its instances.
///
/// # Errors
///
/// Fails when `representative` has no value for the sort of a global variable.
pub fn instantiate_global_variables<S, F>(
    system: &mut S,
    mut representative: F,
) -> Result<Vec<(DataVariable, DataExpression)>, MercError>
where
    S: ParameterisedSystem,
    F: FnMut(&SortExpression) -> Option<DataExpression>,
{
    let variables = system.global_variables().to_vec();
    if variables.is_empty() {
        return Ok(Vec::new());
    }

    let values = variables
        .iter()
        .map(|variable| {
            representative(&variable.sort().protect()).ok_or_else(|| {
                MercError::from(format!(
                    "Could not instantiate global variable {}: its sort has no representative",
                    variable.name()
                ))
            })
        })
        .collect::<Result<Vec<_>, _>>()?;

    let sigma = SliceSubstitution::new(&variables, &values);
    let mut substitute = |expression: &DataExpression| apply_substitution(expression, &sigma);
    for equation in 0..system.num_equations() {
        system.map_data(EquationIndex::new(equation), &mut substitute);
    }
    system.map_initial(&mut substitute);
    system.retain_global_variables(&vec![false; variables.len()]);

    info!("Instantiated {} global variable(s)", variables.len());
    Ok(variables.into_iter().zip(values).collect())
}
