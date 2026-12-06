use crate::BddBackend;
use crate::CubeIterAll;
use crate::SummandGroupBdd;
use crate::SymbolicLtsBdd;
use crate::bdd_from_cube;
use crate::compute_vars_bdd;
use crate::extend_relation;
use crate::variable_rename;
use log::info;
use merc_io::TimeProgress;
use merc_lts::TransitionLabel;
use merc_utilities::MercError;
use oxidd::VarNo;

/// Strong bisimulation refinement algorithms for symbolic LTSs.
///
/// Returns the block relation `B(p, b)` together with the block-encoding
/// variables `b` (in allocation order). The block variables are required to
/// interpret the relation, e.g. to feed it into [`crate::quotient_symbolic`].
///
/// The state variables are interleaved with fresh variables by changing the variable order, see
/// [`BddBackend::set_var_order`], so this fails on a backend that cannot change it.
pub fn refine_bisimulation<L: TransitionLabel, B: BddBackend>(
    manager_ref: &B,
    lts: &SymbolicLtsBdd<L, B>,
) -> Result<(B::Bdd, Vec<VarNo>), MercError> {
    let m = manager_ref;

    // Computes the BDD representing all (next) state variables.
    let all_state_variables: Vec<VarNo> = lts
        .state_variables()
        .iter()
        .chain(lts.next_state_variables().iter())
        .copied()
        .collect();
    let state_vars = m.var_cube(&all_state_variables)?;

    // Computes the vector of action label BDDs.
    let action_vars = compute_vars_bdd(m, lts.action_variables())?.0;

    // Extend every transition group's relation with x = x' for the state variables not
    // written by that group, and collect the union of all action labels that occur
    // anywhere so we can later split per action instead of per (group, action).
    let mut extended_relations = Vec::new();
    let mut all_actions_bdd = m.f();
    for group in lts.transition_groups() {
        let relation = extend_relation(
            manager_ref,
            group.relation(),
            lts.state_variables(),
            lts.next_state_variables(),
            group.write_variables(),
        )?;

        all_actions_bdd = m.or(&all_actions_bdd, &m.exists(&relation, &state_vars)?)?;
        extended_relations.push(relation);
    }

    // Split into one T_a per action label. A bisimulation may match one summand
    // group's a-move against a different group's a-move, so T_a must be the union
    // (OR) of every group's extended relation for that label, not split per group.
    let mut split_groups = Vec::new();
    for cube in CubeIterAll::with_variables(m, &all_actions_bdd, lts.action_variables()) {
        // Every cube is a single action.
        let cube = cube?;
        let label_bdd = bdd_from_cube(manager_ref, &action_vars, &cube)?;

        let mut label_relation = m.f();
        for relation in &extended_relations {
            label_relation = m.or(&label_relation, &m.and(relation, &label_bdd)?)?;
        }

        split_groups.push(SummandGroupBdd::new(
            label_relation,
            lts.state_variables().to_vec(),
            lts.next_state_variables().to_vec(),
        ));
    }

    // Introduce variables for q, q' after the state and next state variables.
    let q_variables = m
        .add_vars(
            (0..lts.state_variables().len())
                .map(|index| format!("q_{index}"))
                .collect(),
        )?
        .collect::<Vec<_>>();

    let q_prime_variables = m
        .add_vars(
            (0..lts.state_variables().len())
                .map(|index| format!("q_prime_{index}"))
                .collect(),
        )?
        .collect::<Vec<_>>();

    // We interleave the p, q, p', and q' variables that all represent states (and next states).
    let order: Vec<_> = lts
        .state_variables()
        .iter()
        .zip(q_variables.iter())
        .zip(lts.next_state_variables().iter().zip(q_prime_variables.iter()))
        .flat_map(|((s, q), (s_prime, q_prime))| [*s, *q, *s_prime, *q_prime])
        .collect();
    // The only error is a backend that cannot change the order.
    m.set_var_order(&order)
        .map_err(|_| "refine_bisimulation needs a BDD backend that can change the variable order, such as OxiDD")?;

    let p_bdd = compute_vars_bdd(manager_ref, lts.state_variables())?.1;
    let p_prime_bdd = compute_vars_bdd(manager_ref, lts.next_state_variables())?.1;
    let q_bdd = compute_vars_bdd(manager_ref, &q_variables)?.1;
    let q_prime_bdd = compute_vars_bdd(manager_ref, &q_prime_variables)?.1;
    let action_vars_bdd = compute_vars_bdd(manager_ref, lts.action_variables())?.1;

    // Create renamings from (p -> q), (q -> p'), (p' -> q').
    let p_to_q: Vec<(VarNo, VarNo)> = lts
        .state_variables()
        .iter()
        .cloned()
        .zip(q_variables.iter().cloned())
        .collect();
    let q_to_p_prime: Vec<(VarNo, VarNo)> = q_variables
        .iter()
        .cloned()
        .zip(lts.next_state_variables().iter().cloned())
        .collect();
    let p_prime_to_q_prime: Vec<(VarNo, VarNo)> = lts
        .next_state_variables()
        .iter()
        .cloned()
        .zip(q_prime_variables.iter().cloned())
        .collect();

    // Represents the b and b' variables (and a renaming from b to b') that must be updated in every iteration.
    let mut b_variables: Vec<VarNo> = Vec::new();
    let mut b_vars_bdd = m.t();

    let mut b_prime_variables: Vec<VarNo> = Vec::new();
    let mut b_prime_vars_bdd = m.t();

    let mut b_to_b_prime: Vec<(VarNo, VarNo)> = Vec::new();

    // B_0(p, b) = 1 where |b| is 0.
    let mut blocks = lts.states().clone();

    let progress = TimeProgress::new(
        |iteration: usize| {
            info!("iteration {}", iteration);
        },
        1,
    );

    let mut iteration = 0;
    loop {
        // Check if B_i is stable w.r.t. all the transition relations. When an unstable group is
        // found, save it along with the precomputed B_i(p', b2) for use in the splitting step.
        let mut unstable_group: Option<(&SummandGroupBdd<B>, B::Bdd)> = None;

        for group in &split_groups {
            // Forall b, p, p', q: B_i(p, b) and B_i(q, b) and Ta(p, p') implies exists b', q': Ta(q, q') and B_i(p', b') and B_i(q', b')

            // Rename B_i(p, b) to B_i(p', b2) via the chain p -> q -> p' then b -> b'
            let blocks_q = variable_rename(manager_ref, &blocks, &p_to_q)?;
            let blocks_p_prime = variable_rename(manager_ref, &blocks_q, &q_to_p_prime)?;
            let blocks_p_prime_b_prime = variable_rename(manager_ref, &blocks_p_prime, &b_to_b_prime)?;

            let condition = m.and(&m.and(&blocks, &blocks_q)?, group.relation())?;

            let blocks_q_prime = variable_rename(manager_ref, &blocks_p_prime, &p_prime_to_q_prime)?;
            let blocks_q_prime_b_prime = variable_rename(manager_ref, &blocks_q_prime, &b_to_b_prime)?;

            // Rename Ta(p, p') to Ta(q, q')
            let relation_q = variable_rename(manager_ref, group.relation(), &p_to_q)?;
            let relation_q_q_prime = variable_rename(manager_ref, &relation_q, &p_prime_to_q_prime)?;

            // Computes exists b', q': Ta(q, q') and B_i(p', b') and B_i(q', b')
            let antecant = m.exists(
                &m.and(
                    &m.and(&relation_q_q_prime, &blocks_p_prime_b_prime)?,
                    &blocks_q_prime_b_prime,
                )?,
                &m.and(&q_prime_bdd, &b_prime_vars_bdd)?,
            )?;

            let quantified = m.and(&m.and(&m.and(&b_vars_bdd, &p_bdd)?, &p_prime_bdd)?, &q_bdd)?;
            let group_stable = !m.is_false(&m.forall(&m.imp(&condition, &antecant)?, &quantified)?);

            if !group_stable {
                unstable_group = Some((group, blocks_p_prime_b_prime));
                break;
            }
        }

        let Some((group, blocks_p_prime_b_prime)) = unstable_group else {
            return Ok((blocks, b_variables));
        };

        // Introduce new b and b' variables.
        let mut b_vars = m.add_vars(vec![format!("b_{iteration}"), format!("b_prime_{iteration}")])?;

        let b_var = b_vars.next().expect("Two variables are added");
        let b_prime_var = b_vars.next().expect("Two variables are added");

        // Update various structs related to the b variables.
        b_variables.push(b_var);
        b_prime_variables.push(b_prime_var);

        b_vars_bdd = m.and(&b_vars_bdd, &m.var(b_var)?)?;
        b_prime_vars_bdd = m.and(&b_prime_vars_bdd, &m.var(b_prime_var)?)?;

        b_to_b_prime.push((b_var, b_prime_var));

        // Implement state splitting: B_{i+1}(p, b, b1, b2) = B_i(p, b1) ∧ (b ⟺ ∃p', a: T_a(p, p') ∧ B_i(p', b2))
        //
        // blocks_p_prime_b_prime already holds B_i(p', b2). Quantify out p' and the fixed action
        // label variables to obtain a predicate over (p, b2) that says "p can do a to reach
        // the block encoded by b2".
        let to_quantify = m.and(&p_prime_bdd, &action_vars_bdd)?;
        let reachable = m.and_exists(group.relation(), &blocks_p_prime_b_prime, &to_quantify)?;

        let b_new_bdd = m.var(b_var)?;
        blocks = m.and(&blocks, &m.equiv(&b_new_bdd, &reachable)?)?;

        iteration += 1;
        progress.print(iteration);
    }
}

// #[cfg(test)]
// mod tests {
//     use merc_lts::LTS;
//     use merc_lts::LtsBuilderMem;
//     use merc_reduction::Equivalence;
//     use merc_reduction::compare_lts;
//     use merc_reduction::reduce_lts;
//     use merc_utilities::Timing;

//     use merc_utilities::random_test;

//     use crate::SymbolicLtsBdd;
//     use crate::bdd::refine_bisimulation;
//     use crate::convert_symbolic_lts;
//     use crate::convert_symbolic_lts_bdd;
//     use crate::quotient_symbolic;
//     use crate::random_symbolic_lts;

//     #[test]
//     #[ignore = "refine_bisimulation aborts in oxidd_reorder::set_var_order; see function docs"]
//     #[cfg_attr(miri, ignore)] // Oxidd does not work with miri
//     fn test_random_refine_bisimulation() {
//         random_test(100, |rng| {
//             let ldd_manager = oxidd::ldd::new_manager(2048, 1024, 1);

//             let lts = random_symbolic_lts(rng, &ldd_manager, 10, 5).unwrap();

//             let manager_ref = oxidd::bdd::new_manager(2028, 2028, 1);
//             let lts_bdd = SymbolicLtsBdd::from_symbolic_lts(&ldd_manager, &manager_ref, &lts).unwrap();

//             let mut builder = LtsBuilderMem::new(Vec::new(), Vec::new());
//             let explicit_lts = convert_symbolic_lts(&ldd_manager, &mut builder, &lts).unwrap();
//             let explicit_lts_reduced =
//                 reduce_lts(explicit_lts.clone(), Equivalence::StrongBisim, false, &Timing::new());

//             // refine_bisimulation returns B(p, b) together with the block variables b,
//             // which is exactly the (partition, block_vars) pair quotient_symbolic expects.
//             let (partition, block_vars) = refine_bisimulation(&manager_ref, &lts_bdd).unwrap();

//             let quotient_lts = quotient_symbolic(&manager_ref, &lts_bdd, &partition, &block_vars).unwrap();

//             let mut builder = LtsBuilderMem::new(Vec::new(), Vec::new());
//             let symbolic_lts_reduced = convert_symbolic_lts_bdd(&manager_ref, &mut builder, &quotient_lts).unwrap();

//             assert_eq!(
//                 explicit_lts_reduced.num_of_states(),
//                 symbolic_lts_reduced.num_of_states()
//             );
//             assert_eq!(
//                 explicit_lts_reduced.num_of_transitions(),
//                 symbolic_lts_reduced.num_of_transitions()
//             );

//             assert!(
//                 compare_lts(
//                     Equivalence::StrongBisim,
//                     explicit_lts_reduced,
//                     symbolic_lts_reduced,
//                     false,
//                     &Timing::new()
//                 ),
//                 "The refine_bisimulation quotient should be bisimilar to the explicit reduction"
//             );
//         });
//     }
// }
