//! A panic on any thread raises a flag a process's loop reads between turns,
//! and the first panic's thread, place and message are kept beside it.
//!
//! A panic unwinds only its own thread. A process whose other threads go on
//! after one of them panicked can be left running with part of its work
//! never done again and nothing to say so; a process that reads this flag
//! can end instead, and say which thread panicked and why.
//!
//! [`install`] installs a panic hook that, on the panicking thread before it
//! unwinds: calls the process's function with the [`Panic`], so that the
//! process can write it where it writes everything else; then calls the hook
//! installed before it, so the panic's message still goes where it went;
//! then keeps the panic if it is the first and raises the flag.
//!
//! The process's function runs inside the hook. One that writes to a reader
//! that has stopped reading waits there, and the panicking thread does not
//! unwind until it returns.

use std::panic::{self, PanicHookInfo};
use std::sync::{Once, OnceLock};

/// One panic: the panicking thread's name, the place in the source and the
/// message, each `None` where it is not known.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Panic {
    /// The thread's name; `None` for a thread that has none.
    pub thread: Option<String>,
    /// `file:line:column`.
    pub location: Option<String>,
    /// The panic's payload, where it is text.
    pub message: Option<String>,
}

impl Panic {
    /// The panic `info` describes, on the current thread.
    fn of(info: &PanicHookInfo<'_>) -> Panic {
        let payload = info.payload();
        Panic {
            thread: std::thread::current().name().map(str::to_owned),
            location: info
                .location()
                .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column())),
            message: payload
                .downcast_ref::<&str>()
                .map(|s| (*s).to_owned())
                .or_else(|| payload.downcast_ref::<String>().cloned()),
        }
    }
}

/// Whether a thread has panicked, and the first panic. The flag is raised
/// exactly when the first panic is kept.
#[derive(Debug, Default)]
pub struct Flag {
    first: OnceLock<Panic>,
}

impl Flag {
    /// A flag not raised.
    pub const fn new() -> Flag {
        Flag {
            first: OnceLock::new(),
        }
    }

    /// Raises the flag, keeping `panic` where it is the first. A raise that
    /// meets another thread's raise under way returns once that one has
    /// kept its panic.
    pub fn raise(&self, panic: Panic) {
        let _ = self.first.set(panic);
    }

    /// Whether the flag is raised.
    pub fn raised(&self) -> bool {
        self.first.get().is_some()
    }

    /// The first panic, once the flag is raised; `None` before.
    pub fn first(&self) -> Option<&Panic> {
        self.first.get()
    }
}

/// Raised by a panic on any thread once [`install`] has run.
static PANICKED: Flag = Flag::new();

static INSTALL: Once = Once::new();

/// Installs the hook, `told` called with each panic, and returns the flag it
/// raises. Installing again installs nothing more and returns the same flag;
/// the first call's `told` stays.
pub fn install(told: fn(&Panic)) -> &'static Flag {
    INSTALL.call_once(|| {
        let before = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            let panic = Panic::of(info);
            told(&panic);
            before(info);
            PANICKED.raise(panic);
        }));
    });
    &PANICKED
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::thread;

    /// What the process's function and the hook before were told, in order.
    static CALLS: Mutex<Vec<String>> = Mutex::new(Vec::new());

    fn told(panic: &Panic) {
        CALLS.lock().unwrap().push(format!("told {panic:?}"));
    }

    fn panicked_on(name: &str, message: &'static str) {
        let joined = thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || panic!("{message}"))
            .unwrap()
            .join();
        assert!(joined.is_err());
    }

    /// The binary's only test that installs a hook or panics: the hook is the
    /// process's.
    #[test]
    fn a_thread_that_panics_is_told_before_the_hook_before_and_the_first_is_kept() {
        panic::set_hook(Box::new(|_| {
            CALLS.lock().unwrap().push("before".to_owned());
        }));

        let flag = install(told);
        assert!(std::ptr::eq(flag, install(told)));
        assert!(!flag.raised());
        assert_eq!(flag.first(), None);

        panicked_on("first", "on purpose");
        assert!(flag.raised());
        let first = flag.first().expect("the flag is raised").clone();
        assert_eq!(first.thread.as_deref(), Some("first"));
        assert_eq!(first.message.as_deref(), Some("on purpose"));
        let location = first.location.clone().expect("a panic! has a place");
        assert!(
            location.starts_with("io/panic_flag/src/lib.rs:"),
            "{location}"
        );
        assert_eq!(location.split(':').count(), 3, "{location}");
        assert_eq!(
            *CALLS.lock().unwrap(),
            [format!("told {first:?}"), "before".to_owned()]
        );

        panicked_on("second", "again");
        assert_eq!(flag.first(), Some(&first));
        let calls = CALLS.lock().unwrap();
        assert_eq!(calls.len(), 4);
        assert!(calls[2].contains("\"second\""), "{}", calls[2]);
        assert!(calls[2].contains("\"again\""), "{}", calls[2]);
        assert_eq!(calls[3], "before");
    }

    #[test]
    fn a_flag_raised_by_hand_keeps_its_first_panic() {
        let flag = Flag::new();
        assert_eq!(flag.first(), None);
        let panic = |thread: &str| Panic {
            thread: Some(thread.to_owned()),
            location: None,
            message: None,
        };
        flag.raise(panic("a"));
        flag.raise(panic("b"));
        assert!(flag.raised());
        assert_eq!(flag.first(), Some(&panic("a")));
    }
}
