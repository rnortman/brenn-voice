//! `SIGINT`, `SIGTERM` and `SIGHUP` set a flag a process's loop reads between
//! turns.
//!
//! These are the three requests to end that a process gets in ordinary use: an
//! interrupt from its terminal, a `kill`, and the loss of its terminal (a
//! closed window, a dropped remote session). A process that has something to
//! put back before it ends sees all three as a stop. Every other signal keeps
//! its default action.
//!
//! A `SIGHUP` the process was started with ignored, as `nohup` starts it, stays
//! ignored: the process outlives its terminal, as asked.
//!
//! The handlers are installed without `SA_RESTART`, so a blocking wait the
//! signal interrupts returns, and a loop that reads the flag after every wait
//! sees it within one turn.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};

/// Set by `SIGINT`, `SIGTERM` and `SIGHUP` once [`install`] has run.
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
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        if signal == libc::SIGHUP && disposition(signal) == libc::SIG_IGN {
            continue;
        }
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

/// The action `signal` has now.
fn disposition(signal: libc::c_int) -> libc::sighandler_t {
    // SAFETY: a null new action only queries; `old` is valid for the call.
    let (rc, old) = unsafe {
        let mut old: libc::sigaction = std::mem::zeroed();
        let rc = libc::sigaction(signal, std::ptr::null(), &mut old);
        (rc, old)
    };
    assert!(
        rc == 0,
        "sigaction({signal}) failed: {}",
        io::Error::last_os_error()
    );
    old.sa_sigaction
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One test, not one per signal: the flag and the handlers are the
    /// process's, so tests on other threads would see each other's signals.
    #[test]
    fn each_stop_signal_sets_the_flag_and_the_process_lives() {
        for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            let stop = install();
            STOP.store(false, Ordering::SeqCst);
            // SAFETY: raising a signal whose handler was just installed.
            let rc = unsafe { libc::raise(signal) };
            assert_eq!(rc, 0);
            assert!(stop.load(Ordering::SeqCst), "signal {signal}");
        }

        // SAFETY: setting a signal's action to ignore, as `nohup` does.
        unsafe { libc::signal(libc::SIGHUP, libc::SIG_IGN) };
        install();
        assert_eq!(disposition(libc::SIGHUP), libc::SIG_IGN);
        assert_ne!(disposition(libc::SIGTERM), libc::SIG_IGN);
        STOP.store(false, Ordering::SeqCst);
        // SAFETY: raising an ignored signal.
        let rc = unsafe { libc::raise(libc::SIGHUP) };
        assert_eq!(rc, 0);
        assert!(!STOP.load(Ordering::SeqCst));
    }
}
