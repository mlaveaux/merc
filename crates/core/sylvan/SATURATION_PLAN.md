# Plan: recursive saturation for the Sylvan backend

Status: **planned, not implemented.** The explorer is generic over `LddBackend`, and the trait has
`LddBackend::saturate` (OxiDD implements it, the default returns an error), so this plan fills in
`SylvanBackend::saturate`. The algorithm is `symbolic_go_sat` of mCRL2
(`libraries/symbolic/include/mcrl2/symbolic/saturation.h`), after van Dijk, Meijer and van de Pol,
*Multi-core on-the-fly saturation*, TACAS 2019.

## Contract to implement

```rust
fn saturate(&self, set, events: &[SaturationEvent<Ldd>],
            relation: &(dyn Fn(usize, &Ldd) -> Result<Ldd, MercError> + Sync),
            progress: Option<&(dyn Fn(&Ldd) + Sync)>) -> Result<Ldd, MercError>
```

One pass: the explorer (`saturation.rs`) repeats passes until nothing changed and nothing was learned,
so unlike mCRL2's `saturate` the C code does **not** loop. `relation(event, node)` replaces mCRL2's
`expand` followed by `L.load()`: Rust projects the node, learns what is missing, and returns the current
relation.

## 0. Spikes (answer before writing anything else)

1. **Calling Sylvan from inside a Lace task.** `lddmc_union` is `RUN(...)` = `lddmc_union_RUN`, which
   submits through `lace_run_task` and is meant for threads *outside* Lace. The callback runs on a worker,
   so it must use `lddmc_union_CALL(worker, head, ...)` with `lace_get_worker()` / `lace_get_head()`, which
   bindgen does expose (`*_CALL`, `*_WRAP`). Write a C test that calls `_RUN` from a worker (expected:
   deadlock or abort) and one with `_CALL` (expected: fine). The outcome decides section 3.
2. **`lddmc_relprod_union` meta.** It takes the meta *from the event's top*. Check on a 3 position
   relation that `relprod_union(set_at_top, rel, meta_without_top_zeros, set_at_top)` equals the OxiDD
   result (`SaturationEvent::new(meta, top)` descends `top` levels).
3. **Copy nodes and `-1` terminator.** Our metas end in `-1` (needed by `lddmc_relprev`); confirm
   `relprod_union` stops on it exactly like on `lddmc_true`.

## 1. `sylvan-sys` (fork `mlaveaux/sylvan-sys`)

Needs write access to that repository; I could only read it. Two changes, in order:

- **PR A, already needed:** remove `lddmc_satcount` from `src/macros.rs` (it calls a `_RUN` function that
  bindgen cannot generate because the C function returns `long double`); `sylvan_sys_lddmc_satcount`
  replaces it. merc pins the fixed revision.
- **PR B, the shim,** in `wrapper/wrapper.h` and `wrapper/wrapper.c` (compiled with Sylvan's defines, next to
  `lace_run_callback`):

```c
typedef struct {
    size_t topvar;   /* first read or written position */
    MDD    topmeta;  /* relation meta from topvar on; protected by the caller */
} sylvan_sys_event;

typedef MDD  (*sylvan_sys_relation_cb)(void *ctx, size_t event, MDD node); /* returns an owned reference */
typedef void (*sylvan_sys_progress_cb)(void *ctx, MDD root);

typedef struct {
    const sylvan_sys_event *events;   /* sorted on topvar; `order[i]` maps back to the caller's index */
    const size_t           *order;
    size_t                  count;
    uint64_t                opid;     /* cache_next_opid(), once per process */
    uint64_t                id;       /* new for every call: relations grow in between */
    int                     parallel; /* SPAWN/SYNC branch; the callback must then be thread safe */
    sylvan_sys_relation_cb  relation;
    sylvan_sys_progress_cb  progress; /* may be NULL */
    void                   *user;
} sylvan_sys_sat_ctx;

MDD sylvan_sys_lddmc_saturate(const sylvan_sys_sat_ctx *ctx, MDD set);  /* runs in a Lace worker */
```

`TASK_5(MDD, sylvan_sys_go_sat, const sylvan_sys_sat_ctx*, ctx, MDD, set, size_t, first, size_t, depth,
size_t, count)` is a line for line port of `symbolic_go_sat`:

| mCRL2 | here |
|---|---|
| `ctx->expand(...)` and `r.L->load()` | one call `ctx->relation(ctx->user, order[first + i], set)` |
| `topread` projection, `Ldomain` difference | gone: done by the Rust callback (`OnTheFly::try_learn`) |
| `cache_get3(opid, _set, first, id)` | same; key `(set, first, id)` |
| fixpoint loop at `depth == var` | same, with chaining over the events of the level |
| `lddmc_relprod_union(set, rel, topmeta, set)` | same |
| progress at depth 0 | `ctx->progress(ctx->user, set)` at the same two points |

The callback's result is an *owned* reference: C does `lddmc_refs_push(rel)`, then `lddmc_deref(rel)`.
No Lace safe point lies between the callback returning and the push, so the node cannot be collected.

Tests: a C or Rust test in `sylvan-sys` that saturates a counter system with a callback that returns a
fixed relation, checked against a plain fixpoint of `lddmc_relprod_union`.

## 2. `merc_sylvan`

- `Ldd::into_raw(self) -> u64` (keeps the reference) and `unsafe Ldd::from_raw(u64) -> Ldd`.
- `pub struct SaturationEvent<'a> { meta: &'a Ldd, top: usize }` and
  `Ldd::saturate(&self, events, relation: &(dyn Fn(usize, &Ldd) -> Result<Ldd, E> + Sync), progress, parallel) -> Result<Ldd, E>`:
  1. `topmeta` = `meta` descended `top` levels (`Ldd::node`), referenced for the call; sort events on `top`.
  2. A `repr(C)` context holds the closures and a `Mutex<Option<E>>` for the first error.
  3. The `extern "C"` trampoline `catch_unwind`s the user closure. On `Err` or a panic it stores it and
     returns `lddmc_false` (the firing becomes a no-op), and later calls return `lddmc_false` at once. After
     the C call returns Rust rethrows the panic or returns the error. Nothing unwinds through C.
  4. The node handed to the callback is wrapped without taking a reference where the closure only borrows it
     (`&Ldd` from a `ManuallyDrop`), to avoid contention on the global reference table that the mCRL2
     comments warn about.
- **Worker aware `run_value`** (outcome of spike 1): when `lace_is_worker() != 0`, run the closure
  directly and use the `_CALL` variants, and never take `SUBMIT` (it would deadlock). Every operation in
  `Ldd` goes through one helper, so only that helper changes.

## 3. merc

- `impl LddBackend for SylvanBackend`: `supports_saturation() -> true`, and `saturate` maps
  `SaturationEvent<Ldd>` to the `merc_sylvan` events, passes `parallel: false` at first, and owns the `id`
  counter (`static AtomicU64`, like `NEXT_EPOCH` for OxiDD).
- `parallel_map_reduce` for Sylvan uses `rayon`-free recursion on Lace (`lace_run_callback` with a
  `SPAWN`/`SYNC` shim) or stays sequential; decide with the benchmark below.
- Enable `parallel: true` once `LearnedRelations::learn_projected` is shown thread safe on Sylvan (it
  already is by construction: a `Mutex` around the `(relation, domain)` pair, no lock during LDD operations).

## 4. Tests

1. Extend `ldd/backend/tests.rs` with `check_saturation`, run for OxiDD and Sylvan: random relations, the
   saturation of the initial set must equal `backend_reachability` (and the model).
2. **On-the-fly variant:** the callback returns a relation that only contains the transitions of the nodes
   seen so far (learned lazily from the model); repeat passes until stable; compare to the model.
3. Error and panic in the callback surface as `Err` / a panic of the caller, with no hang.
4. `ExplorationStrategy::Saturation` on a `FixedLps<SylvanBackend>`, replacing
   `test_saturation_is_unsupported_on_sylvan`.
5. GC pressure: the saturation test of `merc_sylvan` with a 64 MiB table, so that collections happen
   inside the recursion while workers hold nodes only on their refs stacks.
6. Benchmark `saturation_benchmark.rs` on both backends, 1 and N workers.

## Risks

- **Lace re-entrancy** (spike 1) is the one that can change the design. Fallback: the callback never calls
  Sylvan; it only returns data (the learned transitions as plain vectors), and C builds the LDDs with
  `lddmc_union_cube`. That costs the shared learner, so avoid it unless the spike forces it.
- **Cache keys.** The cache entry is `(set, first, id)`: `id` must change whenever any relation changed,
  or results are silently wrong. The Rust counter is bumped per call and per learning pass.
- **Learning order.** mCRL2 learns *before* reading `L`. The callback must too (it does: `relation_for`
  learns, then returns the relation).
- **Memory.** `sylvan_set_limits` caps the node table; saturation creates many intermediate nodes. Expose
  the limits through `SylvanConfig` (done) and the `--threads`/capacity flags.
- **Upstream access.** Both `sylvan-sys` changes are blocked on someone with push access to the fork.
