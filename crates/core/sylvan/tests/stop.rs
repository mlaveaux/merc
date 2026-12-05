//! Stopping Sylvan is permanent for the process, so it is tested in a test binary of its own.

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

#[test]
#[cfg_attr(miri, ignore)] // Sylvan is foreign code.
fn test_stop_joins_the_workers() {
    let sylvan = Sylvan::initialise(&SylvanConfig {
        workers: 2,
        memory_cap: 1 << 24,
        ..Default::default()
    });
    let workers = sylvan.workers();

    {
        let set = sylvan.singleton(&[1, 2]).union(&sylvan.singleton(&[3, 4]));
        assert_eq!(set.len(), 2.0);
    }

    sylvan.on_each_worker(&|| STATE.with(|state| *state.borrow_mut() = Some(CountsDrop)));
    assert_eq!(DESTROYED.load(Ordering::SeqCst), 0);

    // SAFETY: Every set has been dropped, and this is the only thread that uses Sylvan.
    unsafe { sylvan.stop() };

    // The thread-local state of every worker is destroyed when its thread is joined.
    assert_eq!(DESTROYED.load(Ordering::SeqCst), workers);

    let restarted = std::panic::catch_unwind(|| Sylvan::initialise(&SylvanConfig::default()));
    assert!(
        restarted.is_err(),
        "Sylvan must not start again after it has been stopped"
    );
}
