use std::ops::Range;
use std::sync::atomic::Ordering;

use merc_sylvan::Bdd;
use oxidd::LevelNo;
use oxidd::VarNo;

use merc_utilities::MercError;

use crate::SatCount;
use crate::SylvanBackend;

use super::BddBackend;
use super::BddOps;

/// Sylvan orders its BDD variables by number, so a level is the variable at that position.
impl BddOps for SylvanBackend {
    type Bdd = Bdd;

    fn t(&self) -> Bdd {
        self.sylvan.bdd_true()
    }

    fn f(&self) -> Bdd {
        self.sylvan.bdd_false()
    }

    fn var(&self, var: VarNo) -> Result<Bdd, MercError> {
        Ok(self.sylvan.bdd_var(var))
    }

    fn not(&self, f: &Bdd) -> Result<Bdd, MercError> {
        Ok(f.not())
    }

    fn and(&self, a: &Bdd, b: &Bdd) -> Result<Bdd, MercError> {
        Ok(a.and(b))
    }

    fn or(&self, a: &Bdd, b: &Bdd) -> Result<Bdd, MercError> {
        Ok(a.or(b))
    }

    fn equiv(&self, a: &Bdd, b: &Bdd) -> Result<Bdd, MercError> {
        Ok(a.equiv(b))
    }

    fn imp(&self, a: &Bdd, b: &Bdd) -> Result<Bdd, MercError> {
        Ok(a.imp(b))
    }

    fn diff(&self, a: &Bdd, b: &Bdd) -> Result<Bdd, MercError> {
        Ok(a.diff(b))
    }

    fn ite(&self, i: &Bdd, t: &Bdd, e: &Bdd) -> Result<Bdd, MercError> {
        Ok(i.ite(t, e))
    }

    fn exists(&self, f: &Bdd, vars: &Bdd) -> Result<Bdd, MercError> {
        Ok(f.exists(vars))
    }

    fn forall(&self, f: &Bdd, vars: &Bdd) -> Result<Bdd, MercError> {
        Ok(f.forall(vars))
    }

    fn and_exists(&self, a: &Bdd, b: &Bdd, vars: &Bdd) -> Result<Bdd, MercError> {
        Ok(a.and_exists(b, vars))
    }

    fn substitute(&self, f: &Bdd, vars: &[VarNo], replacements: &[Bdd]) -> Result<Bdd, MercError> {
        let substitution: Vec<(VarNo, &Bdd)> = vars.iter().copied().zip(replacements).collect();
        Ok(f.compose(&substitution))
    }

    fn is_false(&self, f: &Bdd) -> bool {
        f.is_false()
    }

    fn is_true(&self, f: &Bdd) -> bool {
        f.is_true()
    }

    fn cofactors(&self, f: &Bdd) -> Option<(LevelNo, Bdd, Bdd)> {
        f.node()
    }

    fn make_node_at(&self, level: LevelNo, high: &Bdd, low: &Bdd) -> Result<Bdd, MercError> {
        Ok(self.sylvan.bdd_make_node(level, high, low))
    }

    fn var_to_level(&self, var: VarNo) -> LevelNo {
        var
    }

    fn level_to_var(&self, level: LevelNo) -> VarNo {
        level
    }

    fn num_vars(&self) -> VarNo {
        self.bdd_vars.load(Ordering::Relaxed)
    }
}

impl BddBackend for SylvanBackend {
    type SatCountCache = ();

    fn sat_count(&self, f: &Bdd, vars: &[VarNo], _cache: &mut ()) -> SatCount {
        let cube = self.var_cube(vars).expect("Sylvan does not report errors");
        let count = f.sat_count(&cube);
        // A double holds every integer up to 2^53 exactly.
        if count < (1u64 << 53) as f64 {
            SatCount::Exact(count as u128)
        } else {
            SatCount::Approximate(count)
        }
    }

    fn add_vars(&self, names: Vec<String>) -> Result<Range<VarNo>, MercError> {
        let count = VarNo::try_from(names.len())?;
        let start = self.bdd_vars.fetch_add(count, Ordering::Relaxed);
        Ok(start..start + count)
    }

    fn with_bdd_ops<R: Send>(&self, f: impl FnOnce(&dyn BddOps<Bdd = Bdd>) -> R + Send) -> R {
        // On a Lace worker every operation is a direct call, see `LddBackend::scope`.
        self.sylvan.enter(|| f(self))
    }
}
