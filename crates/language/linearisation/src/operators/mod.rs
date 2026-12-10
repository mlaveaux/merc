// Phase 10: the operators on linear processes.

mod allow_block;
pub mod alphabet;
mod clustering;
mod communication;
#[cfg(test)]
mod communication_mcrl2_test;
mod hide;
mod parallel;
mod rename;
mod sum_elimination;

pub use allow_block::MultiActionFilter;
pub use allow_block::Names;
pub use allow_block::filter;
pub use clustering::cluster;
pub use communication::communication;
pub use hide::hide;
pub use parallel::merge;
pub use rename::rename;
pub use sum_elimination::eliminate_sums;

#[cfg(test)]
mod tests {
    use merc_aterm::ATermString;
    use merc_data::DataExpression;
    use merc_lps::Action;
    use merc_lps::ActionLabel;
    use merc_lps::ActionSummand;
    use merc_lps::MultiAction;

    use crate::linear::LinearProcess;
    use crate::utilities::sorted;

    /// A linear process without parameters, with a summand `true -> α . P` for every list of
    /// action names `α` in `summands`.
    pub fn process(summands: &[&[&str]]) -> LinearProcess {
        let summand = |names: &&[&str]| {
            ActionSummand::new(
                Vec::new(),
                DataExpression::bool_literal(true),
                sorted(MultiAction::untimed(
                    names
                        .iter()
                        .map(|name| Action::new(ActionLabel::new(ATermString::new(*name), Vec::new()), Vec::new()))
                        .collect(),
                )),
                Vec::new(),
            )
        };
        LinearProcess::new(
            Vec::new(),
            summands.iter().map(summand).collect(),
            Vec::new(),
            Vec::new(),
            None,
        )
    }

    /// The action names of every summand of `process`.
    pub fn names(process: &LinearProcess) -> Vec<Vec<&str>> {
        process
            .action_summands
            .iter()
            .map(|summand| {
                summand
                    .action
                    .actions
                    .iter()
                    .map(|action| action.label.name.value())
                    .collect()
            })
            .collect()
    }
}
