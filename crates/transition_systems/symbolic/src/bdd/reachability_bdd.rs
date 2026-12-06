use log::info;
use log::trace;
use oxidd::VarNo;

use merc_io::TimeProgress;
use merc_lts::TransitionLabel;
use merc_utilities::MercError;

use crate::BddBackend;
use crate::SymbolicLtsBdd;
use crate::compute_vars_bdd;
use crate::variable_rename_reverse;

/// Performs reachability analysis on the given symbolic LTS represented using BDDs.
///
/// # Details
///
/// When `visualize` has been set to true, intermediate BDDs are visualized using `oxidd-vis`, see
/// [`BddBackend::visualize`].
pub fn reachability_bdd<L: TransitionLabel, B: BddBackend>(
    manager_ref: &B,
    lts: &SymbolicLtsBdd<L, B>,
    visualize: bool,
) -> Result<B::Bdd, MercError> {
    let mut todo = lts.initial_state().clone();
    let mut states = lts.initial_state().clone(); // The state space.
    let mut iteration = 0;

    let progress = TimeProgress::new(
        |iteration: usize| {
            info!("Iteration {}", iteration);
        },
        1,
    );

    // Substitution to replace next state variables with current state variables: [s' <- s]
    let next_state_substitution: Vec<(VarNo, VarNo)> = lts
        .next_state_variables()
        .iter()
        .cloned()
        .zip(lts.state_variables().iter().cloned())
        .collect();

    // Determine the write variables BDDs for all transition groups.
    let relation_vars_bdd = lts
        .transition_groups()
        .iter()
        .map(|group| -> Result<_, MercError> {
            let bits = group
                .write_variables()
                .iter()
                .map(|var| {
                    // Find the index of the current state variable corresponding to this next state variable.
                    let index = lts
                        .next_state_variables()
                        .iter()
                        .position(|next_var| next_var == var)
                        .expect("write variable not found in next-state variables");
                    lts.state_variables()[index]
                })
                .collect::<Vec<VarNo>>();
            manager_ref.and(
                &compute_vars_bdd(manager_ref, &bits)?.1,
                &compute_vars_bdd(manager_ref, lts.action_variables())?.1,
            )
        })
        .collect::<Result<Vec<B::Bdd>, MercError>>()?;

    while !manager_ref.is_false(&todo) {
        trace!("iteration {}", iteration);

        // Apply the transition relations to the todo set.
        let mut todo1 = manager_ref.f();
        for (transition, relation_vars) in lts.transition_groups().iter().zip(relation_vars_bdd.iter()) {
            // We explicitly do not quantify over state variables that are not
            // written by the transition group. Otherwise, these state variables
            // would become unconstrained and then after substituting next state
            // variables with current state variables, they would lead to
            // spurious states.
            //
            // This can be seen from the following: `exists a. (todo(s) ∧ R(s, s', a))`
            // is equal to `todo(s)` if `support(R) = a`, where quantifying over `s` would
            // result in `T`. And `todo(s)[s' <- s]` is equal to `todo(s)`.
            let tmp = manager_ref.and_exists(&todo, transition.relation(), relation_vars)?;

            // Substitute next state variables with current state variables.
            let tmp = variable_rename_reverse(manager_ref, &tmp, &next_state_substitution)?;

            todo1 = manager_ref.or(&todo1, &tmp)?;
        }

        if visualize {
            // Visualize the current partition.
            manager_ref.visualize(&format!("todo1_{iteration}"), &[&todo1])?;
        }

        // Keep todo states that have not been discovered yet, and add them to the set of discovered states.
        todo = manager_ref.diff(&todo1, &states)?;
        states = manager_ref.or(&states, &todo)?;
        progress.print(iteration);
        iteration += 1;
    }

    Ok(states)
}

#[cfg(test)]
mod tests {
    use merc_utilities::Timing;
    use merc_utilities::random_test;

    use crate::BddBackend;
    use crate::LddBackend;
    use crate::SymbolicLtsBdd;
    use crate::random_symbolic_lts;
    use crate::reachability;
    use crate::reachability_bdd;
    use crate::test_backends::bdd_backend_tests;

    bdd_backend_tests!(test_random_reachability => check_random_reachability);

    fn check_random_reachability<L: LddBackend, B: BddBackend>(manager: &L, new_backend: fn() -> B) {
        random_test(100, |rng| {
            // We don't really check anything here, just ensure that reachability runs without errors.
            let lts = random_symbolic_lts(rng, manager, 10, 5).unwrap();
            let reachable_states = reachability(manager, &lts, &Timing::new()).unwrap();
            let num_reachable_states = Some(manager.len(&reachable_states) as u128);

            let manager_ref = new_backend();
            let lts_bdd = SymbolicLtsBdd::from_symbolic_lts(manager, &manager_ref, &lts).unwrap();

            let reachable_states_bdd = reachability_bdd(&manager_ref, &lts_bdd, false).unwrap();
            let num_reachable_states_bdd = manager_ref
                .sat_count(
                    &reachable_states_bdd,
                    lts_bdd.state_variables(),
                    &mut B::SatCountCache::default(),
                )
                .exact();

            assert_eq!(
                num_reachable_states, num_reachable_states_bdd,
                "Number of reachable states does not match between BDD and LDD-based reachability."
            );
        });
    }
}
