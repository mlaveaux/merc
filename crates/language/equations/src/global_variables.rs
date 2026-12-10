use log::debug;
use log::info;
use merc_data::DataExpression;
use merc_data::SortExpression;
use merc_sabre::utilities::Shadowed;
use merc_sabre::utilities::VecSubstitution;
use merc_sabre::utilities::apply_substitution;
use merc_utilities::MercError;

use crate::EquationIndex;
use crate::ParameterisedSystem;

/// Replaces every free occurrence of a global variable of `system` by the value that
/// `representative` gives for its sort, and returns the chosen values. An occurrence in the scope
/// of a parameter or bound variable with the same name is not free, and is kept. This removes the arbitrary values, so the result has fewer
/// behaviours or solutions than the system read with every value of the global variables, but is
/// one of its instances.
///
/// # Errors
///
/// Fails when `representative` has no value for the sort of a global variable.
pub fn instantiate_global_variables<S, F>(system: &mut S, mut representative: F) -> Result<VecSubstitution, MercError>
where
    S: ParameterisedSystem,
    F: FnMut(&SortExpression) -> Option<DataExpression>,
{
    let variables = system.global_variables().to_vec();
    if variables.is_empty() {
        return Ok(VecSubstitution::default());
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

    for (variable, value) in variables.iter().zip(&values) {
        debug!("Instantiating global variable {} with {value}", variable.name());
    }
    let sigma: VecSubstitution = variables.into_iter().zip(values).collect();

    for equation in 0..system.num_equations() {
        let equation = EquationIndex::new(equation);
        let parameters = system.parameters(equation).to_vec();
        let in_equation = Shadowed::new(&sigma, &parameters);
        system.map_data(equation, &mut |bound, expression| {
            apply_substitution(expression, &Shadowed::new(&in_equation, bound))
        });
    }
    system.map_initial(&mut |expression| apply_substitution(expression, &sigma));
    system.retain_global_variables(&vec![false; sigma.len()]);

    info!("Instantiated {} global variable(s)", sigma.len());
    Ok(sigma)
}
