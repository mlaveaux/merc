//! Authors: Maurice Laveaux and Sjef van Loo

use std::cmp::Ordering;
use std::collections::HashMap;
use std::fmt;
use std::hash::Hash;
use std::hash::Hasher;
use std::io::BufRead;
use std::io::BufReader;
use std::io::Read;

use log::debug;

use merc_lts::LTS;
use merc_lts::LabelIndex;
use merc_lts::LabelledTransitionSystem;
use merc_lts::StateIndex;
use merc_lts::Transition;
use merc_lts::TransitionLabel;
use merc_lts::read_aut;
use merc_symbolic::BddBackend;
use merc_symbolic::FormatConfigSet;
use merc_symbolic::OxiddBddBackend;
use merc_symbolic::support;
use merc_syntax::DataExpr;
use merc_syntax::DataExprKind;
use merc_syntax::MultiAction;
use merc_utilities::MercError;
use oxidd::VarNo;

/// Reads a feature transition system in the `.aut` format, where the first argument of every action is the
/// feature expression of the transition. The [crate documentation](crate) describes the format.
///
/// # Details
///
/// The `features` map contains the mapping from feature names to their corresponding BDD variable, which *must*
/// be defined in `backend`. This is usually [`FeatureDiagram::features`].
///
/// Actions without arguments and the internal action are enabled for all products. The labels of the result are
/// the labels as written in the input, so they still contain their arguments.
///
/// # Errors
///
/// Returns an error if the input is not a valid `.aut` file, if a label is not an action or consists of multiple
/// actions, or if a feature expression contains a feature that is not in `features`.
///
/// # Panics
///
/// Panics if the first argument of an action is not a feature expression.
pub fn read_fts<B: BddBackend, R: Read>(
    backend: &B,
    reader: R,
    features: HashMap<String, B::Bdd>,
) -> Result<FeatureTransitionSystem<String, B>, MercError> {
    // Read the underlying LTS, where the labels are in plain text
    let aut = read_aut(reader)?;

    // Parse the labels as data expressions
    let mut feature_labels = Vec::new();
    for label in aut.labels() {
        let action = if label.is_tau_label() {
            MultiAction::tau()
        } else {
            MultiAction::parse(label)?
        };

        debug!("Parsed action: {}", action);
        if action.actions.len() > 1 {
            return Err(MercError::from(format!(
                "Cannot read feature transition system: action \"{}\" has multiple actions",
                label
            )));
        }

        if let Some(action) = action.actions.first() {
            if let Some(arg) = action.args.first() {
                let expr = data_expr_to_bdd(backend, &features, arg)?;
                debug!(
                    "Feature label {}",
                    FormatConfigSet::new(backend, &expr, &support(backend, &expr))
                );
                feature_labels.push(expr);
            } else {
                feature_labels.push(backend.t());
            }
        } else {
            // This is the tau action, is always enabled.
            feature_labels.push(backend.t());
        }
    }

    let original_labels = aut.labels().to_vec();

    // Find the associated feature for each label and relabel the LTS accordingly.
    let aut = aut.relabel_all(|label| {
        let associated_feature = feature_labels[original_labels
            .iter()
            .position(|orig| *orig == label)
            .ok_or("label must have an associated feature")?]
        .clone();

        // This is fine for the tau label.
        Ok(FeaturedLabel::new(backend, label, associated_feature))
    })?;

    Ok(FeatureTransitionSystem::new(aut, features))
}

/// Converts the given data expression into a BDD function.
///
/// The input should be a data expression of the shape `expr = node(var, expr, expr) | tt | ff`, where the second
/// argument of `node` is the case that `var` is true. Panics on an expression of any other shape, and returns an
/// error if `var` does not occur in `variables`.
fn data_expr_to_bdd<B: BddBackend>(
    backend: &B,
    variables: &HashMap<String, B::Bdd>,
    expr: &DataExpr,
) -> Result<B::Bdd, MercError> {
    match &expr.node {
        DataExprKind::Application { function, arguments } => {
            match &function.node {
                // A node must be of the shape 'node(var, true_branch, false_branch)'
                DataExprKind::Id(name) => {
                    if name == "node" {
                        let variable = format!("{}", arguments[0]);
                        let then_branch = data_expr_to_bdd(backend, variables, &arguments[1])?;
                        let else_branch = data_expr_to_bdd(backend, variables, &arguments[2])?;
                        let variable = variables
                            .get(&variable)
                            .ok_or(format!("Variable \"{}\" not found in feature diagram", variable))?;
                        backend.ite(variable, &then_branch, &else_branch)
                    } else {
                        unimplemented!("Conversion of data expression to BDD not implemented for this function");
                    }
                }
                _ => unimplemented!("Conversion of data expression to BDD not implemented for this function"),
            }
        }
        DataExprKind::Id(name) => {
            // Deal with the base cases.
            match name.as_str() {
                "tt" => Ok(backend.t()),
                "ff" => Ok(backend.f()),
                _ => unimplemented!("Cannot convert data expression \"{expr}\" to BDD"),
            }
        }
        _ => unimplemented!("Cannot convert data expression \"{expr}\" to BDD"),
    }
}

/// A feature diagram represented as a BDD.
pub struct FeatureDiagram<B: BddBackend = OxiddBddBackend> {
    /// The mapping from feature names to their BDD variable.
    features: HashMap<String, B::Bdd>,

    /// The feature names in the order they are defined in the input.
    feature_names: Vec<String>,

    /// The variables of the features in the order of `feature_names`, which is also the order of their numbers.
    variables: Vec<VarNo>,

    /// Stores the set of products as a BDD function.
    configuration: B::Bdd,
}

impl<B: BddBackend> FeatureDiagram<B> {
    /// Reads a feature diagram from the input.
    ///
    /// # Details
    ///
    /// The first line is a list of feature names, separated by commas. The
    /// second line is the set of valid products, represented as a feature
    /// expression, see the [crate documentation](crate). The features read from
    /// the first line are added as variables to the backend after the variables
    /// it already has, see [`Self::variables`], so several feature diagrams can
    /// share one backend.
    ///
    /// # Errors
    ///
    /// Returns an error if one of the two lines is missing, if the second line
    /// cannot be parsed, or if it contains a feature that the first line does
    /// not declare.
    ///
    /// # Panics
    ///
    /// Panics if the second line is a data expression that is not a feature
    /// expression.
    pub fn from_reader<R: Read>(backend: &B, input: R) -> Result<Self, MercError> {
        let input = BufReader::new(input);
        let mut line_iter = input.lines();
        let first_line = line_iter.next().ok_or("Expected variable names line")??;

        let variable_names: Vec<String> = first_line.split(',').map(|s| s.trim().to_string()).collect();
        let variables: Vec<VarNo> = backend.add_vars(variable_names.clone())?.collect();
        let functions = variables
            .iter()
            .map(|&var| backend.var(var))
            .collect::<Result<Vec<_>, _>>()?;

        let features = HashMap::from_iter(variable_names.iter().cloned().zip(functions));

        let second_line = line_iter.next().ok_or("Expected initial configuration line")??;
        let initial_configuration = data_expr_to_bdd(backend, &features, &DataExpr::parse(&second_line)?)?;

        Ok(Self {
            features,
            feature_names: variable_names,
            variables,
            configuration: initial_configuration,
        })
    }

    /// Returns the configuration of the feature diagram, i.e., the set of valid products.
    pub fn configuration(&self) -> &B::Bdd {
        &self.configuration
    }

    /// Returns the mapping from feature names to their BDD variables.
    pub fn features(&self) -> &HashMap<String, B::Bdd> {
        &self.features
    }

    /// Returns the variables of the features, in the order of [`Self::feature_names`], which is the order of their
    /// numbers: the order of the bits of a cube.
    pub fn variables(&self) -> &[VarNo] {
        &self.variables
    }

    /// Returns the feature names used in the feature diagram, in the order they are defined in the input.
    pub fn feature_names(&self) -> &[String] {
        &self.feature_names
    }
}

impl<B: BddBackend> fmt::Debug for FeatureDiagram<B> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "features = {}", self.feature_names().join(", "))
    }
}

/// A feature transition system, i.e., a labelled transition system
/// where each label is associated with a feature expression.
pub struct FeatureTransitionSystem<L: TransitionLabel, B: BddBackend = OxiddBddBackend> {
    /// The underlying labelled transition system.
    lts: LabelledTransitionSystem<FeaturedLabel<L, B>>,

    /// The features associated with this feature transition system.
    features: HashMap<String, B::Bdd>,
}

impl<L: TransitionLabel, B: BddBackend> FeatureTransitionSystem<L, B> {
    /// Creates a new feature transition system.
    pub fn new(lts: LabelledTransitionSystem<FeaturedLabel<L, B>>, features: HashMap<String, B::Bdd>) -> Self {
        Self { lts, features }
    }

    /// Returns the features used in the feature diagram.
    pub fn features(&self) -> &HashMap<String, B::Bdd> {
        &self.features
    }
}

/// A transition label associated with a feature expression.
///
/// It keeps a handle to the backend of the feature expression to print it. Labels are compared by their label
/// and feature expression.
#[derive(Clone)]
pub struct FeaturedLabel<L: TransitionLabel, B: BddBackend = OxiddBddBackend> {
    label: L,
    feature_expr: B::Bdd,
    backend: B,
}

impl<L: TransitionLabel, B: BddBackend> FeaturedLabel<L, B> {
    /// Creates a new featured label with the given label and feature expression.
    pub fn new(backend: &B, label: L, feature_expr: B::Bdd) -> Self {
        Self {
            label,
            feature_expr,
            backend: backend.clone(),
        }
    }

    /// Returns the label of this featured label.
    pub fn label(&self) -> &L {
        &self.label
    }

    /// Returns the feature expression of this featured label.
    pub fn feature_expr(&self) -> &B::Bdd {
        &self.feature_expr
    }
}

// The backend is not part of the value of a label, and a `derive` would require `B` to implement these traits.
impl<L: TransitionLabel, B: BddBackend> PartialEq for FeaturedLabel<L, B> {
    fn eq(&self, other: &Self) -> bool {
        (&self.label, &self.feature_expr) == (&other.label, &other.feature_expr)
    }
}

impl<L: TransitionLabel, B: BddBackend> Eq for FeaturedLabel<L, B> {}

impl<L: TransitionLabel, B: BddBackend> Hash for FeaturedLabel<L, B> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        (&self.label, &self.feature_expr).hash(state)
    }
}

impl<L: TransitionLabel, B: BddBackend> PartialOrd for FeaturedLabel<L, B> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl<L: TransitionLabel, B: BddBackend> Ord for FeaturedLabel<L, B> {
    fn cmp(&self, other: &Self) -> Ordering {
        (&self.label, &self.feature_expr).cmp(&(&other.label, &other.feature_expr))
    }
}

impl<L: TransitionLabel, B: BddBackend> TransitionLabel for FeaturedLabel<L, B> {
    delegate::delegate! {
        to self.label {
            fn matches_label(&self, label: &str) -> bool;
            fn is_tau_label(&self) -> bool;
        }
    }

    fn hide(&self, hidden: &[String]) -> Self {
        FeaturedLabel::new(&self.backend, self.label.hide(hidden), self.feature_expr.clone())
    }

    fn from_index(_i: usize) -> Self {
        panic!("Cannot create FeaturedLabel from index");
    }

    fn tau_label() -> Self {
        // TODO: This is annoying, but we need a BDDManager to create the
        // feature label. Perhaps this should be refactored to not require the
        // tau label to be a constant.
        panic!("Cannot create a tau label for FeaturedLabel");
    }
}

impl<L: TransitionLabel, B: BddBackend> fmt::Debug for FeaturedLabel<L, B> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:?} [{}]",
            self.label,
            FormatConfigSet::new(
                &self.backend,
                &self.feature_expr,
                &support(&self.backend, &self.feature_expr)
            )
        )
    }
}

impl<L: TransitionLabel, B: BddBackend> fmt::Display for FeaturedLabel<L, B> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // This is also used for the output in .aut format, so should be valid labels.
        write!(f, "{}", self.label)
    }
}

impl<L: TransitionLabel, B: BddBackend> LTS for FeatureTransitionSystem<L, B> {
    type Label = FeaturedLabel<L, B>;
    type StateLabel<'a>
        = ()
    where
        Self: 'a;

    fn merge_disjoint<Lts>(self, _other: &Lts) -> (LabelledTransitionSystem<FeaturedLabel<L, B>>, StateIndex) {
        unimplemented!("Merging feature transition systems is not yet implemented")
    }

    delegate::delegate! {
        to self.lts {
            fn initial_state_index(&self) -> StateIndex;
            fn num_of_states(&self) -> usize;
            fn num_of_labels(&self) -> usize;
            fn num_of_transitions(&self) -> usize;
            fn labels(&self) -> &[FeaturedLabel<L, B>];
            fn outgoing_transitions(&self, state_index: StateIndex) -> impl Iterator<Item = Transition>;
            fn iter_states(&self) -> impl Iterator<Item = StateIndex> + '_;
            fn is_hidden_label(&self, label_index: LabelIndex) -> bool;
            fn state_label(&self, state_index: StateIndex) -> Option<()>;
        }
    }
}

#[cfg(test)]
mod tests {
    use merc_lts::LTS;
    use merc_lts::read_aut;
    use merc_symbolic::BddBackend;
    use merc_symbolic::support;

    use crate::FeatureDiagram;
    use crate::read_fts;
    use merc_symbolic::bdd_backend_tests;

    bdd_backend_tests!(
        test_read_minepump_fts => check_read_minepump_fts,
        test_feature_diagrams_share_a_backend => check_feature_diagrams_share_a_backend,
    );

    fn check_read_minepump_fts<B: BddBackend>(new_bdd_backend: fn() -> B) {
        let backend = &new_bdd_backend();

        let feature_diagram = FeatureDiagram::from_reader(
            backend,
            include_bytes!("../../../../examples/vpg/minepump_fts.fd") as &[u8],
        )
        .unwrap();

        let input = include_bytes!("../../../../examples/vpg/minepump_fts.aut") as &[u8];
        let fts = read_fts(backend, input, feature_diagram.features).unwrap();

        // The feature transition system has the structure and the labels of the plain LTS.
        let lts = read_aut(input).unwrap();
        assert_eq!(fts.initial_state_index(), lts.initial_state_index());
        assert_eq!(fts.num_of_states(), lts.num_of_states());
        assert_eq!(fts.num_of_transitions(), lts.num_of_transitions());
        assert_eq!(fts.labels().len(), lts.labels().len());
        for (featured, plain) in fts.labels().iter().zip(lts.labels()) {
            assert_eq!(featured.to_string(), plain.to_string());
        }
        for state in lts.iter_states() {
            let expected: Vec<_> = lts.outgoing_transitions(state).map(|t| (t.label, t.to)).collect();
            let result: Vec<_> = fts.outgoing_transitions(state).map(|t| (t.label, t.to)).collect();
            assert_eq!(result, expected);
        }
    }

    /// A second feature diagram in the same backend obtains fresh variables, and its configuration is the first
    /// one with the variables renamed.
    fn check_feature_diagrams_share_a_backend<B: BddBackend>(new_bdd_backend: fn() -> B) {
        let backend = &new_bdd_backend();
        let input = include_bytes!("../../../../examples/vpg/minepump_fts.fd") as &[u8];
        let first = FeatureDiagram::from_reader(backend, input).unwrap();
        let second = FeatureDiagram::from_reader(backend, input).unwrap();

        assert_eq!(first.variables().len(), second.variables().len());
        assert!(
            first.variables().iter().all(|var| !second.variables().contains(var)),
            "the variables of the diagrams overlap"
        );
        assert!(
            support(backend, second.configuration())
                .iter()
                .all(|var| second.variables().contains(var)),
            "the configuration depends on variables of the other diagram"
        );

        let first_variables = first
            .variables()
            .iter()
            .map(|&var| backend.var(var))
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let renamed = backend
            .substitute(second.configuration(), second.variables(), &first_variables)
            .unwrap();
        assert!(renamed == *first.configuration());
    }
}
