use log::debug;
use merc_lts::TransitionLabel;

use merc_collections::ByteCompressedVec;
use merc_formula::FormulaType;
use merc_formula::ModalSpecification;
use merc_lts::LTS;
use merc_symbolic::BddBackend;
use merc_syntax::Action;
use merc_syntax::MultiAction;
use merc_syntax::UntypedStateFrmSpec;
use merc_utilities::MercError;

use crate::FeatureDiagram;
use crate::FeatureTransitionSystem;
use crate::Features;
use crate::Translation;
use crate::VariabilityParityGame;
use crate::VertexIndex;
use crate::compute_reachable;
use crate::make_vpg_total;
use crate::warn_unknown_action_labels;

/// Type checks `spec` and translates it against `fts` into a variability parity game. `spec`'s own
/// `act` declarations are optional, as in [`crate::translate()`]; unlike that function, there's no
/// desugaring step first, since regular-expression modalities (`*`/`+`) are not supported here.
///
/// The configuration of the game is the one of `feature_diagram`, and its feature variables are
/// [`FeatureDiagram::variables`]: the backend can hold other variables as well, so they are not assumed to be
/// the first ones.
pub fn translate_vpg<B: BddBackend>(
    backend: &B,
    fts: &FeatureTransitionSystem<String, B>,
    feature_diagram: &FeatureDiagram<B>,
    spec: UntypedStateFrmSpec,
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
    use merc_symbolic::BddBackend;
    use merc_syntax::UntypedStateFrmSpec;

    use crate::FeatureDiagram;
    use crate::compute_reachable;
    use crate::read_fts;
    use crate::translate_vpg;
    use merc_symbolic::bdd_backend_tests;

    bdd_backend_tests!(test_vpg_running_example => check_vpg_running_example);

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
