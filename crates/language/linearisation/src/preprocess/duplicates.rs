use ahash::AHashMap;
use merc_data::DataVariable;
use merc_data::SortExpression;

use crate::preprocess::EquationId;
use crate::preprocess::ProcessTable;
use crate::preprocess::TableEquation;
use crate::preprocess::TableExpression;
use crate::process::reindex;
use crate::utilities::Naming;
use crate::utilities::Substitution;

/// Merges the equations of `table` that are equal up to their name and the names of their
/// parameters, until no two equations are (mCRL2's `remove_duplicate_equations`). Merging can
/// make further equations equal, as for `P = a . P` and `Q = a . Q`.
///
/// The first equation of every class is kept, so `init` stays the first, and the kept equations
/// keep their relative order. The result has the same behaviour as `table`, since merged
/// equations are equal up to the renaming of the processes that they call.
pub fn remove_duplicate_equations(table: ProcessTable) -> ProcessTable {
    // Every parameter becomes a positional variable whose name cannot occur in the source.
    let canonical: Vec<TableExpression> = table
        .equations
        .iter()
        .map(|equation| {
            let positional = equation.parameters.iter().enumerate().map(|(index, parameter)| {
                DataVariable::with_sort(format!("@p{index}").as_str(), parameter.sort()).into()
            });
            Substitution::from_pairs(&equation.parameters, positional)
                .apply_process(&equation.body, &mut Naming::avoiding(Vec::new()))
        })
        .collect();

    // The equation that every equation is merged into. This starts from one class for every
    // list of parameter sorts, and splits the classes whose bodies differ, up to the classes of
    // the processes that they call, until they are stable: the coarsest such partition.
    let mut first_with_sorts: AHashMap<Vec<SortExpression>, EquationId> = AHashMap::new();
    let mut representative: AHashMap<EquationId, EquationId> = table
        .equations
        .iter()
        .enumerate()
        .map(|(id, equation)| {
            let id = EquationId::new(id);
            let sorts = equation
                .parameters
                .iter()
                .map(|parameter| parameter.sort().protect())
                .collect();
            (id, *first_with_sorts.entry(sorts).or_insert(id))
        })
        .collect();
    loop {
        let mut classes: AHashMap<(EquationId, TableExpression), EquationId> = AHashMap::new();
        let next: AHashMap<EquationId, EquationId> = canonical
            .iter()
            .enumerate()
            .map(|(id, body)| {
                let id = EquationId::new(id);
                let key = (representative[&id], reindex(body, &representative));
                (id, *classes.entry(key).or_insert(id))
            })
            .collect();
        if next == representative {
            break;
        }
        representative = next;
    }

    // Keep the representatives, numbered in their original order.
    let kept: Vec<EquationId> = table.ids().filter(|id| representative[id] == *id).collect();
    let index: AHashMap<EquationId, EquationId> = kept
        .iter()
        .enumerate()
        .map(|(index, id)| (*id, EquationId::new(index)))
        .collect();
    let renumber: AHashMap<EquationId, EquationId> = representative
        .iter()
        .map(|(id, representative)| (*id, index[representative]))
        .collect();
    let equations = kept
        .iter()
        .map(|id| {
            let equation = &table.equations[*id];
            TableEquation::new(
                equation.name.clone(),
                equation.parameters.clone(),
                reindex(&equation.body, &renumber),
            )
        })
        .collect();

    ProcessTable::from_equations(equations, index[&table.init])
}

#[cfg(test)]
mod tests {
    use super::remove_duplicate_equations;
    use crate::test_utilities::table;

    /// The number of equations after removing the duplicates of the table of `text`.
    fn remaining(text: &str) -> usize {
        let (_, table) = table(text);
        let table = remove_duplicate_equations(table);
        assert!(table.is_consistent());
        assert_eq!(table.equations[table.init].name, "init");
        table.equations.len()
    }

    #[test]
    #[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
    fn test_recursive_duplicates_are_merged() {
        assert_eq!(remaining("act a; proc P = a . P; Q = a . Q; init P + Q;"), 2);
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_parameter_sorts_are_distinguished() {
        assert_eq!(
            remaining("act a; proc P(n: Nat) = a . P(n); Q(b: Bool) = a . Q(b); init P(0) + Q(true);"),
            3
        );
    }

    /// `P` and `R` have equal bodies up to the processes they call, which differ.
    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_different_successors_are_distinguished() {
        assert_eq!(
            remaining("act a, b; proc P = a . Q; Q = b . P; R = a . R; init P + R;"),
            4
        );
    }
}
