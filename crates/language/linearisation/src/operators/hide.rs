use ahash::AHashSet;
use merc_aterm::ATermString;

use crate::linear::LinearProcess;
use crate::linear::TERMINATE;

/// `hide(labels, process)`: removes the actions with a name in `labels` from every multi-action,
/// which makes a multi-action of hidden actions `tau`.
///
/// Phase 10 of the linearisation, as mCRL2's `linearise_hide.h`. The result is well formed when
/// `process` is.
pub fn hide(mut process: LinearProcess, labels: &[ATermString]) -> LinearProcess {
    debug_assert!(
        labels.iter().all(|label| label.value() != TERMINATE),
        "{TERMINATE} cannot be hidden"
    );

    let hidden: AHashSet<&ATermString> = labels.iter().collect();
    for summand in &mut process.action_summands {
        summand
            .action
            .actions
            .retain(|action| !hidden.contains(&action.label.name));
    }

    debug_assert!(process.is_well_formed(), "the linear process is not well formed");
    process
}

#[cfg(test)]
mod tests {
    use merc_aterm::ATermString;

    use super::hide;
    use crate::operators::tests::names;
    use crate::operators::tests::process;

    #[test]
    fn test_hidden_actions_are_removed() {
        let hidden = hide(process(&[&["a", "b"]]), &[ATermString::new("a")]);
        assert_eq!(names(&hidden), [vec!["b"]]);

        let hidden = hide(process(&[&["a", "b"]]), &[ATermString::new("a"), ATermString::new("b")]);
        assert_eq!(names(&hidden), [Vec::<&str>::new()]);
    }
}
