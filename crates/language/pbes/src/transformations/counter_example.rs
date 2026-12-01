//! Removal of the counter-example information that `lps2pbes --counter-example` adds to a PBES.
//!
//! Ported from mCRL2's `remove_counterexample_info` (`pbes_remove_counterexample_info.h`) and
//! `pre_srf2srfpbes` (`srf_pbes.h`).

use std::collections::HashMap;

use crate::CounterExampleKind;
use crate::Pbes;
use crate::PbesEquation;
use crate::PbesExpression;
use crate::PbesExpressionRef;
use crate::SrfEquation;
use crate::SrfPbes;
use crate::SrfSummand;
use crate::simplify_srf_pbes;
use crate::transformations::simplify::replace_instantiations;

/// Removes the counter-example information from `pbes`, except for the equations of kind `keep`.
///
/// Every instantiation of a `Zpos`/`Zneg` variable of another kind than `keep` is replaced by its
/// solution (`true` for `Zpos`, `false` for `Zneg`), and the equations of those variables are
/// removed. The right-hand sides of the other equations are then simplified, which removes the
/// constants that the substitution introduced.
///
/// - With `keep = None` the result is the *core* of the PBES, which has the same solution but
///   lacks the dependencies that only serve to record evidence. The first phase of evidence
///   generation solves it.
/// - With `keep = Some(kind)` the evidence of `kind` is retained: [CounterExampleKind::Positive]
///   when the PBES is true (a witness), [CounterExampleKind::Negative] when it is false (a
///   counterexample). The second phase of evidence generation explores this PBES.
///
/// The simplification folds the constants `true` and `false` as mCRL2's `simplify_rewriter` does,
/// except that it neither removes quantified variables that do not occur in the body nor merges two
/// data operands into a single data expression.
pub fn remove_counter_example_info(pbes: &Pbes, keep: Option<CounterExampleKind>) -> Pbes {
    let mut cache = HashMap::new();
    let equations = pbes
        .equations
        .iter()
        .filter_map(
            |equation| match CounterExampleKind::of_name(equation.variable.name().value()) {
                None => Some(PbesEquation::new(
                    equation.symbol,
                    equation.variable.clone(),
                    substitute_counter_examples(&equation.formula.copy(), keep, &mut cache),
                )),
                Some(kind) if Some(kind) == keep => Some(equation.clone()),
                Some(_) => None,
            },
        )
        .collect();

    Pbes::new(
        pbes.data_specification.clone(),
        pbes.global_variables.clone(),
        equations,
        pbes.initial_state.clone(),
    )
}

/// Converts a PBES in pre-SRF (see [crate::pbes_to_pre_srf]) into SRF by removing its
/// counter-example information: the counter-example equations are dropped, and the
/// counter-example variables in the summand conditions are replaced by their solutions. The
/// result is simplified with [simplify_srf_pbes], which removes the summands that this makes
/// trivial.
pub fn pre_srf_to_srf(pbes: &SrfPbes) -> SrfPbes {
    let mut cache = HashMap::new();
    let mut remove = |equation: &SrfEquation| {
        let summands = equation
            .summands
            .iter()
            .map(|summand| {
                // Only conditions may refer to counter-example variables; a summand target never does.
                debug_assert!(
                    CounterExampleKind::of_name(summand.variable.name().value()).is_none(),
                    "the target of a pre-SRF summand is not a counter-example variable"
                );
                SrfSummand::new(
                    summand.parameters.clone(),
                    substitute_counter_examples(&summand.condition.copy(), None, &mut cache),
                    summand.variable.clone(),
                )
            })
            .collect();
        SrfEquation::new(
            equation.symbol,
            equation.variable.clone(),
            summands,
            equation.conjunctive,
        )
    };

    let equations = pbes
        .equations
        .iter()
        .filter(|equation| CounterExampleKind::of_name(equation.variable.name().value()).is_none())
        .map(&mut remove)
        .collect();
    let srf = SrfPbes::new(
        pbes.data_specification.clone(),
        pbes.global_variables.clone(),
        equations,
        remove(&pbes.false_equation),
        remove(&pbes.true_equation),
        pbes.initial_state.clone(),
    );
    simplify_srf_pbes(&srf)
}

/// Replaces every counter-example instantiation in `expr` whose kind is not `keep` by its solution,
/// and simplifies the result bottom-up for the constants `true` and `false`.
///
/// `cache` memoises the result for every subexpression, and must only be shared between calls
/// with the same `keep`.
fn substitute_counter_examples(
    expr: &PbesExpressionRef<'_>,
    keep: Option<CounterExampleKind>,
    cache: &mut HashMap<PbesExpression, PbesExpression>,
) -> PbesExpression {
    replace_instantiations(expr, cache, |instantiation| {
        match CounterExampleKind::of_name(instantiation.name().value()) {
            Some(kind) if Some(kind) != keep => Some(kind.solution()),
            _ => None,
        }
    })
}

#[cfg(test)]
mod tests {
    use merc_data::DataApplication;
    use merc_data::DataExpression;
    use merc_data::DataFunctionSymbol;
    use merc_data::DataVariable;
    use merc_data::Mcrl2DataSpecification;
    use merc_data::SortExpression;
    use merc_utilities::optimized_conjunction;

    use crate::CounterExampleKind;
    use crate::FixpointSymbol;
    use crate::Pbes;
    use crate::PbesEquation;
    use crate::PbesExpression;
    use crate::PropositionalVariable;
    use crate::PropositionalVariableInstantiation;
    use crate::SrfPbes;
    use crate::pbes_to_pre_srf;

    use super::pre_srf_to_srf;
    use super::remove_counter_example_info;

    fn nat(value: &str) -> DataExpression {
        DataFunctionSymbol::with_sort(value, SortExpression::nat().copy()).into()
    }

    fn nat_operator(
        name: &str,
        codomain: &SortExpression,
        lhs: &DataExpression,
        rhs: &DataExpression,
    ) -> DataExpression {
        let nat = SortExpression::nat();
        let symbol = DataFunctionSymbol::with_signature(name, &[nat.clone(), nat], codomain);
        DataApplication::with_args(&symbol, &[lhs.copy(), rhs.copy()]).into()
    }

    fn instantiation(name: &str, arguments: &[DataExpression]) -> PbesExpression {
        PropositionalVariableInstantiation::new(name, arguments).into()
    }

    /// The parts of the example of Stramaglia, Keiren, Laveaux and Willemse, *Efficient Evidence
    /// Generation for Modal mu-Calculus Model Checking* (TACAS 2025):
    ///
    /// ```text
    /// mu X(s: Nat) = (exists n: Nat. val(s == 1) && val(0 < n && n < 3)
    ///                  && (X(s+n) || Zneg_0_(s, s+n)) && Zpos_0_(s, s+n)) || Y(s);
    /// nu Y(s: Nat) = val(s == 3) && (Y(s) || Zneg_1_(s, s)) && Zpos_1_(s, s);
    /// ```
    struct Example {
        n: DataVariable,
        /// The data conditions of the quantifier body of `X`.
        x_conditions: [PbesExpression; 2],
        /// `X(s+n)`, `Zneg_0_(s, s+n)` and `Zpos_0_(s, s+n)`.
        x_dependencies: [PbesExpression; 3],
        /// `val(s == 3)`.
        y_condition: PbesExpression,
        /// `Y(s)`, `Zneg_1_(s, s)` and `Zpos_1_(s, s)`.
        y_dependencies: [PbesExpression; 3],
        /// `Y(s)` in the right-hand side of `X`.
        x_to_y: PbesExpression,
        pbes: Pbes,
    }

    impl Example {
        fn new() -> Example {
            let s = DataVariable::with_sort("s", SortExpression::nat().copy());
            let s1 = DataVariable::with_sort("s1", SortExpression::nat().copy());
            let n = DataVariable::with_sort("n", SortExpression::nat().copy());
            let s_: DataExpression = s.clone().into();
            let n_: DataExpression = n.clone().into();
            let sn = nat_operator("+", &SortExpression::nat(), &s_, &n_);
            let less =
                |lhs: &DataExpression, rhs: &DataExpression| nat_operator("<", &SortExpression::bool(), lhs, rhs);

            let x_conditions = [
                DataExpression::equal(&SortExpression::nat(), &s_, &nat("1")).into(),
                DataExpression::and(&less(&nat("0"), &n_), &less(&n_, &nat("3"))).into(),
            ];
            let x_dependencies = [
                instantiation("X", std::slice::from_ref(&sn)),
                instantiation("Zneg_0_", &[s_.clone(), sn.clone()]),
                instantiation("Zpos_0_", &[s_.clone(), sn.clone()]),
            ];
            let y_condition: PbesExpression = DataExpression::equal(&SortExpression::nat(), &s_, &nat("3")).into();
            let y_dependencies = [
                instantiation("Y", std::slice::from_ref(&s_)),
                instantiation("Zneg_1_", &[s_.clone(), s_.clone()]),
                instantiation("Zpos_1_", &[s_.clone(), s_.clone()]),
            ];
            let x_to_y = instantiation("Y", std::slice::from_ref(&s_));

            let [x_target, x_neg, x_pos] = &x_dependencies;
            let body = optimized_conjunction(
                x_conditions
                    .iter()
                    .cloned()
                    .chain([PbesExpression::or(x_target, x_neg), x_pos.clone()]),
            );
            let x = PbesExpression::or(&PbesExpression::exists(std::slice::from_ref(&n), &body), &x_to_y);

            let [y_target, y_neg, y_pos] = &y_dependencies;
            let y = optimized_conjunction([y_condition.clone(), PbesExpression::or(y_target, y_neg), y_pos.clone()]);

            let parameters = [s.clone(), s1];
            let equation = |symbol, name: &str, parameters: &[DataVariable], formula| {
                PbesEquation::new(symbol, PropositionalVariable::new(name, parameters), formula)
            };
            let pbes = Pbes::new(
                Mcrl2DataSpecification::default(),
                Vec::new(),
                vec![
                    equation(FixpointSymbol::Mu, "X", std::slice::from_ref(&s), x),
                    equation(FixpointSymbol::Nu, "Y", std::slice::from_ref(&s), y),
                    equation(
                        FixpointSymbol::Nu,
                        "Zpos_0_",
                        &parameters,
                        PbesExpression::true_constant(),
                    ),
                    equation(
                        FixpointSymbol::Nu,
                        "Zpos_1_",
                        &parameters,
                        PbesExpression::true_constant(),
                    ),
                    equation(
                        FixpointSymbol::Mu,
                        "Zneg_0_",
                        &parameters,
                        PbesExpression::false_constant(),
                    ),
                    equation(
                        FixpointSymbol::Mu,
                        "Zneg_1_",
                        &parameters,
                        PbesExpression::false_constant(),
                    ),
                ],
                PropositionalVariableInstantiation::new("X", &[nat("0")]),
            );

            Example {
                n,
                x_conditions,
                x_dependencies,
                y_condition,
                y_dependencies,
                x_to_y,
                pbes,
            }
        }

        /// The right-hand side of `X` whose quantifier body ends with `dependencies`.
        fn x(&self, dependencies: impl IntoIterator<Item = PbesExpression>) -> PbesExpression {
            let body = optimized_conjunction(self.x_conditions.iter().cloned().chain(dependencies));
            PbesExpression::or(
                &PbesExpression::exists(std::slice::from_ref(&self.n), &body),
                &self.x_to_y,
            )
        }

        /// The right-hand side of `Y` that ends with `dependencies`.
        fn y(&self, dependencies: impl IntoIterator<Item = PbesExpression>) -> PbesExpression {
            optimized_conjunction(std::iter::once(self.y_condition.clone()).chain(dependencies))
        }
    }

    fn equation_names(pbes: &Pbes) -> Vec<String> {
        pbes.equations
            .iter()
            .map(|equation| equation.variable.name().value().to_string())
            .collect()
    }

    fn formula<'a>(pbes: &'a Pbes, name: &str) -> &'a PbesExpression {
        &pbes
            .equations
            .iter()
            .find(|equation| equation.variable.name().value() == name)
            .unwrap_or_else(|| panic!("equation {name} not found"))
            .formula
    }

    #[test]
    fn test_remove_all_counter_example_info() {
        let example = Example::new();
        let core = remove_counter_example_info(&example.pbes, None);

        assert_eq!(equation_names(&core), ["X", "Y"]);
        let [x_target, _, _] = example.x_dependencies.clone();
        let [y_target, _, _] = example.y_dependencies.clone();
        assert_eq!(formula(&core, "X"), &example.x([x_target]));
        assert_eq!(formula(&core, "Y"), &example.y([y_target]));
        assert_eq!(core.initial_state, example.pbes.initial_state);
    }

    #[test]
    fn test_keep_negative_counter_example_info() {
        let example = Example::new();
        let result = remove_counter_example_info(&example.pbes, Some(CounterExampleKind::Negative));

        assert_eq!(equation_names(&result), ["X", "Y", "Zneg_0_", "Zneg_1_"]);
        let [x_target, x_neg, _] = example.x_dependencies.clone();
        let [y_target, y_neg, _] = example.y_dependencies.clone();
        assert_eq!(
            formula(&result, "X"),
            &example.x([PbesExpression::or(&x_target, &x_neg)])
        );
        assert_eq!(
            formula(&result, "Y"),
            &example.y([PbesExpression::or(&y_target, &y_neg)])
        );
    }

    #[test]
    fn test_keep_positive_counter_example_info() {
        let example = Example::new();
        let result = remove_counter_example_info(&example.pbes, Some(CounterExampleKind::Positive));

        assert_eq!(equation_names(&result), ["X", "Y", "Zpos_0_", "Zpos_1_"]);
        let [x_target, _, x_pos] = example.x_dependencies.clone();
        let [y_target, _, y_pos] = example.y_dependencies.clone();
        assert_eq!(formula(&result, "X"), &example.x([x_target, x_pos]));
        assert_eq!(formula(&result, "Y"), &example.y([y_target, y_pos]));
    }

    /// Constants that the substitution introduces under a negation, an implication or a quantifier
    /// are simplified away as well.
    #[test]
    fn test_remove_counter_example_info_simplifies() {
        let b = DataVariable::with_sort("b", SortExpression::bool().copy());
        let x = instantiation("X", &[]);
        let pos = instantiation("Zpos_0_a", &[]);
        let neg = instantiation("Zneg_0_a", &[]);

        // nu X = (!Zneg_0_a => X) && (forall b: Bool. Zpos_0_a) && (exists b: Bool. Zneg_0_a || X);
        let x_formula = optimized_conjunction([
            PbesExpression::imp(&PbesExpression::not(&neg), &x),
            PbesExpression::forall(std::slice::from_ref(&b), &pos),
            PbesExpression::exists(std::slice::from_ref(&b), &PbesExpression::or(&neg, &x)),
        ]);
        let pbes = Pbes::new(
            Mcrl2DataSpecification::default(),
            Vec::new(),
            vec![
                PbesEquation::new(FixpointSymbol::Nu, PropositionalVariable::new("X", &[]), x_formula),
                PbesEquation::new(
                    FixpointSymbol::Nu,
                    PropositionalVariable::new("Zpos_0_a", &[]),
                    PbesExpression::true_constant(),
                ),
                PbesEquation::new(
                    FixpointSymbol::Mu,
                    PropositionalVariable::new("Zneg_0_a", &[]),
                    PbesExpression::false_constant(),
                ),
            ],
            PropositionalVariableInstantiation::new("X", &[]),
        );

        let core = remove_counter_example_info(&pbes, None);
        let expected = optimized_conjunction([x.clone(), PbesExpression::exists(std::slice::from_ref(&b), &x)]);
        assert_eq!(equation_names(&core), ["X"]);
        assert_eq!(formula(&core, "X"), &expected);
    }

    fn summand_count(srf: &SrfPbes, name: &str) -> usize {
        srf.equations()
            .find(|equation| equation.variable().name().value() == name)
            .unwrap_or_else(|| panic!("equation {name} not found"))
            .summands()
            .len()
    }

    /// The second part of the example from the paper, ported from `test_example_stramaglia_paper`
    /// in mCRL2's `srf_pbes_test.cpp`: substituting the counter-example variables turns two
    /// disjuncts of `X` into dead disjuncts and a guard of `Y` into a vacuous conjunct, which are
    /// simplified away.
    #[test]
    fn test_pre_srf_to_srf_stramaglia_paper() {
        let example = Example::new();
        let pre_srf = pbes_to_pre_srf(&example.pbes, true).unwrap();
        assert_eq!(summand_count(&pre_srf, "X"), 3);

        let srf = pre_srf_to_srf(&pre_srf);
        assert!(
            srf.equations()
                .all(|equation| CounterExampleKind::of_name(equation.variable().name().value()).is_none()),
            "the counter-example equations are removed"
        );
        assert_eq!(summand_count(&srf, "X"), 2);
        assert_eq!(summand_count(&srf, "Y"), 2);
    }
}
