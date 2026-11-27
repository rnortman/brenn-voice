//! `SIGINT` and `SIGTERM` set a flag a process's loop reads between turns.
//!
//! The handlers are installed without `SA_RESTART`, so a blocking wait the
//! signal interrupts returns, and a loop that reads the flag after every wait
//! sees it within one turn.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};

/// Set by `SIGINT` and `SIGTERM` once [`install`] has run.
static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_stop_signal(_: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
}

/// Installs the handlers and returns the flag they set. Installing again
/// replaces them with the same handler and returns the same flag.
///
/// `sigaction` refuses only an invalid signal or pointer, neither of which this
/// passes, so a refusal is a defect here and panics.
pub fn install() -> &'static AtomicBool {
    for signal in [libc::SIGINT, libc::SIGTERM] {
        // SAFETY: a zeroed sigaction is a valid starting value; the handler only
        // stores to an atomic, which is async-signal-safe; both pointers are
        // valid for the call.
        let rc = unsafe {
            let mut act: libc::sigaction = std::mem::zeroed();
            act.sa_sigaction = on_stop_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
            act.sa_flags = 0;
            libc::sigemptyset(&mut act.sa_mask);
            libc::sigaction(signal, &act, std::ptr::null_mut())
        };
        assert!(
            rc == 0,
            "sigaction({signal}) failed: {}",
            io::Error::last_os_error()
        );
    }
    &STOP
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sigterm_sets_the_flag_and_the_process_lives() {
        let stop = install();
        assert!(!stop.load(Ordering::SeqCst));
        // SAFETY: raising a signal whose handler was just installed.
        let rc = unsafe { libc::raise(libc::SIGTERM) };
        assert_eq!(rc, 0);
        assert!(stop.load(Ordering::SeqCst));
    }
}
