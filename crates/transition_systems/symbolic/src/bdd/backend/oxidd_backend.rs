use std::ops::Range;

use oxidd::BooleanFunction;
use oxidd::BooleanFunctionQuant;
use oxidd::BooleanOperator;
use oxidd::Function;
use oxidd::FunctionSubst;
use oxidd::HasLevel;
use oxidd::LevelNo;
use oxidd::Manager;
use oxidd::ManagerRef;
use oxidd::Node;
use oxidd::Subst;
use oxidd::Substitution;
use oxidd::VarNo;
use oxidd::bdd::BDDFunction;
use oxidd::bdd::BDDManagerRef;
use oxidd_dump::Visualizer;
use oxidd_rules_bdd::simple::BDDTerminal;

use merc_utilities::MercError;

use crate::SatCount;
use crate::SatCountCache;
use crate::approx_satcount;
use crate::collect_children;
use crate::reduce;

use super::BddBackend;
use super::BddOps;

/// The manager of the OxiDD BDDs.
type BddManager<'id> = <BDDFunction as Function>::Manager<'id>;

/// The operations with the manager acquired once, using the `_edge` operations of OxiDD that do not lock the
/// manager again. See [`BddBackend::with_bdd_ops`].
struct OxiddBddOps<'a, 'id: 'a> {
    manager: &'a BddManager<'id>,
}

/// Returns true iff `f` is the given terminal.
fn is_terminal(manager: &BddManager<'_>, f: &BDDFunction, terminal: BDDTerminal) -> bool {
    match manager.get_node(f.as_edge(manager)) {
        Node::Terminal(t) => t == terminal,
        Node::Inner(_) => false,
    }
}

/// Applies the `_edge` operation `op` of OxiDD to the given functions.
macro_rules! edge_op {
    ($ops:expr, $op:path, $($arg:expr),+) => {{
        let m = $ops.manager;
        Ok(BDDFunction::from_edge(m, $op(m, $($arg.as_edge(m)),+)?))
    }};
}

impl BddOps for OxiddBddOps<'_, '_> {
    type Bdd = BDDFunction;

    fn t(&self) -> BDDFunction {
        BDDFunction::t(self.manager)
    }

    fn f(&self) -> BDDFunction {
        BDDFunction::f(self.manager)
    }

    fn var(&self, var: VarNo) -> Result<BDDFunction, MercError> {
        Ok(BDDFunction::var(self.manager, var)?)
    }

    fn not(&self, f: &BDDFunction) -> Result<BDDFunction, MercError> {
        let m = self.manager;
        Ok(BDDFunction::from_edge(m, BDDFunction::not_edge(m, f.as_edge(m))?))
    }

    fn and(&self, a: &BDDFunction, b: &BDDFunction) -> Result<BDDFunction, MercError> {
        edge_op!(self, BDDFunction::and_edge, a, b)
    }

    fn or(&self, a: &BDDFunction, b: &BDDFunction) -> Result<BDDFunction, MercError> {
        edge_op!(self, BDDFunction::or_edge, a, b)
    }

    fn equiv(&self, a: &BDDFunction, b: &BDDFunction) -> Result<BDDFunction, MercError> {
        edge_op!(self, BDDFunction::equiv_edge, a, b)
    }

    fn imp(&self, a: &BDDFunction, b: &BDDFunction) -> Result<BDDFunction, MercError> {
        edge_op!(self, BDDFunction::imp_edge, a, b)
    }

    fn diff(&self, a: &BDDFunction, b: &BDDFunction) -> Result<BDDFunction, MercError> {
        // `b < a` is `¬b ∧ a`.
        edge_op!(self, BDDFunction::imp_strict_edge, b, a)
    }

    fn ite(&self, i: &BDDFunction, t: &BDDFunction, e: &BDDFunction) -> Result<BDDFunction, MercError> {
        let m = self.manager;
        Ok(BDDFunction::from_edge(
            m,
            BDDFunction::ite_edge(m, i.as_edge(m), t.as_edge(m), e.as_edge(m))?,
        ))
    }

    fn exists(&self, f: &BDDFunction, vars: &BDDFunction) -> Result<BDDFunction, MercError> {
        edge_op!(self, BDDFunction::exists_edge, f, vars)
    }

    fn forall(&self, f: &BDDFunction, vars: &BDDFunction) -> Result<BDDFunction, MercError> {
        edge_op!(self, BDDFunction::forall_edge, f, vars)
    }

    fn and_exists(&self, a: &BDDFunction, b: &BDDFunction, vars: &BDDFunction) -> Result<BDDFunction, MercError> {
        let m = self.manager;
        Ok(BDDFunction::from_edge(
            m,
            BDDFunction::apply_exists_edge(m, BooleanOperator::And, a.as_edge(m), b.as_edge(m), vars.as_edge(m))?,
        ))
    }

    fn substitute(
        &self,
        f: &BDDFunction,
        vars: &[VarNo],
        replacements: &[BDDFunction],
    ) -> Result<BDDFunction, MercError> {
        let m = self.manager;
        let substitution = Subst::new(vars, replacements);
        Ok(BDDFunction::from_edge(
            m,
            BDDFunction::substitute_edge(
                m,
                f.as_edge(m),
                (&substitution).map(|(var, replacement)| (var, replacement.as_edge(m))),
            )?,
        ))
    }

    fn is_false(&self, f: &BDDFunction) -> bool {
        is_terminal(self.manager, f, BDDTerminal::False)
    }

    fn is_true(&self, f: &BDDFunction) -> bool {
        is_terminal(self.manager, f, BDDTerminal::True)
    }

    fn cofactors(&self, f: &BDDFunction) -> Option<(LevelNo, BDDFunction, BDDFunction)> {
        let m = self.manager;
        match m.get_node(f.as_edge(m)) {
            Node::Terminal(_) => None,
            Node::Inner(node) => {
                let (high, low) = collect_children(node);
                Some((
                    node.level(),
                    BDDFunction::from_edge_ref(m, high),
                    BDDFunction::from_edge_ref(m, low),
                ))
            }
        }
    }

    fn make_node_at(&self, level: LevelNo, high: &BDDFunction, low: &BDDFunction) -> Result<BDDFunction, MercError> {
        let m = self.manager;
        Ok(BDDFunction::from_edge(
            m,
            reduce(m, level, m.clone_edge(high.as_edge(m)), m.clone_edge(low.as_edge(m)))?,
        ))
    }

    fn var_to_level(&self, var: VarNo) -> LevelNo {
        self.manager.var_to_level(var)
    }

    fn level_to_var(&self, level: LevelNo) -> VarNo {
        self.manager.level_to_var(level)
    }

    fn num_vars(&self) -> VarNo {
        self.manager.num_vars()
    }
}

/// Runs `f` on the operations of `backend`, acquiring the manager for this one call.
fn with_ops<R>(backend: &BDDManagerRef, f: impl FnOnce(&OxiddBddOps<'_, '_>) -> R) -> R {
    backend.with_manager_shared(|manager| f(&OxiddBddOps { manager }))
}

/// The backend itself: every operation acquires the manager, which is what code that does not apply many
/// operations wants. Algorithms use [`BddBackend::with_bdd_ops`].
impl BddOps for BDDManagerRef {
    type Bdd = BDDFunction;

    fn t(&self) -> BDDFunction {
        with_ops(self, |ops| ops.t())
    }

    fn f(&self) -> BDDFunction {
        with_ops(self, |ops| ops.f())
    }

    fn var(&self, var: VarNo) -> Result<BDDFunction, MercError> {
        with_ops(self, |ops| ops.var(var))
    }

    fn not(&self, f: &BDDFunction) -> Result<BDDFunction, MercError> {
        with_ops(self, |ops| ops.not(f))
    }

    fn and(&self, a: &BDDFunction, b: &BDDFunction) -> Result<BDDFunction, MercError> {
        with_ops(self, |ops| ops.and(a, b))
    }

    fn or(&self, a: &BDDFunction, b: &BDDFunction) -> Result<BDDFunction, MercError> {
        with_ops(self, |ops| ops.or(a, b))
    }

    fn equiv(&self, a: &BDDFunction, b: &BDDFunction) -> Result<BDDFunction, MercError> {
        with_ops(self, |ops| ops.equiv(a, b))
    }

    fn imp(&self, a: &BDDFunction, b: &BDDFunction) -> Result<BDDFunction, MercError> {
        with_ops(self, |ops| ops.imp(a, b))
    }

    fn diff(&self, a: &BDDFunction, b: &BDDFunction) -> Result<BDDFunction, MercError> {
        with_ops(self, |ops| ops.diff(a, b))
    }

    fn ite(&self, i: &BDDFunction, t: &BDDFunction, e: &BDDFunction) -> Result<BDDFunction, MercError> {
        with_ops(self, |ops| ops.ite(i, t, e))
    }

    fn exists(&self, f: &BDDFunction, vars: &BDDFunction) -> Result<BDDFunction, MercError> {
        with_ops(self, |ops| ops.exists(f, vars))
    }

    fn forall(&self, f: &BDDFunction, vars: &BDDFunction) -> Result<BDDFunction, MercError> {
        with_ops(self, |ops| ops.forall(f, vars))
    }

    fn and_exists(&self, a: &BDDFunction, b: &BDDFunction, vars: &BDDFunction) -> Result<BDDFunction, MercError> {
        with_ops(self, |ops| ops.and_exists(a, b, vars))
    }

    fn substitute(
        &self,
        f: &BDDFunction,
        vars: &[VarNo],
        replacements: &[BDDFunction],
    ) -> Result<BDDFunction, MercError> {
        with_ops(self, |ops| ops.substitute(f, vars, replacements))
    }

    fn restrict(&self, f: &BDDFunction, cube: &BDDFunction) -> Result<BDDFunction, MercError> {
        Ok(f.restrict(cube)?)
    }

    fn is_false(&self, f: &BDDFunction) -> bool {
        with_ops(self, |ops| ops.is_false(f))
    }

    fn is_true(&self, f: &BDDFunction) -> bool {
        with_ops(self, |ops| ops.is_true(f))
    }

    fn cofactors(&self, f: &BDDFunction) -> Option<(LevelNo, BDDFunction, BDDFunction)> {
        with_ops(self, |ops| ops.cofactors(f))
    }

    fn make_node_at(&self, level: LevelNo, high: &BDDFunction, low: &BDDFunction) -> Result<BDDFunction, MercError> {
        with_ops(self, |ops| ops.make_node_at(level, high, low))
    }

    fn var_to_level(&self, var: VarNo) -> LevelNo {
        with_ops(self, |ops| ops.var_to_level(var))
    }

    fn level_to_var(&self, level: LevelNo) -> VarNo {
        with_ops(self, |ops| ops.level_to_var(level))
    }

    fn num_vars(&self) -> VarNo {
        with_ops(self, |ops| ops.num_vars())
    }

    fn pick_cube(&self, f: &BDDFunction) -> Option<Vec<oxidd::util::OptBool>> {
        f.pick_cube(|_, _, _| true)
    }
}

impl BddBackend for BDDManagerRef {
    type SatCountCache = SatCountCache;

    fn sat_count(&self, f: &BDDFunction, vars: &[VarNo], cache: &mut SatCountCache) -> SatCount {
        approx_satcount(f, vars.len() as VarNo, cache)
    }

    fn add_vars(&self, names: Vec<String>) -> Result<Range<VarNo>, MercError> {
        self.with_manager_exclusive(|manager| manager.add_named_vars(names))
            .map_err(|error| format!("failed to create the variables: {error}").into())
    }

    fn set_var_order(&self, order: &[VarNo]) -> Result<(), MercError> {
        self.with_manager_exclusive(|manager| oxidd_reorder::set_var_order(manager, order));
        Ok(())
    }

    fn with_bdd_ops<R: Send>(&self, f: impl FnOnce(&dyn BddOps<Bdd = BDDFunction>) -> R + Send) -> R {
        self.with_manager_shared(|manager| f(&OxiddBddOps { manager }))
    }

    fn visualize(&self, name: &str, functions: &[&BDDFunction]) -> Result<(), MercError> {
        self.with_manager_shared(|manager| Visualizer::new().add(name, manager, functions.iter().copied()).serve())?;
        Ok(())
    }
}
