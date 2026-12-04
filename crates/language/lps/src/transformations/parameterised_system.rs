use merc_data::DataExpression;
use merc_data::DataVariable;
use merc_equations::Arguments;
use merc_equations::EquationIndex;
use merc_equations::ParameterisedSystem;
use merc_equations::Visitor;
use merc_equations::retained;

use crate::LinearProcessSpecification;
use crate::transformations::map_summand::map_action_summand;
use crate::transformations::map_summand::map_deadlock_summand;

/// An LPS is a system of one equation, the process: every action summand observes its action
/// and instantiates the process with its next state under its condition, and every deadlock
/// summand observes its condition and time.
impl ParameterisedSystem for LinearProcessSpecification {
    fn num_equations(&self) -> usize {
        1
    }

    fn parameters(&self, equation: EquationIndex) -> &[DataVariable] {
        debug_assert_eq!(equation.value(), 0, "an LPS has one equation");
        &self.process_parameters
    }

    fn initial(&self) -> (EquationIndex, &[DataExpression]) {
        (EquationIndex::new(0), &self.initial_state)
    }

    fn global_variables(&self) -> &[DataVariable] {
        &self.global_variables
    }

    fn retain_global_variables(&mut self, keep: &[bool]) {
        self.global_variables = retained(std::mem::take(&mut self.global_variables), keep);
    }

    fn map_initial<F: FnMut(&DataExpression) -> DataExpression>(&mut self, f: &mut F) {
        for value in &mut self.initial_state {
            *value = f(value);
        }
    }

    fn visit<V: Visitor>(&self, equation: EquationIndex, visitor: &mut V) {
        debug_assert_eq!(equation.value(), 0, "an LPS has one equation");
        for summand in &self.action_summands {
            for argument in summand.action.actions.iter().flat_map(|action| &action.arguments) {
                visitor.observe(argument);
            }
            if let Some(time) = &summand.action.time {
                visitor.observe(time);
            }
            visitor.instantiation(
                std::slice::from_ref(&summand.condition),
                &summand.summation_variables,
                equation,
                Arguments::Partial(&summand.next_state),
            );
        }
        for summand in &self.deadlock_summands {
            visitor.observe(&summand.condition);
            if let Some(time) = &summand.time {
                visitor.observe(time);
            }
        }
    }

    fn map_data<F: FnMut(&DataExpression) -> DataExpression>(&mut self, equation: EquationIndex, f: &mut F) {
        debug_assert_eq!(equation.value(), 0, "an LPS has one equation");
        for summand in &mut self.action_summands {
            map_action_summand(summand, |_, expression| f(expression));
        }
        for summand in &mut self.deadlock_summands {
            map_deadlock_summand(summand, |_, expression| f(expression));
        }
    }

    fn retain_parameters(&mut self, equation: EquationIndex, keep: &[bool]) {
        debug_assert_eq!(equation.value(), 0, "an LPS has one equation");
        for summand in &mut self.action_summands {
            summand.next_state = retained(std::mem::take(&mut summand.next_state), keep);
        }
        self.process_parameters = retained(std::mem::take(&mut self.process_parameters), keep);
        self.initial_state = retained(std::mem::take(&mut self.initial_state), keep);
    }
}
