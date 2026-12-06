//! A panic on any thread sets a flag a process's loop reads between turns.
//!
//! A panic unwinds only its own thread. A process whose other threads go on
//! after one of them panicked can be left running with part of its work
//! never done again and nothing to say so; a process that reads this flag
//! can end instead.
//!
//! [`install`] installs a panic hook that first calls the hook installed
//! before it, so the panic's message still goes where it went, and then sets
//! the flag. The hook runs on the panicking thread before it unwinds.

use std::panic;
use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering};

/// Set by a panic on any thread once [`install`] has run.
static PANICKED: AtomicBool = AtomicBool::new(false);

static INSTALL: Once = Once::new();

/// Installs the hook and returns the flag it sets. Installing again installs
/// nothing more and returns the same flag.
pub fn install() -> &'static AtomicBool {
    INSTALL.call_once(|| {
        let before = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            before(info);
            PANICKED.store(true, Ordering::SeqCst);
        }));
    });
    &PANICKED
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::thread;

    /// One test, in a binary of its own: the hook is the process's.
    #[test]
    fn a_thread_that_panics_sets_the_flag_and_the_hook_before_is_called() {
        let called = Arc::new(AtomicBool::new(false));
        let before = Arc::clone(&called);
        panic::set_hook(Box::new(move |_| before.store(true, Ordering::SeqCst)));

        let flag = install();
        assert!(std::ptr::eq(flag, install()));
        assert!(!flag.load(Ordering::SeqCst));

        let joined = thread::spawn(|| panic!("on purpose")).join();
        assert!(joined.is_err());
        assert!(flag.load(Ordering::SeqCst));
        assert!(called.load(Ordering::SeqCst));
    }
}
