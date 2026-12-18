#![doc = include_str!("../README.md")]

mod complete_data_specification;
mod lowering;
mod number_encoding;
mod raise;
mod system_symbols;

#[cfg(test)]
mod instantiation_tests;

pub use complete_data_specification::add_expression_sorts;
pub use complete_data_specification::complete_data_specification;
pub use lowering::lower_data_specification;
pub use lowering::lower_expression;
pub use number_encoding::number_encoding;
pub use raise::Pretty;
pub use raise::PrettyDataSpecification;
pub use raise::raise_data_expression;
pub use raise::raise_sort;
