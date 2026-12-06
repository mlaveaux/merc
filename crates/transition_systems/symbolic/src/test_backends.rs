//! The backends that the tests of this crate run on, see [`backend_tests`].

use crate::LDD_CACHE_CAPACITY;
use crate::LDD_NODE_CAPACITY;
use crate::OxiddBackend;

/// An OxiDD manager with the default test capacity and one worker.
pub fn oxidd_backend() -> OxiddBackend {
    oxidd::ldd::new_manager(LDD_NODE_CAPACITY, LDD_CACHE_CAPACITY, 1)
}

/// A handle to Sylvan. All handles in a process share one instance, so the tests share its table; keep it small.
#[cfg(feature = "sylvan")]
pub fn sylvan_backend() -> crate::SylvanBackend {
    crate::SylvanBackend::new(&merc_sylvan::SylvanConfig {
        workers: 2,
        memory_cap: 256 << 20,
        ..Default::default()
    })
}

/// Defines a module `<name>` with a test `oxidd`, and with the `sylvan` feature a test `sylvan`, that call the
/// generic function `check` with that backend: `backend_tests!(test_merge => check_merge);`.
macro_rules! backend_tests {
    ($($name:ident => $check:ident),* $(,)?) => {
        $(
            mod $name {
                #[test]
                #[cfg_attr(miri, ignore)] // Neither OxiDD nor Sylvan works with miri.
                fn oxidd() {
                    super::$check(&$crate::test_backends::oxidd_backend());
                }

                #[cfg(feature = "sylvan")]
                #[test]
                #[cfg_attr(miri, ignore)]
                fn sylvan() {
                    super::$check(&$crate::test_backends::sylvan_backend());
                }
            }
        )*
    };
}

pub(crate) use backend_tests;
