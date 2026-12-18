use std::ops::ControlFlow;

use log::debug;
use merc_lts::TransitionLabel;

use merc_collections::ByteCompressedVec;
use merc_formula::FormulaType;
use merc_formula::ModalSpecification;
use merc_lts::LTS;
use merc_symbolic::BddBackend;
use merc_syntax::ActFrmKind;
use merc_syntax::Action;
use merc_syntax::MultiAction;
use merc_syntax::RegFrmKind;
use merc_syntax::StateFrm;
use merc_syntax::StateFrmKind;
use merc_syntax::Traverse;
use merc_syntax::UntypedStateFrmSpec;
use merc_syntax::fresh_state_var_generator;
use merc_utilities::MercError;

use crate::FeatureDiagram;
use crate::FeatureTransitionSystem;
use crate::Features;
use crate::Translation;
use crate::VariabilityParityGame;
use crate::VertexIndex;
use crate::compute_reachable;
use crate::make_vpg_total;
use crate::translate::translate_regular_formulas;
use crate::warn_unknown_action_labels;

/// Type checks `spec` (first desugaring regular formulas in modalities) and translates it against `fts` into a total variability parity game, in which player even
/// wins the initial vertex for exactly the products that satisfy the formula.
///
/// # Details
///
/// The `features` with which `fts` was read must be those of `feature_diagram`, see [`FeatureDiagram::features`].
/// The configuration of the game is the one of `feature_diagram`, and its feature variables are
/// [`FeatureDiagram::variables`]: the backend can hold other variables as well, so they are not assumed to be
/// the first ones.
///
/// The arguments of the actions in `fts` are removed before they are matched, so the actions in `spec` must not have
/// arguments. The `act` declarations of `spec` are optional, as in [`crate::translate()`].
///
/// # Errors
///
/// Returns an error if an action in `spec` has arguments, or if `spec` does not type check.
///
/// # Panics
///
/// Panics if `spec` contains an operator that is not supported.
pub fn translate_vpg<B: BddBackend>(
    backend: &B,
    fts: &FeatureTransitionSystem<String, B>,
    feature_diagram: &FeatureDiagram<B>,
    mut spec: UntypedStateFrmSpec,
) -> Result<VariabilityParityGame<B>, MercError> {
    // Parses all labels into MultiAction once
    let parsed_labels: Result<Vec<MultiAction>, MercError> = fts
        .labels()
        .iter()
        .map(|label| {
            if label.is_tau_label() {
                Ok(MultiAction::tau())
            } else {
                MultiAction::parse(label.label())
            }
        })
        .collect();

    // Simplify the labels by stripping BDD information
    let simplified_labels: Vec<MultiAction> = parsed_labels?
        .iter()
        .map(strip_feature_configuration_from_multi_action)
        .collect();

    check_actions_without_arguments(&spec.formula)?;

    let mut identifier_generator = fresh_state_var_generator(&spec.formula);
    spec.formula = translate_regular_formulas(spec.formula, &mut identifier_generator);
    debug!("Translated regular formulas: {}", spec.formula);

    let checked = ModalSpecification::from_untyped(spec, FormulaType::Bool)?;
    let equation_system = checked.equation_system();

    // Warn about any labels that are used in the formula but do not correspond to any label in the LTS.
    warn_unknown_action_labels(equation_system, &simplified_labels);

    let true_bdd = backend.t();

    debug!("{}", equation_system);
    let mut algorithm: Translation<'_, _, B::Bdd> = Translation::new(fts, &simplified_labels, equation_system);

    algorithm.translate(
        fts.initial_state_index(),
        0,
        |transition| match transition {
            Some(transition) => fts.labels()[transition.label].feature_expr().clone(),
            None => true_bdd.clone(), // The label does not matter, allow all configurations.
        },
        |existing, new| {
            *existing = backend.or(existing, &new)?;
            Ok(())
        },
    )?;

    // The bits of the configurations of the game are those of the feature diagram.
    let features = Features::new(
        feature_diagram.variables().to_vec(),
        feature_diagram.feature_names().to_vec(),
    );

    let vertices = algorithm.vertices();
    let result = VariabilityParityGame::from_edges(
        backend,
        VertexIndex::new(0),
        vertices.iter().map(|vertex| vertex.0).collect(),
        ByteCompressedVec::with_iter(vertices.iter().map(|vertex| vertex.1)),
        feature_diagram.configuration().clone(),
        features,
        || algorithm.edges().iter().cloned(),
    );

    // Check that all vertices are reachable from the initial vertex. After
    // totality it could be that the true or false nodes are not reachable.
    if cfg!(debug_assertions) {
        let (_, reachable_vertices) = compute_reachable(&result);
        debug_assert!(
            reachable_vertices.iter().all(|v| v.is_some()),
            "Not all vertices are reachable from the initial vertex"
        );
    }

    // Ensure that the result is a total VPG.
    let total_result = if !result.is_vpg_total()? {
        make_vpg_total(&result)?
    } else {
        result
    };

    Ok(total_result)
}

/// Returns an error if an action in the formula has arguments. Such an action matches no label, since the arguments of
/// the labels are removed.
fn check_actions_without_arguments(formula: &StateFrm) -> Result<(), MercError> {
    let action = formula.visit(|formula| {
        let StateFrmKind::Modality { formula, .. } = &formula.node else {
            return ControlFlow::Continue(());
        };

        let action = formula.visit(|formula| {
            let RegFrmKind::Action(formula) = &formula.node else {
                return ControlFlow::Continue(());
            };

            let action = formula.visit(|formula| match &formula.node {
                ActFrmKind::MultAct(action) if action.actions.iter().any(|action| !action.args.is_empty()) => {
                    ControlFlow::Break(action.clone())
                }
                _ => ControlFlow::Continue(()),
            });
            action.map_or(ControlFlow::Continue(()), ControlFlow::Break)
        });
        action.map_or(ControlFlow::Continue(()), ControlFlow::Break)
    });

    match action {
        Some(action) => Err(format!(
            "The action \"{action}\" in the formula has arguments, but the arguments of the actions in a feature \
             transition system are feature expressions, which cannot be matched"
        )
        .into()),
        None => Ok(()),
    }
}

/// Removes the BDD information from the multi-action, i.e., only keeps the action labels.
fn strip_feature_configuration_from_multi_action(multi_action: &MultiAction) -> MultiAction {
    MultiAction {
        actions: multi_action
            .actions
            .iter()
            .map(|action| Action {
                id: action.id.clone(),
                args: Vec::new(),
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use oxidd::util::OptBool;
    use rand::RngExt;

    use merc_symbolic::BddBackend;
    use merc_syntax::UntypedStateFrmSpec;
    use merc_utilities::random_test;

    use crate::FeatureDiagram;
    use crate::VertexIndex;
    use crate::VpgSolver;
    use crate::compute_reachable;
    use crate::read_fts;
    use crate::solve_variability_zielonka;
    use crate::translate::regular_oracle::Modalities;
    use crate::translate::regular_oracle::Transitions;
    use crate::translate::regular_oracle::random_transitions;
    use crate::translate::regular_oracle::to_aut;
    use crate::translate_vpg;
    use merc_symbolic::bdd_backend_tests;

    bdd_backend_tests!(
        test_vpg_running_example => check_vpg_running_example,
        test_random_translate_vpg_regular_formulas => check_random_translate_vpg_regular_formulas,
        test_translate_vpg_rejects_arguments => check_translate_vpg_rejects_arguments,
    );

    /// An action with arguments is rejected wherever it occurs, with or without a declaration.
    fn check_translate_vpg_rejects_arguments<B: BddBackend>(new_bdd_backend: fn() -> B) {
        let backend = &new_bdd_backend();
        let diagram = FeatureDiagram::from_reader(backend, b"p\ntt\n" as &[u8]).unwrap();
        let aut = b"des (0, 1, 1)\n(0, \"a(tt)\", 0)\n" as &[u8];
        let fts = read_fts(backend, aut, diagram.features().clone()).unwrap();
        let translate = |formula: &str| {
            let spec = UntypedStateFrmSpec::parse(formula).unwrap();
            translate_vpg(backend, &fts, &diagram, spec).map(|_| ())
        };

        for formula in [
            "<a(tt)>true",
            "nu X. [true* . (!a(tt) && true)]X",
            "<a>true && [a]<a || a(tt)>true",
            "act a: Bool; form <a(true)>true;",
        ] {
            let error = translate(formula).expect_err("the action has arguments").to_string();
            assert!(error.contains("has arguments"), "{formula}: {error}");
        }

        for formula in ["<a>true", "act a; form [true* . a]true;"] {
            translate(formula).unwrap();
        }
    }

    /// Player even wins the initial vertex for a product iff the formula holds, according to the semantics of
    /// regular formulas, for the transitions of that product.
    fn check_random_translate_vpg_regular_formulas<B: BddBackend>(new_bdd_backend: fn() -> B) {
        random_test(100, |rng| {
            let backend = &new_bdd_backend();
            let diagram = FeatureDiagram::from_reader(backend, b"p,q\ntt\n" as &[u8]).unwrap();

            // The products for which every transition is enabled, where product `i` has feature p iff bit 0 of `i`
            // is set, and q iff bit 1 is set.
            let transitions = random_transitions(rng);
            let enabled: Vec<[bool; 4]> = transitions.iter().map(|_| rng.random()).collect();
            let aut = to_aut(&transitions, |i| {
                let [none, p, q, both] = enabled[i].map(|enabled| if enabled { "tt" } else { "ff" });
                format!(
                    "{}(node(p, node(q, {both}, {p}), node(q, {q}, {none})))",
                    transitions[i].1
                )
            });
            let fts = read_fts(backend, aut.as_bytes(), diagram.features().clone()).unwrap();

            let formula = Modalities::random(rng);
            let game = translate_vpg(backend, &fts, &diagram, formula.to_spec()).unwrap();
            let [even, _] = solve_variability_zielonka(&game, VpgSolver::Family, false).unwrap();

            for product in 0..4 {
                let bits = [OptBool::from(product & 1 != 0), OptBool::from(product & 2 != 0)];
                let cube = backend.cube(diagram.variables(), &bits).unwrap();
                let projection: Transitions = transitions
                    .iter()
                    .zip(&enabled)
                    .filter(|(_, enabled)| enabled[product])
                    .map(|(transition, _)| *transition)
                    .collect();

                assert_eq!(
                    backend.intersects(&even[VertexIndex::new(0)], &cube).unwrap(),
                    formula.holds(&projection),
                    "{} for product {product} on\n{aut}",
                    formula.to_spec()
                );
            }
        });
    }

    fn check_vpg_running_example<B: BddBackend>(new_bdd_backend: fn() -> B) {
        let backend = &new_bdd_backend();

        let fd = FeatureDiagram::from_reader(
            backend,
            include_bytes!("../../../../examples/vpg/running_example_fts.fd") as &[u8],
        )
        .unwrap();
        let fts = read_fts(
            backend,
            include_bytes!("../../../../examples/vpg/running_example_fts.aut") as &[u8],
            fd.features().clone(),
        )
        .unwrap();

        let spec = UntypedStateFrmSpec::parse(include_str!("../../../../examples/vpg/running_example.mcf")).unwrap();

        let vpg = translate_vpg(backend, &fts, &fd, spec).unwrap();

        assert!(vpg.is_vpg_total().unwrap(), "The translated VPG should be total");
        assert!(
            vpg.variables() == fd.variables(),
            "The game should have the variables of the feature diagram"
        );
        assert_eq!(vpg.features().names(), fd.feature_names());
        assert!(
            compute_reachable(&vpg).1.iter().all(|v| v.is_some()),
            "All vertices should be reachable from the initial vertex"
        );
    }
}
