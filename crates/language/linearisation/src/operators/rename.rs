use ahash::AHashMap;
use merc_aterm::ATermString;

use crate::RenameExpression;
use crate::linear::LinearProcess;
use crate::utilities::sort_actions;

/// `rename(renames, process)`: renames the actions of every multi-action. The renamed label has
/// the sorts of the original, which type checking guarantees to be declared.
///
/// Phase 10 of the linearisation, as mCRL2's `linearise_rename.h`. The result is well formed when
/// `process` is.
pub fn rename(mut process: LinearProcess, renames: &[RenameExpression]) -> LinearProcess {
    let map: AHashMap<&ATermString, &ATermString> = renames.iter().map(|rename| (&rename.from, &rename.to)).collect();

    for summand in &mut process.action_summands {
        for action in &mut summand.action.actions {
            if let Some(to) = map.get(&action.label.name) {
                action.label.name = (*to).clone();
            }
        }
        sort_actions(&mut summand.action);
    }

    debug_assert!(process.is_well_formed(), "the linear process is not well formed");
    process
}

#[cfg(test)]
mod tests {
    use merc_aterm::ATermString;
    use merc_data::DataExpression;
    use merc_data::SortExpression;
    use merc_lps::Action;
    use merc_lps::ActionLabel;
    use merc_lps::MultiAction;

    use super::rename;
    use crate::RenameExpression;
    use crate::operators::tests::names;
    use crate::operators::tests::process;

    #[test]
    fn test_renamed_actions_are_sorted_again() {
        let renames = [RenameExpression {
            from: ATermString::new("a"),
            to: ATermString::new("c"),
        }];
        let renamed = rename(process(&[&["a", "b"]]), &renames);
        assert_eq!(names(&renamed), [vec!["b", "c"]]);
        assert!(renamed.is_well_formed());
    }

    /// The renaming `from₁ -> to₁, …`.
    fn renaming(pairs: &[(&str, &str)]) -> Vec<RenameExpression> {
        pairs
            .iter()
            .map(|(from, to)| RenameExpression {
                from: ATermString::new(*from),
                to: ATermString::new(*to),
            })
            .collect()
    }

    /// The names of the multi-action `names` after `renames`.
    fn renamed(renames: &[RenameExpression], names_: &[&str]) -> Vec<String> {
        names(&rename(process(&[names_]), renames))[0]
            .iter()
            .map(|name| name.to_string())
            .collect()
    }

    /// `test_rename_action`, `test_rename_action_list` and `test_rename_multi_action` of
    /// mCRL2's `linearise_rename_test.cpp`: every action is renamed by the rule for its name, if
    /// any, and the result is sorted.
    #[test]
    fn test_rename_actions() {
        let ab = renaming(&[("a", "b")]);
        let ad = renaming(&[("a", "d")]);
        let cd = renaming(&[("c", "d")]);
        let ab_cd = renaming(&[("a", "b"), ("c", "d")]);
        for (renames, input, expected) in [
            (&ab, &["a"][..], &["b"][..]),
            (&ab, &["b"], &["b"]),
            (&ab, &["c"], &["c"]),
            (&cd, &["a"], &["a"]),
            (&cd, &["c"], &["d"]),
            (&ab_cd, &["a"], &["b"]),
            (&ab_cd, &["c"], &["d"]),
            (&ab_cd, &["e"], &["e"]),
            (&ab, &["a", "b"], &["b", "b"]),
            (&ab, &["d", "e"], &["d", "e"]),
            (&cd, &["b", "c"], &["b", "d"]),
            (&cd, &["c", "d"], &["d", "d"]),
            (&ab_cd, &["a", "b"], &["b", "b"]),
            (&ab_cd, &["b", "c"], &["b", "d"]),
            (&ab_cd, &["c", "d"], &["d", "d"]),
            (&ab, &["a", "c"], &["b", "c"]),
            (&cd, &["a", "c"], &["a", "d"]),
            (&ab_cd, &["a", "c"], &["b", "d"]),
            (&ad, &["a", "b"], &["b", "d"]),
            (&ad, &["a", "c"], &["c", "d"]),
            (&ad, &["a", "e"], &["d", "e"]),
            (&ad, &["b", "c"], &["b", "c"]),
        ] {
            assert_eq!(renamed(renames, input), expected, "{input:?}");
        }
    }

    /// `test_rename_action_with_sort`: a renamed action keeps its sorts and arguments.
    #[test]
    fn test_rename_action_with_sort() {
        let mut input = process(&[&[]]);
        input.action_summands[0].action = MultiAction::untimed(vec![Action::new(
            ActionLabel::new(ATermString::new("a"), vec![SortExpression::bool()]),
            vec![DataExpression::bool_literal(true)],
        )]);
        let result = rename(input, &renaming(&[("a", "b")]));
        let action = &result.action_summands[0].action.actions[0];
        assert_eq!(action.label.name.value(), "b");
        assert_eq!(action.label.sorts, [SortExpression::bool()]);
        assert_eq!(action.arguments, [DataExpression::bool_literal(true)]);
    }

    /// `test_rename_summand` and `test_rename_summand_vector`: only the multi-actions change.
    #[test]
    fn test_rename_summands() {
        let input = process(&[&["a"], &["c"], &["e"]]);
        let result = rename(input.clone(), &renaming(&[("a", "b"), ("c", "d")]));
        assert_eq!(names(&result), [vec!["b"], vec!["d"], vec!["e"]]);
        for (before, after) in input.action_summands.iter().zip(&result.action_summands) {
            assert_eq!(before.summation_variables, after.summation_variables);
            assert_eq!(before.condition, after.condition);
            assert_eq!(before.next_state, after.next_state);
        }
    }
}
