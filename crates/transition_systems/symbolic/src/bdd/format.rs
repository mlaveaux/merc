use std::fmt;

use itertools::Itertools;
use oxidd::Function;
use oxidd::bdd::BDDFunction;
use oxidd::util::OptBool;

use crate::BddOps;
use crate::CubeIter;
use crate::OxiddBddBackend;

/// A helper structure to format configuration sets for output.
pub struct FormatConfigSet<'a, O: BddOps = OxiddBddBackend> {
    ops: O,
    bdd: &'a O::Bdd,
}

impl<'a, O: BddOps> FormatConfigSet<'a, O> {
    /// Formats the cubes of `bdd`, separated by `+`.
    pub fn new(ops: O, bdd: &'a O::Bdd) -> Self {
        Self { ops, bdd }
    }
}

impl<'a> FormatConfigSet<'a, OxiddBddBackend> {
    /// Formats the cubes of the OxiDD function `bdd`, with the operations of its manager.
    pub fn from_function(bdd: &'a BDDFunction) -> Self {
        Self::new(bdd.manager_ref(), bdd)
    }
}

impl<O: BddOps> fmt::Display for FormatConfigSet<'_, O> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}",
            CubeIter::new(&self.ops, self.bdd).format_with("+", |cube, fmt| {
                fmt(&format_args!("{}", FormatConfig(&cube.map_err(|_| fmt::Error)?.0)))
            })
        )
    }
}

/// A helper structure to format a configuration for output.
pub struct FormatConfig<'a>(pub &'a [OptBool]);

impl fmt::Display for FormatConfig<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for value in self.0 {
            match value {
                OptBool::True => write!(f, "1")?,
                OptBool::False => write!(f, "0")?,
                OptBool::None => write!(f, "-")?,
            }
        }

        Ok(())
    }
}
