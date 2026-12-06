//! A backend independent interface to binary decision diagrams (BDDs), the counterpart of the
//! [LDD backend](crate::LddBackend).
//!
//! The BDD algorithms of this crate are written against [`BddBackend`], which is implemented by
//!
//! - [`OxiddBddBackend`], always available, and
//! - [`SylvanBackend`](crate::SylvanBackend), with the `sylvan` feature, which also implements the
//!   LDD backend: both share the one Sylvan instance of the process.
//!
//! The design follows the LDD backend: the backend is a cheap, cloneable handle, a function is the
//! associated [`BddOps::Bdd`] type, an owned and reference counted handle, and algorithms that apply many
//! operations run inside [`BddBackend::with_bdd_ops`] on the `&dyn BddOps` they are given.
//!
//! # Levels and variables
//!
//! A node resides at a *level*, its position in the variable order, and is labelled by a *variable*.
//! Algorithms that traverse nodes, see [`BddOps::cofactors`] and [`BddOps::make_node_at`], work on levels
//! and translate variables with [`BddOps::var_to_level`]. Sylvan orders its variables by number, so there
//! the two coincide; OxiDD can change the order, see [`BddBackend::set_var_order`].
//!
//! The methods of [`BddOps`] and [`BddBackend`] that would clash with an LDD method of the same name on
//! [`SylvanBackend`](crate::SylvanBackend) have distinct names.

use std::hash::Hash;
use std::ops::Range;

use oxidd::LevelNo;
use oxidd::VarNo;
use oxidd::util::OptBool;

use merc_utilities::MercError;

use crate::SatCount;

mod oxidd_backend;
#[cfg(feature = "sylvan")]
mod sylvan_backend;

#[cfg(test)]
mod tests;

/// The OxiDD backend is its manager handle, so existing code that passes a `&BDDManagerRef` is a backend user.
pub type OxiddBddBackend = oxidd::bdd::BDDManagerRef;

/// The type of the BDDs of the backend `B`.
pub type BddOf<B> = <B as BddOps>::Bdd;

/// The operations on BDDs that the symbolic algorithms use, see the [module documentation](self).
///
/// Implemented by the backend itself, where every operation acquires what it needs, and by the context
/// that [`BddBackend::with_bdd_ops`] provides, where that was done once.
pub trait BddOps: Sync {
    /// A Boolean function: an owned, reference counted handle.
    type Bdd: Clone + Eq + Hash + Send + Sync;

    /// Returns the constant `true`.
    fn t(&self) -> Self::Bdd;

    /// Returns the constant `false`.
    fn f(&self) -> Self::Bdd;

    /// Returns the function that is true iff `var` is.
    fn var(&self, var: VarNo) -> Result<Self::Bdd, MercError>;

    /// Returns `¬f`.
    fn not(&self, f: &Self::Bdd) -> Result<Self::Bdd, MercError>;

    /// Returns `a ∧ b`.
    fn and(&self, a: &Self::Bdd, b: &Self::Bdd) -> Result<Self::Bdd, MercError>;

    /// Returns `a ∨ b`.
    fn or(&self, a: &Self::Bdd, b: &Self::Bdd) -> Result<Self::Bdd, MercError>;

    /// Returns `a ⟺ b`.
    fn equiv(&self, a: &Self::Bdd, b: &Self::Bdd) -> Result<Self::Bdd, MercError>;

    /// Returns `a ⟹ b`.
    fn imp(&self, a: &Self::Bdd, b: &Self::Bdd) -> Result<Self::Bdd, MercError>;

    /// Returns `a ∧ ¬b`.
    fn diff(&self, a: &Self::Bdd, b: &Self::Bdd) -> Result<Self::Bdd, MercError>;

    /// Returns `if i then t else e`.
    fn ite(&self, i: &Self::Bdd, t: &Self::Bdd, e: &Self::Bdd) -> Result<Self::Bdd, MercError>;

    /// Returns `∃ vars. f`, where `vars` is the conjunction of the quantified variables.
    fn exists(&self, f: &Self::Bdd, vars: &Self::Bdd) -> Result<Self::Bdd, MercError>;

    /// Returns `∀ vars. f`, where `vars` is the conjunction of the quantified variables.
    fn forall(&self, f: &Self::Bdd, vars: &Self::Bdd) -> Result<Self::Bdd, MercError>;

    /// Returns `∃ vars. a ∧ b`, where `vars` is the conjunction of the quantified variables.
    fn and_exists(&self, a: &Self::Bdd, b: &Self::Bdd, vars: &Self::Bdd) -> Result<Self::Bdd, MercError>;

    /// Returns `f[vars[i] ↦ replacements[i]]`, substituted simultaneously.
    fn substitute(&self, f: &Self::Bdd, vars: &[VarNo], replacements: &[Self::Bdd]) -> Result<Self::Bdd, MercError>;

    /// Returns true iff `f` is the constant `false`.
    fn is_false(&self, f: &Self::Bdd) -> bool;

    /// Returns true iff `f` is the constant `true`.
    fn is_true(&self, f: &Self::Bdd) -> bool;

    /// Returns the level of the root of `f` and its cofactors `(high, low)` for that level, or `None` for a
    /// constant.
    fn cofactors(&self, f: &Self::Bdd) -> Option<(LevelNo, Self::Bdd, Self::Bdd)>;

    /// Returns the function `if x then high else low`, where `x` is the variable at `level`, applying the
    /// reduction rule. The roots of `high` and `low` must be below `level`.
    fn make_node_at(&self, level: LevelNo, high: &Self::Bdd, low: &Self::Bdd) -> Result<Self::Bdd, MercError>;

    /// Returns the level of `var` in the current variable order.
    fn var_to_level(&self, var: VarNo) -> LevelNo;

    /// Returns the variable at `level` in the current variable order.
    fn level_to_var(&self, level: LevelNo) -> VarNo;

    /// Returns the number of variables.
    fn num_vars(&self) -> VarNo;

    /// Returns `f` restricted to the assignment of the cube `cube`, a conjunction of literals: the cofactor
    /// of `f` for that assignment, which no longer depends on the variables of the cube.
    fn restrict(&self, f: &Self::Bdd, cube: &Self::Bdd) -> Result<Self::Bdd, MercError> {
        // The variables of a cube are the levels on its only path to `true`.
        let mut vars = self.t();
        let mut current = cube.clone();
        while let Some((level, high, low)) = self.cofactors(&current) {
            vars = self.and(&vars, &self.var(self.level_to_var(level))?)?;
            current = if self.is_false(&high) { low } else { high };
        }
        self.and_exists(f, cube, &vars)
    }

    /// Returns the conjunction of `vars`, the form in which quantification takes its variables.
    fn var_cube(&self, vars: &[VarNo]) -> Result<Self::Bdd, MercError> {
        let mut result = self.t();
        for &var in vars {
            result = self.and(&result, &self.var(var)?)?;
        }
        Ok(result)
    }

    /// Returns the cube that assigns `bits[i]` to `variables[i]`, skipping the don't cares.
    fn cube(&self, variables: &[VarNo], bits: &[OptBool]) -> Result<Self::Bdd, MercError> {
        let mut result = self.t();
        for (&var, bit) in variables.iter().zip(bits) {
            let literal = match bit {
                OptBool::True => self.var(var)?,
                OptBool::False => self.not(&self.var(var)?)?,
                OptBool::None => continue,
            };
            result = self.and(&result, &literal)?;
        }
        Ok(result)
    }

    /// Returns one satisfying assignment of `f` with don't cares, indexed by variable over all variables,
    /// or `None` when `f` is `false`. Prefers the `high` branch, as OxiDD's `pick_cube` with a choice that
    /// always picks it.
    fn pick_cube(&self, f: &Self::Bdd) -> Option<Vec<OptBool>> {
        if self.is_false(f) {
            return None;
        }

        let mut result = vec![OptBool::None; self.num_vars() as usize];
        let mut current = f.clone();
        while let Some((level, high, low)) = self.cofactors(&current) {
            let var = self.level_to_var(level) as usize;
            if self.is_false(&high) {
                result[var] = OptBool::False;
                current = low;
            } else {
                result[var] = OptBool::True;
                current = high;
            }
        }
        Some(result)
    }
}

/// A reference to operations is operations, so that types such as [`CubeIter`](crate::CubeIter), which own their
/// operations, can borrow them instead.
impl<T: BddOps + ?Sized> BddOps for &T {
    type Bdd = T::Bdd;

    fn t(&self) -> Self::Bdd {
        (**self).t()
    }

    fn f(&self) -> Self::Bdd {
        (**self).f()
    }

    fn var(&self, var: VarNo) -> Result<Self::Bdd, MercError> {
        (**self).var(var)
    }

    fn not(&self, f: &Self::Bdd) -> Result<Self::Bdd, MercError> {
        (**self).not(f)
    }

    fn and(&self, a: &Self::Bdd, b: &Self::Bdd) -> Result<Self::Bdd, MercError> {
        (**self).and(a, b)
    }

    fn or(&self, a: &Self::Bdd, b: &Self::Bdd) -> Result<Self::Bdd, MercError> {
        (**self).or(a, b)
    }

    fn equiv(&self, a: &Self::Bdd, b: &Self::Bdd) -> Result<Self::Bdd, MercError> {
        (**self).equiv(a, b)
    }

    fn imp(&self, a: &Self::Bdd, b: &Self::Bdd) -> Result<Self::Bdd, MercError> {
        (**self).imp(a, b)
    }

    fn diff(&self, a: &Self::Bdd, b: &Self::Bdd) -> Result<Self::Bdd, MercError> {
        (**self).diff(a, b)
    }

    fn ite(&self, i: &Self::Bdd, t: &Self::Bdd, e: &Self::Bdd) -> Result<Self::Bdd, MercError> {
        (**self).ite(i, t, e)
    }

    fn exists(&self, f: &Self::Bdd, vars: &Self::Bdd) -> Result<Self::Bdd, MercError> {
        (**self).exists(f, vars)
    }

    fn forall(&self, f: &Self::Bdd, vars: &Self::Bdd) -> Result<Self::Bdd, MercError> {
        (**self).forall(f, vars)
    }

    fn and_exists(&self, a: &Self::Bdd, b: &Self::Bdd, vars: &Self::Bdd) -> Result<Self::Bdd, MercError> {
        (**self).and_exists(a, b, vars)
    }

    fn substitute(&self, f: &Self::Bdd, vars: &[VarNo], replacements: &[Self::Bdd]) -> Result<Self::Bdd, MercError> {
        (**self).substitute(f, vars, replacements)
    }

    fn is_false(&self, f: &Self::Bdd) -> bool {
        (**self).is_false(f)
    }

    fn is_true(&self, f: &Self::Bdd) -> bool {
        (**self).is_true(f)
    }

    fn cofactors(&self, f: &Self::Bdd) -> Option<(LevelNo, Self::Bdd, Self::Bdd)> {
        (**self).cofactors(f)
    }

    fn make_node_at(&self, level: LevelNo, high: &Self::Bdd, low: &Self::Bdd) -> Result<Self::Bdd, MercError> {
        (**self).make_node_at(level, high, low)
    }

    fn var_to_level(&self, var: VarNo) -> LevelNo {
        (**self).var_to_level(var)
    }

    fn level_to_var(&self, level: LevelNo) -> VarNo {
        (**self).level_to_var(level)
    }

    fn num_vars(&self) -> VarNo {
        (**self).num_vars()
    }

    fn restrict(&self, f: &Self::Bdd, cube: &Self::Bdd) -> Result<Self::Bdd, MercError> {
        (**self).restrict(f, cube)
    }

    fn var_cube(&self, vars: &[VarNo]) -> Result<Self::Bdd, MercError> {
        (**self).var_cube(vars)
    }

    fn cube(&self, variables: &[VarNo], bits: &[OptBool]) -> Result<Self::Bdd, MercError> {
        (**self).cube(variables, bits)
    }

    fn pick_cube(&self, f: &Self::Bdd) -> Option<Vec<OptBool>> {
        (**self).pick_cube(f)
    }
}

/// A BDD implementation, see the [module documentation](self).
pub trait BddBackend: BddOps + Clone + Send {
    /// Remembers the counts of nodes between calls of [`BddBackend::sat_count`].
    type SatCountCache: Default + Send;

    /// Returns the number of satisfying assignments of `f` over `vars`, which must contain its support.
    fn sat_count(&self, f: &Self::Bdd, vars: &[VarNo], cache: &mut Self::SatCountCache) -> SatCount;

    /// Adds a variable for every name, after all existing variables, and returns their numbers. The names are
    /// only used for visualisation.
    fn add_vars(&self, names: Vec<String>) -> Result<Range<VarNo>, MercError>;

    /// Changes the variable order to `order`, a permutation of the variables listed from the top level.
    fn set_var_order(&self, _order: &[VarNo]) -> Result<(), MercError> {
        Err("this BDD backend cannot change the variable order".into())
    }

    /// Runs `f` with the operations of this backend, acquiring what they need once instead of for every
    /// operation. The default passes the backend itself.
    ///
    /// Do not add variables or change their order inside `f`.
    fn with_bdd_ops<R: Send>(&self, f: impl FnOnce(&dyn BddOps<Bdd = Self::Bdd>) -> R + Send) -> R {
        f(self)
    }

    /// Shows the given functions in a visualisation tool, which only OxiDD supports.
    fn visualize(&self, _name: &str, _functions: &[&Self::Bdd]) -> Result<(), MercError> {
        Err("this BDD backend cannot visualise its functions".into())
    }
}
