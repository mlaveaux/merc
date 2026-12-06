//! A safe interface around the LDD and BDD operations of Sylvan, see the README.
//!
//! This is the only crate in the workspace that talks to `sylvan-sys` and it contains the `unsafe`
//! code that is required for that. The invariants are:
//!
//! - Sylvan and Lace run while a [`Sylvan`] handle exists. They are stopped when the last handle is
//!   dropped, but only when no [`Ldd`] or [`Bdd`] is alive, which the reference tables tell us
//!   (`lddmc_count_refs` and `mtbdd_count_refs`); otherwise they keep running, so every [`Ldd`] stays valid. A later
//!   [`Sylvan::initialise`] starts them again. While they run, a second configuration is ignored.
//! - Every Sylvan operation is called through [`run`], which executes it on a Lace worker. Threads
//!   submit one at a time, because Lace crashes when several external threads submit concurrently.
//! - An [`Ldd`] or [`Bdd`] holds a reference in Sylvan's reference table (`lddmc_ref`, `mtbdd_ref`), taken inside the same
//!   Lace task that computed it. Garbage collection only starts at a safe point inside a Sylvan
//!   operation, so the freshly computed node cannot be collected before it is referenced.

use std::ffi::c_void;
use std::panic::AssertUnwindSafe;
use std::panic::catch_unwind;
use std::panic::resume_unwind;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::Weak;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

use sylvan_sys as ffi;

mod bdd;

pub use bdd::Bdd;
pub use bdd::Var;

/// The value type of a single position of an LDD vector.
pub type Value = u32;

/// The empty set and the set containing only the empty vector, `lddmc_false` and `lddmc_true` in C.
const LDD_FALSE: ffi::MDD = 0;
const LDD_TRUE: ffi::MDD = 1;

/// The meta value that ends a projection and quantifies the remaining positions.
const PROJECT_END: Value = u32::MAX - 1;

/// Settings for [`Sylvan::initialise`].
#[derive(Clone, Debug)]
pub struct SylvanConfig {
    /// The number of Lace workers, or zero to use one per available core.
    pub workers: u32,
    /// The maximum amount of memory in bytes that the node table and operation cache may use.
    pub memory_cap: usize,
    /// The ratio between the sizes of the node table and the operation cache, see `sylvan_set_limits`.
    pub table_ratio: i32,
    /// The initial size of the tables relative to the maximum, as a power of two, see `sylvan_set_limits`.
    pub initial_ratio: i32,
}

impl Default for SylvanConfig {
    fn default() -> Self {
        Self {
            workers: 0,
            memory_cap: 1 << 30,
            table_ratio: 1,
            initial_ratio: 5,
        }
    }
}

/// The state of the Sylvan instance. Sylvan is only started and stopped while this lock is held.
static STATE: Mutex<State> = Mutex::new(State {
    handles: Weak::new(),
    config: None,
});

/// Whether Lace and Sylvan are running. Only changes while both [`STATE`] and [`SUBMIT`] are held, and
/// [`run_value`] checks it before it submits a task.
static RUNNING: AtomicBool = AtomicBool::new(false);

struct State {
    /// The instance that the [`Sylvan`] handles share, when there are any.
    handles: Weak<Instance>,
    /// The configuration that Sylvan was started with, while it runs.
    config: Option<SylvanConfig>,
}

/// Shared by all [`Sylvan`] handles; dropping the last one tries to stop Sylvan.
#[derive(Debug)]
struct Instance {
    config: SylvanConfig,
}

impl Drop for Instance {
    fn drop(&mut self) {
        stop_if_unused();
    }
}

/// Stops Sylvan and Lace, and joins the Lace workers, unless a handle or an [`Ldd`] is still alive.
fn stop_if_unused() {
    let mut state = STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if state.handles.strong_count() > 0 || !RUNNING.load(Ordering::Acquire) {
        // A new handle was created in the meantime, or Sylvan was already stopped.
        return;
    }

    // SAFETY: Only reads a thread local of Lace.
    if unsafe { ffi::lace_is_worker() } != 0 {
        // A worker cannot join itself. Sylvan keeps running, and the next handle reuses it.
        log::warn!("the last Sylvan handle was dropped on a Lace worker, so Sylvan keeps running");
        return;
    }

    // Every operation from outside the workers holds this lock, and operations on the workers only
    // run inside those, so no operation is in progress or can start while it is held.
    let _submit = SUBMIT.lock().unwrap_or_else(|poisoned| poisoned.into_inner());

    // SAFETY: Reading the reference table is allowed from any thread.
    let references = unsafe { ffi::lddmc_count_refs() + ffi::mtbdd_count_refs() };
    if references > 0 {
        // Without operations, an existing `Ldd` is the only way to obtain another one.
        log::warn!("{references} Sylvan set(s) outlive the last Sylvan handle, so Sylvan keeps running");
        return;
    }

    // SAFETY: Sylvan is running, nothing refers to its nodes and no operation can start, see above.
    unsafe {
        ffi::sylvan_quit();
        ffi::lace_stop();
    }
    RUNNING.store(false, Ordering::Release);
    state.config = None;
}

/// Lace only supports one external thread that submits work at a time (several crash it), so
/// threads take turns. The parallelism of an operation is in the workers, not in the callers.
static SUBMIT: Mutex<()> = Mutex::new(());

/// A handle to the running Sylvan instance, which is required to create an [`Ldd`].
///
/// Sylvan keeps its state in global variables, so all handles in a process share one instance. It is
/// started by the first handle and stopped, joining the Lace worker threads, when the last handle is
/// dropped and no [`Ldd`] is alive anymore. Stopping matters for libraries that hand the thread-local
/// state of an exiting thread over to the main thread, such as the term pool of mCRL2.
#[derive(Clone, Debug)]
pub struct Sylvan {
    instance: Arc<Instance>,
}

impl Sylvan {
    /// Returns a handle to Sylvan, and starts Lace and Sylvan with `config` if they are not running.
    ///
    /// When Sylvan is already running `config` is ignored. Use [`Sylvan::config`] to inspect the
    /// configuration that is in effect.
    pub fn initialise(config: &SylvanConfig) -> Sylvan {
        let mut state = STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(instance) = state.handles.upgrade() {
            return Sylvan { instance };
        }

        if !RUNNING.load(Ordering::Acquire) {
            let _submit = SUBMIT.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            // SAFETY: Sylvan is not running, and `STATE` ensures that only this thread starts it, in the
            // order that Sylvan requires.
            unsafe {
                ffi::lace_start(config.workers, 0);
                ffi::sylvan_set_limits(config.memory_cap, config.table_ratio, config.initial_ratio);
                ffi::sylvan_init_package();
                ffi::sylvan_init_ldd();
                ffi::sylvan_init_mtbdd();
            }
            RUNNING.store(true, Ordering::Release);
            state.config = Some(config.clone());
        }

        // Sylvan may still run because an earlier stop was skipped; then its configuration applies.
        let instance = Arc::new(Instance {
            config: state.config.clone().expect("Sylvan is running"),
        });
        state.handles = Arc::downgrade(&instance);
        Sylvan { instance }
    }

    /// Returns the number of Lace workers that are running.
    pub fn workers(&self) -> usize {
        // SAFETY: Only reads the number of workers that Lace has started.
        unsafe { ffi::lace_workers() as usize }
    }

    /// Returns the configuration that was used to start Sylvan.
    pub fn config(&self) -> &SylvanConfig {
        &self.instance.config
    }

    /// Runs `f` on a Lace worker. Every operation inside `f` is then a direct call, whereas an
    /// operation from another thread is submitted as a task of its own, behind a lock that all
    /// outside threads share. Algorithms that apply many operations should therefore run inside
    /// one call of `enter`.
    ///
    /// `f` runs on another thread, and a panic in it is propagated to the caller.
    pub fn enter<R: Send>(&self, f: impl FnOnce() -> R + Send) -> R {
        run_value(f)
    }

    /// Calls `f(i)` for every `i` in `0..count`, in parallel on the Lace workers.
    ///
    /// The range is split in halves with Lace `SPAWN`/`SYNC`, like `parallel_groups` of mCRL2. A panic
    /// in `f` is propagated after all calls have finished.
    pub fn parallel_for(&self, count: usize, f: &(dyn Fn(usize) + Sync)) {
        struct Context<'a> {
            f: &'a (dyn Fn(usize) + Sync),
            panic: Mutex<Option<Box<dyn std::any::Any + Send>>>,
        }

        unsafe extern "C" fn callback(context: *mut c_void, index: usize) {
            // SAFETY: `context` points to the `Context` that `parallel_for` keeps alive.
            let context = unsafe { &*(context as *const Context) };
            if let Err(payload) = catch_unwind(AssertUnwindSafe(|| (context.f)(index))) {
                context.panic.lock().unwrap().get_or_insert(payload);
            }
        }

        let context = Context {
            f,
            panic: Mutex::new(None),
        };
        let pointer = &context as *const Context as usize;
        // SAFETY: `run_value` makes this a call on a Lace worker, which is what the task requires.
        run_value(|| unsafe { ffi::sylvan_sys_parallel_for(Some(callback), pointer as *mut c_void, count) });
        if let Some(payload) = context.panic.into_inner().unwrap() {
            resume_unwind(payload);
        }
    }

    /// Runs `f` once on every Lace worker, for example to drop values that belong to a worker thread. A panic in
    /// `f` is propagated after all workers have run it.
    pub fn on_each_worker(&self, f: &(dyn Fn() + Sync)) {
        struct Context<'a> {
            f: &'a (dyn Fn() + Sync),
            panic: Mutex<Option<Box<dyn std::any::Any + Send>>>,
        }

        unsafe extern "C" fn callback(context: *mut c_void) {
            // SAFETY: `context` points to the `Context` that `on_each_worker` keeps alive.
            let context = unsafe { &*(context as *const Context) };
            if let Err(payload) = catch_unwind(AssertUnwindSafe(|| (context.f)())) {
                context.panic.lock().unwrap().get_or_insert(payload);
            }
        }

        let context = Context {
            f,
            panic: Mutex::new(None),
        };
        let pointer = &context as *const Context as usize;
        // SAFETY: TOGETHER returns once every worker has run the callback, so `context` outlives it.
        run_value(|| unsafe { ffi::sylvan_sys_on_each_worker(Some(callback), pointer as *mut c_void) });
        if let Some(payload) = context.panic.into_inner().unwrap() {
            resume_unwind(payload);
        }
    }

    /// Returns the union of `f(i)` for `i` in `0..count`, computed with a parallel tree of unions
    /// on the Lace workers (empty for `count == 0`). A panic in `f` is propagated.
    pub fn parallel_union(&self, count: usize, f: &(dyn Fn(usize) -> Ldd + Sync)) -> Ldd {
        struct Context<'a> {
            f: &'a (dyn Fn(usize) -> Ldd + Sync),
            panic: Mutex<Option<Box<dyn std::any::Any + Send>>>,
        }

        unsafe extern "C" fn callback(context: *mut c_void, index: usize) -> ffi::MDD {
            // SAFETY: `context` points to the `Context` that `parallel_union` keeps alive.
            let context = unsafe { &*(context as *const Context) };
            match catch_unwind(AssertUnwindSafe(|| (context.f)(index))) {
                // Hand the reference of the `Ldd` over to the task.
                Ok(ldd) => std::mem::ManuallyDrop::new(ldd).id,
                Err(payload) => {
                    context.panic.lock().unwrap().get_or_insert(payload);
                    LDD_FALSE
                }
            }
        }

        let context = Context {
            f,
            panic: Mutex::new(None),
        };
        let pointer = &context as *const Context as usize;
        // SAFETY: As in `parallel_for`; the result is protected immediately by `Ldd::new`.
        let result = run(|| unsafe { ffi::sylvan_sys_parallel_union(Some(callback), pointer as *mut c_void, count) });
        if let Some(payload) = context.panic.into_inner().unwrap() {
            resume_unwind(payload);
        }
        result
    }

    /// The empty set `∅`, which contains no vectors.
    pub fn empty_set(&self) -> Ldd {
        Ldd::new(LDD_FALSE)
    }

    /// The set `{ ⟨⟩ }` that contains only the empty vector.
    pub fn empty_vector(&self) -> Ldd {
        Ldd::new(LDD_TRUE)
    }

    /// Returns the set with the node `(value, down, right)` as its root: the vectors `value · d` for
    /// every `d` in `down`, and the vectors of `right`. When `down` is empty this is `right`.
    ///
    /// # Panics
    ///
    /// Panics when `right` is the empty vector, or when the value of its root is not larger than `value`.
    pub fn make_node(&self, value: Value, down: &Ldd, right: &Ldd) -> Ldd {
        assert!(
            right.id != LDD_TRUE,
            "the right sibling of a node cannot be the empty vector"
        );
        if let Some((right_value, _, _)) = right.node() {
            assert!(
                value < right_value,
                "the right sibling must start with a larger value than {value}, but starts with {right_value}"
            );
        }
        // SAFETY: Both children are protected by `down` and `right`, and the checks above are the
        // preconditions of `lddmc_makenode`.
        run(|| unsafe { ffi::lddmc_makenode(value, down.id, right.id) })
    }

    /// Returns the set `{ vector }`.
    pub fn singleton(&self, vector: &[Value]) -> Ldd {
        let mut values = vector.to_vec();
        // SAFETY: `values` is a valid buffer of `values.len()` elements for the duration of the call.
        run(|| unsafe { ffi::lddmc_cube(values.as_mut_ptr(), values.len()) })
    }

    /// Returns the meta LDD for [`Ldd::project`] that keeps exactly the positions in `keep`.
    pub fn projection_meta(&self, keep: &[usize]) -> Ldd {
        let length = keep.iter().max().map_or(0, |max| max + 1);
        let mut meta: Vec<Value> = (0..length).map(|i| Value::from(keep.contains(&i))).collect();
        meta.push(PROJECT_END);
        self.singleton(&meta)
    }

    /// Returns the meta LDD for [`Ldd::relational_successors`] and [`Ldd::relational_predecessors`].
    ///
    /// Positions in both `read` and `write` occupy two levels of the relation, `[read, write]`,
    /// positions in only one of them a single level, and other positions none.
    ///
    /// Returns the meta and the levels in the relation of the read and written positions.
    pub fn relation_meta(&self, read: &[usize], write: &[usize]) -> (Ldd, Vec<usize>, Vec<usize>) {
        self.relation_meta_with(read, write, false)
    }

    /// Like [`Sylvan::relation_meta`], for relations whose vectors end with one more value, an action label,
    /// which is not part of the states. Without this the relation has a level beyond its meta, which
    /// Sylvan's relational product treats as no match.
    pub fn labeled_relation_meta(&self, read: &[usize], write: &[usize]) -> (Ldd, Vec<usize>, Vec<usize>) {
        self.relation_meta_with(read, write, true)
    }

    fn relation_meta_with(&self, read: &[usize], write: &[usize], label: bool) -> (Ldd, Vec<usize>, Vec<usize>) {
        let length = read.iter().chain(write).max().map_or(0, |max| max + 1);

        let mut meta = Vec::new();
        let mut read_levels = Vec::new();
        let mut write_levels = Vec::new();
        // The number of levels of a vector of the relation so far; skipped positions are not in it.
        let mut level = 0;
        for i in 0..length {
            match (read.contains(&i), write.contains(&i)) {
                (true, true) => {
                    read_levels.push(level);
                    write_levels.push(level + 1);
                    level += 2;
                    meta.extend([META_READ, META_WRITE]);
                }
                (true, false) => {
                    read_levels.push(level);
                    level += 1;
                    meta.push(META_ONLY_READ);
                }
                (false, true) => {
                    write_levels.push(level);
                    level += 1;
                    meta.push(META_ONLY_WRITE);
                }
                (false, false) => meta.push(META_SKIP),
            }
        }

        if label {
            meta.push(META_LABEL);
        }
        meta.push(META_END);
        (self.singleton(&meta), read_levels, write_levels)
    }
}

const META_SKIP: Value = 0;
const META_READ: Value = 1;
const META_WRITE: Value = 2;
const META_ONLY_READ: Value = 3;
const META_ONLY_WRITE: Value = 4;
/// The action label that ends the vectors of a relation.
const META_LABEL: Value = 5;
/// Ends a relation meta: the remaining positions are not in the relation. `lddmc_relprev` requires it.
const META_END: Value = u32::MAX;

/// A set of vectors of equal length, or a meta description, as a protected node in the Sylvan table.
///
/// Equal sets are equal nodes, so [`PartialEq`] and [`Hash`] are constant time.
#[derive(Debug, Hash, PartialEq, Eq)]
pub struct Ldd {
    id: ffi::MDD,
}

impl Ldd {
    /// Protects `id`.
    ///
    /// Must be called on a Lace worker if `id` was just computed, see the crate documentation.
    fn new(id: ffi::MDD) -> Ldd {
        // SAFETY: `id` is a valid node, `lddmc_ref` only touches the reference table.
        Ldd {
            id: unsafe { ffi::lddmc_ref(id) },
        }
    }

    /// Returns the union `self ∪ other`.
    pub fn union(&self, other: &Ldd) -> Ldd {
        // SAFETY: Both operands are protected by `self` and `other`.
        run(|| unsafe { ffi::lddmc_union(self.id, other.id) })
    }

    /// Returns the intersection `self ∩ other`.
    pub fn intersection(&self, other: &Ldd) -> Ldd {
        // SAFETY: See `union`.
        run(|| unsafe { ffi::lddmc_intersect(self.id, other.id) })
    }

    /// Returns the difference `self ∖ other`.
    pub fn difference(&self, other: &Ldd) -> Ldd {
        // SAFETY: See `union`.
        run(|| unsafe { ffi::lddmc_minus(self.id, other.id) })
    }

    /// Projects the vectors onto the positions kept by `meta`, see [`Sylvan::projection_meta`].
    pub fn project(&self, meta: &Ldd) -> Ldd {
        // SAFETY: See `union`.
        run(|| unsafe { ffi::lddmc_project(self.id, meta.id) })
    }

    /// Returns the vectors reachable in one step from `self` through the relation `rel`, see
    /// [`Sylvan::relation_meta`].
    pub fn relational_successors(&self, rel: &Ldd, meta: &Ldd) -> Ldd {
        // SAFETY: See `union`.
        run(|| unsafe { ffi::lddmc_relprod(self.id, rel.id, meta.id) })
    }

    /// Returns the vectors in `universe` from which `self` is reachable in one step through `rel`.
    pub fn relational_predecessors(&self, rel: &Ldd, meta: &Ldd, universe: &Ldd) -> Ldd {
        // SAFETY: See `union`.
        run(|| unsafe { ffi::lddmc_relprev(self.id, rel.id, meta.id, universe.id) })
    }

    /// Returns true iff this is the empty set.
    pub fn is_empty(&self) -> bool {
        self.id == LDD_FALSE
    }

    /// Returns the number of vectors as a floating point number, which is approximate for large sets.
    pub fn len(&self) -> f64 {
        // SAFETY: Protected by `self`.
        run_value(|| unsafe { ffi::sylvan_sys_lddmc_satcount(self.id) })
    }

    /// Returns the number of nodes of the diagram.
    pub fn node_count(&self) -> usize {
        // SAFETY: Protected by `self`.
        unsafe { ffi::lddmc_nodecount(self.id) }
    }

    /// Returns the value of the root node, and the sets of its `down` and `right` children, or
    /// `None` for the empty set and the empty vector.
    ///
    /// The `down` set holds the suffixes of the vectors that start with the value, and `right` the
    /// vectors that start with another (larger) value.
    pub fn node(&self) -> Option<(Value, Ldd, Ldd)> {
        if self.id <= LDD_TRUE {
            return None;
        }

        // SAFETY: The children of a protected node are alive; we reference them before returning.
        unsafe {
            Some((
                ffi::lddmc_getvalue(self.id),
                Ldd::new(ffi::lddmc_getdown(self.id)),
                Ldd::new(ffi::lddmc_getright(self.id)),
            ))
        }
    }

    /// Calls `callback` for every vector in the set, in lexicographic order.
    ///
    /// Runs on the calling thread and not on a Lace worker, so the callback may panic or block.
    pub fn for_each_vector(&self, mut callback: impl FnMut(&[Value])) {
        visit(self.id, &mut Vec::new(), &mut callback);
    }
}

/// Enumerates the vectors of the node `root`, which must be kept alive by the caller.
fn visit(root: ffi::MDD, prefix: &mut Vec<Value>, callback: &mut impl FnMut(&[Value])) {
    let mut current = root;
    // SAFETY: All nodes that are reachable from a protected node are alive, and reading them does
    // not allocate, so no garbage collection can start.
    unsafe {
        while current > LDD_TRUE {
            prefix.push(ffi::lddmc_getvalue(current));
            visit(ffi::lddmc_getdown(current), prefix, callback);
            prefix.pop();
            current = ffi::lddmc_getright(current);
        }
    }
    if current == LDD_TRUE {
        callback(prefix);
    }
}

impl Clone for Ldd {
    fn clone(&self) -> Ldd {
        Ldd::new(self.id)
    }
}

impl Drop for Ldd {
    fn drop(&mut self) {
        // SAFETY: Every `Ldd` owns exactly one reference.
        unsafe { ffi::lddmc_deref(self.id) }
    }
}

/// Runs `f` on a Lace worker, and returns its result as a protected [`Ldd`].
fn run(f: impl FnOnce() -> ffi::MDD) -> Ldd {
    run_value(|| Ldd::new(f()))
}

/// Runs `f` on a Lace worker, and returns its result. Panics in `f` are propagated.
///
/// On a worker (inside [`Sylvan::enter`], or inside a callback of Sylvan) this is a plain call: no
/// lock and no task submission. From any other thread it submits one task, which costs a lock and a
/// wake up of a worker, so algorithms should [`Sylvan::enter`] once instead of paying that per operation.
fn run_value<R, F: FnOnce() -> R>(f: F) -> R {
    // SAFETY: Only reads a thread local of Lace.
    if unsafe { ffi::lace_is_worker() } != 0 {
        return f();
    }

    struct Task<F, R> {
        f: Option<F>,
        result: Option<std::thread::Result<R>>,
    }

    unsafe extern "C" fn trampoline<F: FnOnce() -> R, R>(context: *mut c_void) {
        // SAFETY: `context` points to the `Task` that `run_value` keeps alive until we return.
        let task = unsafe { &mut *(context as *mut Task<F, R>) };
        let f = task.f.take().expect("the task runs once");
        // A panic must not unwind into C.
        task.result = Some(catch_unwind(AssertUnwindSafe(f)));
    }

    let mut task = Task {
        f: Some(f),
        result: None,
    };
    // A panic in another thread cannot leave the (empty) guarded state inconsistent.
    let _submit = SUBMIT.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    // Without a handle an operation is still possible on the constant sets, which own no reference.
    assert!(
        RUNNING.load(Ordering::Acquire),
        "Sylvan has been stopped, because no Sylvan handle exists"
    );
    // SAFETY: `lace_run_callback` blocks until the callback has finished, so `task` outlives it.
    unsafe {
        ffi::lace_run_callback(Some(trampoline::<F, R>), &mut task as *mut Task<F, R> as *mut c_void);
    }

    match task.result.expect("the callback has run") {
        Ok(result) => result,
        Err(payload) => resume_unwind(payload),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A small table, such that the tests below trigger garbage collection.
    fn sylvan() -> Sylvan {
        Sylvan::initialise(&SylvanConfig {
            workers: 2,
            memory_cap: 64 << 20,
            ..Default::default()
        })
    }

    #[test]
    #[cfg_attr(miri, ignore)] // miri cannot call into Sylvan.
    fn test_parallel_union_and_for() {
        let sylvan = sylvan();
        for count in [0usize, 1, 2, 3, 7, 64] {
            let make = |i: usize| sylvan.singleton(&[i as Value, (i * 3 % 5) as Value]);
            let sequential = (0..count).fold(sylvan.empty_set(), |acc, i| acc.union(&make(i)));
            let parallel = sylvan.parallel_union(count, &make);
            assert_eq!(vectors(&parallel), vectors(&sequential));
            // Also from inside a worker.
            let nested = sylvan.enter(|| sylvan.parallel_union(count, &make));
            assert_eq!(vectors(&nested), vectors(&sequential));

            let hits = std::sync::atomic::AtomicUsize::new(0);
            sylvan.parallel_for(count, &|_| {
                hits.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            });
            assert_eq!(hits.into_inner(), count);
        }
    }

    #[test]
    #[cfg_attr(miri, ignore)] // miri cannot call into Sylvan.
    fn test_on_each_worker_runs_on_every_worker() {
        let sylvan = sylvan();
        let threads = Mutex::new(std::collections::HashSet::new());
        sylvan.on_each_worker(&|| {
            threads.lock().unwrap().insert(std::thread::current().id());
        });
        assert_eq!(threads.into_inner().unwrap().len(), sylvan.workers());
    }

    #[test]
    #[cfg_attr(miri, ignore)] // miri cannot call into Sylvan.
    #[should_panic(expected = "boom")]
    fn test_parallel_union_propagates_panic() {
        let sylvan = sylvan();
        sylvan.parallel_union(8, &|i| {
            if i == 5 {
                panic!("boom")
            } else {
                sylvan.singleton(&[i as Value])
            }
        });
    }

    fn vectors(set: &Ldd) -> Vec<Vec<Value>> {
        let mut result = Vec::new();
        set.for_each_vector(|vector| result.push(vector.to_vec()));
        result
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_basic_operations() {
        let sylvan = sylvan();
        let a = sylvan.singleton(&[1, 2]);
        let b = sylvan.singleton(&[1, 3]);

        let union = a.union(&b);
        assert_eq!(vectors(&union), vec![vec![1, 2], vec![1, 3]]);
        assert_eq!(union.len(), 2.0);
        assert!(union.difference(&union).is_empty());
        assert!(union.intersection(&a) == a);
        assert!(sylvan.empty_set().is_empty());
        assert_eq!(vectors(&sylvan.empty_vector()), vec![Vec::<Value>::new()]);

        let (value, down, right) = union.node().unwrap();
        assert_eq!(value, 1);
        assert_eq!(vectors(&down), vec![vec![2], vec![3]]);
        assert!(right.is_empty());
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_make_node() {
        let sylvan = sylvan();
        let tail = sylvan.singleton(&[5]).union(&sylvan.singleton(&[6]));
        let right = sylvan.singleton(&[3, 7]);
        let node = sylvan.make_node(2, &tail, &right);
        assert_eq!(
            node,
            sylvan
                .singleton(&[2, 5])
                .union(&sylvan.singleton(&[2, 6]))
                .union(&right)
        );

        // An empty `down` reduces to the right sibling.
        assert_eq!(sylvan.make_node(2, &sylvan.empty_set(), &right), right);
        assert!(std::panic::catch_unwind(|| sylvan.make_node(4, &tail, &right)).is_err());
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_enter_runs_operations_directly() {
        let sylvan = sylvan();
        let result = sylvan.enter(|| {
            // Nested use must neither deadlock on the submit lock nor submit again.
            let inner = sylvan.enter(|| sylvan.singleton(&[1, 2]));
            inner.union(&sylvan.singleton(&[1, 3])).len()
        });
        assert_eq!(result, 2.0);
    }

    /// Prints the cost of an operation per entry point; run with `--ignored --nocapture`.
    #[test]
    #[ignore]
    fn bench_entry_points() {
        let sylvan = sylvan();
        let n = 100_000u32;
        let work = |sylvan: &Sylvan| {
            let mut set = sylvan.empty_set();
            for i in 0..n {
                set = set.union(&sylvan.singleton(&[i % 97, i % 13, i]));
            }
            set.len()
        };

        let start = std::time::Instant::now();
        let outside = work(&sylvan);
        let outside_time = start.elapsed();

        let start = std::time::Instant::now();
        let inside = sylvan.enter(|| work(&sylvan));
        let inside_time = start.elapsed();

        assert_eq!(outside, inside);
        println!(
            "{} ops: outside {:?}, inside enter {:?}",
            2 * n,
            outside_time,
            inside_time
        );
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_panic_in_callback_is_propagated() {
        let sylvan = sylvan();
        let set = sylvan.singleton(&[1]);
        let result = std::panic::catch_unwind(AssertUnwindSafe(|| set.for_each_vector(|_| panic!("callback"))));
        assert!(result.is_err());
    }

    /// Builds many sets that are not kept alive, to force the table to collect garbage, and checks
    /// that the sets that are kept survive.
    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_garbage_collection_keeps_referenced_sets() {
        let sylvan = sylvan();
        let kept = (0..200u32).fold(sylvan.empty_set(), |set, i| {
            set.union(&sylvan.singleton(&[i % 7, i % 11, i % 13, i]))
        });
        let expected = vectors(&kept);

        for round in 0..300u32 {
            let mut garbage = sylvan.empty_set();
            for i in 0..300u32 {
                garbage = garbage.union(&sylvan.singleton(&[round, i, i * round, i ^ round]));
            }
            assert!(!garbage.is_empty());
        }

        assert_eq!(vectors(&kept), expected);
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_concurrent_use() {
        let sylvan = &sylvan();
        let results: Vec<_> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..4u32)
                .map(|thread| {
                    scope.spawn(move || {
                        let mut set = sylvan.empty_set();
                        for i in 0..2000u32 {
                            set = set.union(&sylvan.singleton(&[thread, i % 50, i]));
                        }
                        set.len()
                    })
                })
                .collect();
            handles.into_iter().map(|handle| handle.join().unwrap()).collect()
        });
        assert_eq!(results, vec![2000.0; 4]);
    }
}
