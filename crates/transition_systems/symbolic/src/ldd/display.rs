use std::cell::RefCell;
use std::fmt;

use itertools::Itertools;
use rustc_hash::FxHashMap;
use rustc_hash::FxHashSet;
use streaming_iterator::StreamingIterator;

use crate::Data;
use crate::LddOps;
use crate::iter;
use crate::iter_right;

/// Helper struct for displaying LDDs in DOT format.
pub struct LddDot<'a, O: LddOps + ?Sized> {
    ops: &'a O,
    ldd: &'a O::Ldd,
}

impl<'a, O: LddOps + ?Sized> LddDot<'a, O> {
    pub fn new(ops: &'a O, ldd: &'a O::Ldd) -> Self {
        LddDot { ops, ldd }
    }
}

impl<O: LddOps + ?Sized> fmt::Display for LddDot<'_, O> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            r#"
    digraph "DD" {{
    graph [dpi = 300];
    center = true;
    edge [dir = forward];

    "#
        )?;

        // We don't show these nodes in the output since every right most node is 'false' and every bottom node is 'true'.
        // or in our terms empty_set and empty_vector. However, if the LDD itself is 'false' or 'true' we just show the single
        // node for clarity.
        if self.ops.node(self.ldd).is_none() {
            if self.ops.is_empty(self.ldd) {
                writeln!(f, "0 [shape=record, label=\"False\"];")?;
            } else {
                writeln!(f, "1 [shape=record, label=\"True\"];")?;
            }
        } else {
            // Every node is printed once; the terminals have the identifiers 0 and 1.
            let printer = NodePrinter {
                ops: self.ops,
                ids: RefCell::new(FxHashMap::default()),
                printed: RefCell::new(FxHashSet::default()),
            };
            printer.print_node(f, self.ldd)?;
        }

        writeln!(f, "}}")
    }
}

/// Helper struct for displaying LDDs.
pub struct LddDisplay<'a, O: LddOps + ?Sized> {
    ops: &'a O,
    ldd: &'a O::Ldd,
}

impl<'a, O: LddOps + ?Sized> LddDisplay<'a, O> {
    pub fn new(ops: &'a O, ldd: &'a O::Ldd) -> Self {
        LddDisplay { ops, ldd }
    }
}

impl<O: LddOps + ?Sized> fmt::Display for LddDisplay<'_, O> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "{{")?;

        let mut iter = iter(self.ops, self.ldd);
        while let Some(vector) = iter.next() {
            writeln!(f, "\t[{}]", vector.iter().format(" "))?;
        }
        write!(f, "}}")
    }
}

/// Prints the inner nodes of an LDD, numbering them from 2 in the order in which they are first seen.
struct NodePrinter<'a, O: LddOps + ?Sized> {
    ops: &'a O,
    ids: RefCell<FxHashMap<O::Ldd, usize>>,
    printed: RefCell<FxHashSet<O::Ldd>>,
}

impl<O: LddOps + ?Sized> NodePrinter<'_, O> {
    /// Returns the identifier of `ldd`.
    fn id(&self, ldd: &O::Ldd) -> usize {
        let mut ids = self.ids.borrow_mut();
        let next = ids.len() + 2;
        *ids.entry(ldd.clone()).or_insert(next)
    }

    fn print_node(&self, f: &mut fmt::Formatter<'_>, ldd: &O::Ldd) -> fmt::Result {
        if self.ops.node(ldd).is_none() || !self.printed.borrow_mut().insert(ldd.clone()) {
            return Ok(());
        }
        let id = self.id(ldd);

        // Print the node values
        write!(f, "{id} [shape=record, label=\"")?;
        write!(
            f,
            "{}",
            iter_right(self.ops, ldd)
                .map(|Data(value, _, _)| format!("<{value}> {value}"))
                .format("|")
        )?;
        writeln!(f, "\"];")?;

        // Print the edges, and then the nodes below.
        for Data(value, down, _) in iter_right(self.ops, ldd) {
            if let Some((down_value, _, _)) = self.ops.node(&down) {
                writeln!(f, "{id}:{value} -> {}:{down_value};", self.id(&down))?;
            }
        }
        for Data(_, down, _) in iter_right(self.ops, ldd) {
            self.print_node(f, &down)?;
        }

        Ok(())
    }
}
