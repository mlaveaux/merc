//! Starting and stopping Sylvan affects the whole process, so these checks run in one test, in a test
//! binary of their own.

use std::cell::RefCell;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;

use merc_sylvan::Sylvan;
use merc_sylvan::SylvanConfig;

static DESTROYED: AtomicUsize = AtomicUsize::new(0);

struct CountsDrop;

impl Drop for CountsDrop {
    fn drop(&mut self) {
        DESTROYED.fetch_add(1, Ordering::SeqCst);
    }
}

thread_local! {
    static STATE: RefCell<Option<CountsDrop>> = const { RefCell::new(None) };
}

fn config(workers: u32) -> SylvanConfig {
    SylvanConfig {
        workers,
        memory_cap: 1 << 24,
        ..Default::default()
    }
}

#[test]
#[cfg_attr(miri, ignore)] // Sylvan is foreign code.
fn test_dropping_the_last_handle_stops_sylvan() {
    // Dropping the last handle joins the workers, which destroys their thread-local state.
    let sylvan = Sylvan::initialise(&config(2));
    let workers = sylvan.workers();
    {
        let set = sylvan.singleton(&[1, 2]).union(&sylvan.singleton(&[3, 4]));
        assert_eq!(set.len(), 2.0);
    }
    sylvan.on_each_worker(&|| STATE.with(|state| *state.borrow_mut() = Some(CountsDrop)));
    let copy = sylvan.clone();
    drop(sylvan);
    assert_eq!(
        DESTROYED.load(Ordering::SeqCst),
        0,
        "a copy of the handle is still alive"
    );
    drop(copy);
    assert_eq!(DESTROYED.load(Ordering::SeqCst), workers);

    // An operation on a constant set needs no handle, but Sylvan no longer runs.
    let empty = Sylvan::initialise(&config(2)).empty_set();
    assert!(std::panic::catch_unwind(|| empty.union(&empty)).is_err());

    // Sylvan starts again, with the new configuration.
    let sylvan = Sylvan::initialise(&config(3));
    assert_eq!(sylvan.config().workers, 3);
    assert_eq!(sylvan.workers(), 3);

    // A set that outlives the last handle keeps Sylvan running, so it stays valid.
    let set = sylvan.singleton(&[5, 6]);
    drop(sylvan);
    assert_eq!(set.union(&set).len(), 1.0);
    let sylvan = Sylvan::initialise(&config(1));
    assert_eq!(sylvan.config().workers, 3, "the running instance is reused");
    drop(set);
    drop(sylvan);

    // Now nothing is alive, so the instance was stopped and a new configuration applies.
    assert_eq!(Sylvan::initialise(&config(1)).workers(), 1);
}
