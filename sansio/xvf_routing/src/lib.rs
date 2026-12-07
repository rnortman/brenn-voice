//! The output routing of the XVF3800, `AUDIO_MGR_OP_ALL`, over any control
//! transport.
//!
//! - [`read_op_all`], [`write_op_all`]: the routing register read, and written
//!   then read back.
//! - [`Routed`]: a routing in force, holding what the board held before it, put
//!   back by [`Routed::restore`] or on drop.
//! - [`read_packing`]: `AUDIO_MGR_OP_PACKED`, the condition under which
//!   [`channels`] knows what a slot decides.
//! - [`is_op_all_write`]: the one write this library sends.
//! - [`bytes`], [`parse_bytes`]: a routing as text and back.
//! - [`channels`]: what the routing says each capture channel of the reSpeaker
//!   Flex's six-channel USB image carries, and the routing worked out from the
//!   roles given for channels 0 and 1.
//!
//! Nothing here sends `SAVE_CONFIGURATION`, `CLEAR_CONFIGURATION` or `REBOOT`:
//! every write is volatile, and a power cycle returns the board to its stored
//! routing.

use std::fmt;

use xvf3800_ctrl::{
    AUDIO_MGR_OP_ALL_CMD, AUDIO_MGR_OP_ALL_LABEL, AUDIO_MGR_OP_ALL_READ_LEN,
    AUDIO_MGR_OP_PACKED_CMD, AUDIO_MGR_OP_PACKED_LABEL, AUDIO_MGR_PAIR_READ_LEN, AUDIO_MGR_RESID,
    ControlRead, ControlTransport, OP_ALL_SLOTS, STATUS_DONE, USB_RETRY, control_write,
    state::{RegisterRead, read_one},
};

pub mod channels;

/// The twelve bytes of `AUDIO_MGR_OP_ALL`: six (category, source) pairs in the
/// order of [`OP_ALL_SLOTS`].
pub type OpAll = [u8; AUDIO_MGR_OP_ALL_READ_LEN];

/// The highest output category the vendor's User Guide lists (Table 10.4).
pub const MAX_CATEGORY: u8 = 12;

/// The highest source within a category the vendor's User Guide lists
/// (Table 10.4).
pub const MAX_SOURCE: u8 = 5;

/// The two bytes of `AUDIO_MGR_OP_PACKED`: whether the left output, then the
/// right, is packed.
pub type Packing = [u8; AUDIO_MGR_PAIR_READ_LEN];

/// `AUDIO_MGR_OP_PACKED` with packing off on both sides.
pub const PACKING_OFF: Packing = [0, 0];

/// Whether a write is the one this library sends: [`AUDIO_MGR_OP_ALL_READ_LEN`]
/// bytes to `AUDIO_MGR_OP_ALL`.
pub fn is_op_all_write(resid: u8, cmd: u8, len: usize) -> bool {
    resid == AUDIO_MGR_RESID && cmd == AUDIO_MGR_OP_ALL_CMD && len == AUDIO_MGR_OP_ALL_READ_LEN
}

/// A routing read or write that did not end with the board holding what was
/// asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteError {
    /// The routing is outside the range the vendor's guide states; nothing was
    /// sent.
    Invalid(String),
    /// A read got no answer.
    Read {
        register: &'static str,
        error: String,
        refused: bool,
    },
    /// A read was answered with a status other than done.
    Status {
        register: &'static str,
        status: u8,
        attempts: u32,
    },
    /// The read-back after a write is not what was written. `write` is the
    /// write's own failure, if it reported one.
    NotWritten {
        wrote: OpAll,
        read: OpAll,
        write: Option<String>,
    },
}

impl fmt::Display for RouteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(why) => write!(f, "invalid routing: {why}"),
            Self::Read {
                register,
                error,
                refused,
            } => write!(
                f,
                "{register}: no answer: {error} (declined by the device: {refused})"
            ),
            Self::Status {
                register,
                status,
                attempts,
            } => write!(
                f,
                "{register}: status {status:#04x} after {attempts} attempt(s)"
            ),
            Self::NotWritten { wrote, read, write } => {
                write!(
                    f,
                    "{AUDIO_MGR_OP_ALL_LABEL} reads {} after a write of {}",
                    bytes(read),
                    bytes(wrote)
                )?;
                match write {
                    Some(e) => write!(f, "; the write reported: {e}"),
                    None => write!(f, "; the write reported no error"),
                }
            }
        }
    }
}

impl std::error::Error for RouteError {}

/// Bytes as the command line takes them: decimal, comma-separated.
pub fn bytes(b: &[u8]) -> String {
    b.iter().map(u8::to_string).collect::<Vec<_>>().join(",")
}

/// A routing from exactly twelve comma-separated decimal bytes, as [`bytes`]
/// writes it: digits only, and no leading zero. The range of each byte is
/// [`validate`]'s to check.
pub fn parse_bytes(text: &str) -> Result<OpAll, String> {
    let values = text
        .split(',')
        .map(|v| {
            let canonical = !v.is_empty()
                && v.bytes().all(|b| b.is_ascii_digit())
                && (v == "0" || !v.starts_with('0'));
            canonical
                .then(|| v.parse::<u8>().ok())
                .flatten()
                .ok_or_else(|| format!("{v:?} is not a decimal byte"))
        })
        .collect::<Result<Vec<u8>, String>>()?;
    values.as_slice().try_into().map_err(|_| {
        format!(
            "{} values; {AUDIO_MGR_OP_ALL_READ_LEN} are required",
            values.len()
        )
    })
}

/// Refuse a routing with a category above [`MAX_CATEGORY`] or a source above
/// [`MAX_SOURCE`] in any slot.
pub fn validate(op_all: &OpAll) -> Result<(), RouteError> {
    for (slot, &[category, source]) in OP_ALL_SLOTS.iter().zip(op_all.as_chunks::<2>().0) {
        if category > MAX_CATEGORY {
            return Err(RouteError::Invalid(format!(
                "{}: category {category} is above {MAX_CATEGORY}",
                slot.name
            )));
        }
        if source > MAX_SOURCE {
            return Err(RouteError::Invalid(format!(
                "{}: source {source} is above {MAX_SOURCE}",
                slot.name
            )));
        }
    }
    Ok(())
}

fn read_register<T: ControlRead>(
    transport: &mut T,
    register: &'static str,
    cmd: u8,
    payload: &mut [u8],
) -> Result<(), RouteError>
where
    T::Error: fmt::Display,
{
    match read_one(transport, USB_RETRY, AUDIO_MGR_RESID, cmd, payload) {
        RegisterRead::Done => Ok(()),
        RegisterRead::Status { status, attempts } => Err(RouteError::Status {
            register,
            status,
            attempts,
        }),
        RegisterRead::Declined(e) => Err(RouteError::Read {
            register,
            error: e.to_string(),
            refused: true,
        }),
        RegisterRead::Failed(e) => Err(RouteError::Read {
            register,
            error: e.to_string(),
            refused: false,
        }),
    }
}

/// Read `AUDIO_MGR_OP_ALL`.
pub fn read_op_all<T: ControlRead>(transport: &mut T) -> Result<OpAll, RouteError>
where
    T::Error: fmt::Display,
{
    let mut op_all = [0u8; AUDIO_MGR_OP_ALL_READ_LEN];
    read_register(
        transport,
        AUDIO_MGR_OP_ALL_LABEL,
        AUDIO_MGR_OP_ALL_CMD,
        &mut op_all,
    )?;
    Ok(op_all)
}

/// Read `AUDIO_MGR_OP_PACKED`. Nothing in this library writes it.
pub fn read_packing<T: ControlRead>(transport: &mut T) -> Result<Packing, RouteError>
where
    T::Error: fmt::Display,
{
    let mut packing = [0u8; AUDIO_MGR_PAIR_READ_LEN];
    read_register(
        transport,
        AUDIO_MGR_OP_PACKED_LABEL,
        AUDIO_MGR_OP_PACKED_CMD,
        &mut packing,
    )?;
    Ok(packing)
}

/// What [`write_op_all`] found when the read-back matched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Written {
    /// The write's own failure, reported although the board reads what was
    /// written.
    pub write_error: Option<String>,
}

/// Validate `op_all`, write it to `AUDIO_MGR_OP_ALL`, read the register back,
/// and fail unless it reads `op_all`.
///
/// The read-back decides: a write whose transfer reported an error but whose
/// read-back matches succeeds, with the error in [`Written::write_error`]; a
/// write the transfer reported done but whose read-back differs fails.
pub fn write_op_all<T: ControlTransport>(
    transport: &mut T,
    op_all: &OpAll,
) -> Result<Written, RouteError>
where
    T::Error: fmt::Display,
{
    validate(op_all)?;
    let write_error = match control_write(
        transport,
        USB_RETRY,
        AUDIO_MGR_RESID,
        AUDIO_MGR_OP_ALL_CMD,
        op_all,
    ) {
        Ok((STATUS_DONE, _)) => None,
        Ok((status, attempts)) => Some(format!("status {status:#04x} after {attempts} attempt(s)")),
        Err(e) => Some(format!(
            "{e} (declined by the device: {})",
            <T as ControlTransport>::refused(&e)
        )),
    };
    let read = read_op_all(transport)?;
    if read == *op_all {
        Ok(Written { write_error })
    } else {
        Err(RouteError::NotWritten {
            wrote: *op_all,
            read,
            write: write_error,
        })
    }
}

/// A restore of the earlier routing that failed twice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotRestored {
    /// What the board held before the write.
    pub before: OpAll,
    /// What it reads now, or why that read failed.
    pub holds: Result<OpAll, RouteError>,
    /// The second restore attempt's failure.
    pub error: RouteError,
}

impl fmt::Display for NotRestored {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ROUTING NOT RESTORED: {AUDIO_MGR_OP_ALL_LABEL} holds ")?;
        match &self.holds {
            Ok(now) => f.write_str(&bytes(now))?,
            Err(e) => write!(f, "unknown ({e})")?,
        }
        write!(
            f,
            "; it held {} before; the restore failed: {}; a power cycle returns the board to \
             its stored routing",
            bytes(&self.before),
            self.error
        )
    }
}

impl std::error::Error for NotRestored {}

/// Why [`Routed::apply`] produced no guard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplyError {
    /// Nothing was written: the routing is invalid, or the read of the routing
    /// in force failed.
    Unsent(RouteError),
    /// The write did not take. The earlier routing, `before`, was put back, or
    /// was not.
    Failed {
        error: RouteError,
        before: OpAll,
        restore: Result<Written, Box<NotRestored>>,
    },
}

impl fmt::Display for ApplyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsent(e) => write!(f, "nothing was written: {e}"),
            Self::Failed {
                error,
                restore: Ok(_),
                ..
            } => write!(f, "{error}; the earlier routing was put back"),
            Self::Failed {
                error,
                restore: Err(not),
                ..
            } => write!(f, "{error}; {not}"),
        }
    }
}

impl std::error::Error for ApplyError {}

/// A routing written to the board, and what it held before.
///
/// [`Routed::restore`] writes the earlier routing back and returns the result;
/// a guard dropped without it does the same and hands a failure to the
/// `unrestored` function given to [`Routed::apply`]. Either way a restore that
/// fails is tried once more.
pub struct Routed<'a, T: ControlTransport>
where
    T::Error: fmt::Display,
{
    transport: &'a mut T,
    before: OpAll,
    restored: bool,
    unrestored: fn(&NotRestored),
}

impl<'a, T: ControlTransport> Routed<'a, T>
where
    T::Error: fmt::Display,
{
    /// Validate `op_all`, read the routing in force, then write `op_all` as
    /// [`write_op_all`] does. A routing in force that [`validate`] refuses
    /// could not be written back, so it refuses the apply before anything is
    /// written.
    ///
    /// A write that fails after the earlier routing was read is restored as
    /// [`Routed::restore`] restores it, and the outcome is in
    /// [`ApplyError::Failed`]. `unrestored` is called only when the guard
    /// returned is dropped without [`Routed::restore`] and both attempts at
    /// putting the earlier routing back fail.
    pub fn apply(
        transport: &'a mut T,
        op_all: &OpAll,
        unrestored: fn(&NotRestored),
    ) -> Result<(Self, Written), ApplyError> {
        validate(op_all).map_err(ApplyError::Unsent)?;
        let before = read_op_all(transport).map_err(ApplyError::Unsent)?;
        validate(&before).map_err(ApplyError::Unsent)?;
        let guard = Self {
            transport,
            before,
            restored: false,
            unrestored,
        };
        match write_op_all(&mut *guard.transport, op_all) {
            Ok(written) => Ok((guard, written)),
            Err(error) => Err(ApplyError::Failed {
                error,
                before,
                restore: guard.restore(),
            }),
        }
    }

    /// The routing the board held before [`Routed::apply`] wrote.
    pub fn before(&self) -> &OpAll {
        &self.before
    }

    /// Write the earlier routing back as [`write_op_all`] does, once more if
    /// that fails, and return the last attempt's result.
    pub fn restore(mut self) -> Result<Written, Box<NotRestored>> {
        self.put_back()
    }

    /// Up to two attempts at writing the earlier routing back.
    fn put_back(&mut self) -> Result<Written, Box<NotRestored>> {
        self.restored = true;
        write_op_all(&mut *self.transport, &self.before)
            .or_else(|_| write_op_all(&mut *self.transport, &self.before))
            .map_err(|error| {
                Box::new(NotRestored {
                    before: self.before,
                    holds: read_op_all(&mut *self.transport),
                    error,
                })
            })
    }
}

impl<T: ControlTransport> Drop for Routed<'_, T>
where
    T::Error: fmt::Display,
{
    fn drop(&mut self) {
        if !self.restored
            && let Err(not) = self.put_back()
        {
            (self.unrestored)(&not);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use xvf3800_ctrl::{
        APPLICATION_SERVICER_RESID, AUDIO_MGR_OP_PACKED_CMD, AUDIO_MGR_OP_R_CMD, REBOOT_CMD,
    };

    const BASELINE: OpAll = [8, 0, 1, 0, 1, 2, 7, 3, 1, 1, 1, 3];

    #[test]
    fn a_category_above_12_or_a_source_above_5_is_refused() {
        assert_eq!(validate(&BASELINE), Ok(()));
        assert_eq!(validate(&[12, 5, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]), Ok(()));
        let mut high_category = BASELINE;
        high_category[6] = 13;
        let err = validate(&high_category).expect_err("category 13");
        assert_eq!(
            err.to_string(),
            "invalid routing: AUDIO_MGR_OP_R_PK0: category 13 is above 12"
        );
        let mut high_source = BASELINE;
        high_source[11] = 6;
        let err = validate(&high_source).expect_err("source 6");
        assert_eq!(
            err.to_string(),
            "invalid routing: AUDIO_MGR_OP_R_PK2: source 6 is above 5"
        );
    }

    #[test]
    fn the_op_all_write_is_the_only_write_allowed() {
        assert!(is_op_all_write(AUDIO_MGR_RESID, AUDIO_MGR_OP_ALL_CMD, 12));
        for (resid, cmd, len) in [
            (APPLICATION_SERVICER_RESID, AUDIO_MGR_OP_ALL_CMD, 12),
            (APPLICATION_SERVICER_RESID, REBOOT_CMD, 12),
            (AUDIO_MGR_RESID, AUDIO_MGR_OP_R_CMD, 12),
            (AUDIO_MGR_RESID, AUDIO_MGR_OP_PACKED_CMD, 2),
            (AUDIO_MGR_RESID, AUDIO_MGR_OP_ALL_CMD, 11),
            (AUDIO_MGR_RESID, AUDIO_MGR_OP_ALL_CMD, 13),
        ] {
            assert!(!is_op_all_write(resid, cmd, len), "{resid}/{cmd}/{len}");
        }
    }

    #[test]
    fn exactly_twelve_decimal_bytes_parse() {
        assert_eq!(
            parse_bytes("8,0,12,0,1,2,7,3,1,1,1,3"),
            Ok([8, 0, 12, 0, 1, 2, 7, 3, 1, 1, 1, 3])
        );
        for bad in [
            "8,0,1,0,1,2,7,3,1,1,1",
            "8,0,1,0,1,2,7,3,1,1,1,3,0",
            "8,0,1,0,1,2,7,3,1,1,1,256",
            "8,0,1,0,1,2,7,3,1,1,1,-1",
            "8,0,1,0,1,2,7,3,1,1,1,",
            "0x8,0,1,0,1,2,7,3,1,1,1,3",
            "+8,0,1,0,1,2,7,3,1,1,1,3",
            "08,0,1,0,1,2,7,3,1,1,1,3",
            "8,00,1,0,1,2,7,3,1,1,1,3",
            "8, 0,1,0,1,2,7,3,1,1,1,3",
        ] {
            assert!(parse_bytes(bad).is_err(), "{bad:?}");
        }
        assert_eq!(
            parse_bytes("8,0,1,0,1,2,7,3,1,1,1"),
            Err("11 values; 12 are required".into())
        );
        assert_eq!(
            parse_bytes("8,0,1,0,1,2,7,3,1,1,1,256"),
            Err("\"256\" is not a decimal byte".into())
        );
        assert_eq!(
            parse_bytes("+8,0,1,0,1,2,7,3,1,1,1,3"),
            Err("\"+8\" is not a decimal byte".into())
        );
    }

    #[test]
    fn parsing_is_the_inverse_of_bytes() {
        for op_all in [
            BASELINE,
            ROUTED,
            [0; 12],
            [12, 5, 12, 5, 12, 5, 12, 5, 12, 5, 12, 5],
            [255; 12],
        ] {
            assert_eq!(parse_bytes(&bytes(&op_all)), Ok(op_all));
        }
    }

    #[derive(Debug)]
    struct BoardError(&'static str);

    impl fmt::Display for BoardError {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(self.0)
        }
    }

    /// A board's `AUDIO_MGR_OP_ALL` and `AUDIO_MGR_OP_PACKED`, with scripted
    /// misbehaviour.
    struct Board {
        op_all: OpAll,
        packing: Packing,
        /// Writes are reported and not applied.
        ignores_writes: bool,
        /// The next write alone is reported and not applied.
        ignores_next_write: bool,
        /// Every write reports this error, whether or not it is applied.
        write_error: Option<&'static str>,
        /// The status every write is answered with, when it reports no error.
        write_status: u8,
        /// Every read fails with this error.
        read_error: Option<&'static str>,
        /// The status every read is answered with.
        read_status: u8,
        writes: Vec<OpAll>,
    }

    impl Board {
        fn new() -> Self {
            Self {
                op_all: BASELINE,
                packing: PACKING_OFF,
                ignores_writes: false,
                ignores_next_write: false,
                write_error: None,
                write_status: STATUS_DONE,
                read_error: None,
                read_status: STATUS_DONE,
                writes: Vec::new(),
            }
        }
    }

    impl ControlTransport for Board {
        type Error = BoardError;

        fn control_read_once(
            &mut self,
            resid: u8,
            cmd: u8,
            payload: &mut [u8],
            _attempt: u32,
        ) -> Result<u8, BoardError> {
            assert_eq!(resid, AUDIO_MGR_RESID);
            assert!(
                cmd == AUDIO_MGR_OP_ALL_CMD || cmd == AUDIO_MGR_OP_PACKED_CMD,
                "cmd {cmd}"
            );
            if let Some(e) = self.read_error {
                return Err(BoardError(e));
            }
            if cmd == AUDIO_MGR_OP_ALL_CMD {
                payload.copy_from_slice(&self.op_all);
            } else {
                payload.copy_from_slice(&self.packing);
            }
            Ok(self.read_status)
        }

        fn control_write_once(
            &mut self,
            resid: u8,
            cmd: u8,
            payload: &[u8],
            _attempt: u32,
        ) -> Result<u8, BoardError> {
            assert!(is_op_all_write(resid, cmd, payload.len()));
            let op_all: OpAll = payload.try_into().unwrap();
            self.writes.push(op_all);
            if !self.ignores_writes && !self.ignores_next_write {
                self.op_all = op_all;
            }
            self.ignores_next_write = false;
            match self.write_error {
                Some(e) => Err(BoardError(e)),
                None => Ok(self.write_status),
            }
        }

        fn delay_ms(&mut self, _ms: u32) {}

        fn refused(err: &BoardError) -> bool {
            err.0 == STALLED
        }
    }

    /// The error a [`Board`] reports as the device declining the request.
    const STALLED: &str = "stalled";

    const ROUTED: OpAll = [8, 0, 12, 0, 1, 2, 7, 3, 1, 1, 1, 3];

    #[test]
    fn the_packing_is_read_left_then_right() {
        let mut board = Board::new();
        assert_eq!(read_packing(&mut board), Ok(PACKING_OFF));
        board.packing = [0, 1];
        assert_eq!(read_packing(&mut board), Ok([0, 1]));
        assert!(board.writes.is_empty());
    }

    #[test]
    fn a_packing_read_that_fails_names_its_register() {
        let mut board = Board::new();
        board.read_status = 0x03;
        assert_eq!(
            read_packing(&mut board),
            Err(RouteError::Status {
                register: AUDIO_MGR_OP_PACKED_LABEL,
                status: 0x03,
                attempts: 1
            })
        );

        let mut board = Board::new();
        board.read_error = Some("timed out");
        let err = read_packing(&mut board).expect_err("no answer");
        assert_eq!(
            err,
            RouteError::Read {
                register: AUDIO_MGR_OP_PACKED_LABEL,
                error: "timed out".into(),
                refused: false
            }
        );
        assert_eq!(
            err.to_string(),
            "AUDIO_MGR_OP_PACKED (resid 35 cmd 13): no answer: timed out \
             (declined by the device: false)"
        );
    }

    #[test]
    fn a_read_the_device_declines_says_so() {
        let mut board = Board::new();
        board.read_error = Some(STALLED);
        let err = read_op_all(&mut board).expect_err("declined");
        assert_eq!(
            err,
            RouteError::Read {
                register: AUDIO_MGR_OP_ALL_LABEL,
                error: STALLED.into(),
                refused: true
            }
        );
        assert!(
            err.to_string()
                .ends_with("no answer: stalled (declined by the device: true)"),
            "{err}"
        );
    }

    #[test]
    fn a_write_whose_read_back_differs_fails_with_both_values() {
        let mut board = Board::new();
        board.ignores_writes = true;
        let err = write_op_all(&mut board, &ROUTED).expect_err("ignored");
        assert_eq!(
            err,
            RouteError::NotWritten {
                wrote: ROUTED,
                read: BASELINE,
                write: None
            }
        );
        assert_eq!(
            err.to_string(),
            "AUDIO_MGR_OP_ALL (resid 35 cmd 23) reads 8,0,1,0,1,2,7,3,1,1,1,3 after a write of \
             8,0,12,0,1,2,7,3,1,1,1,3; the write reported no error"
        );
    }

    #[test]
    fn a_write_whose_read_back_matches_passes_under_a_reported_transfer_error() {
        let mut board = Board::new();
        board.write_error = Some("timed out");
        let written = write_op_all(&mut board, &ROUTED).expect("the board reads what was written");
        assert_eq!(
            written.write_error.as_deref(),
            Some("timed out (declined by the device: false)")
        );
        assert_eq!(board.op_all, ROUTED);
    }

    #[test]
    fn a_write_answered_with_a_status_other_than_done_is_judged_by_its_read_back() {
        let mut board = Board::new();
        board.write_status = 0x03;
        let written = write_op_all(&mut board, &ROUTED).expect("the board reads what was written");
        assert_eq!(
            written.write_error.as_deref(),
            Some("status 0x03 after 1 attempt(s)")
        );

        let mut board = Board::new();
        board.write_status = 0x03;
        board.ignores_writes = true;
        let err = write_op_all(&mut board, &ROUTED).expect_err("ignored");
        assert_eq!(
            err,
            RouteError::NotWritten {
                wrote: ROUTED,
                read: BASELINE,
                write: Some("status 0x03 after 1 attempt(s)".into())
            }
        );
        assert!(
            err.to_string()
                .ends_with("; the write reported: status 0x03 after 1 attempt(s)"),
            "{err}"
        );
    }

    #[test]
    fn a_failed_read_refuses_the_routing_before_anything_is_written() {
        let mut board = Board::new();
        board.read_status = 0x03;
        let err = Routed::apply(&mut board, &ROUTED, record)
            .err()
            .expect("unanswered");
        assert_eq!(
            err,
            ApplyError::Unsent(RouteError::Status {
                register: AUDIO_MGR_OP_ALL_LABEL,
                status: 0x03,
                attempts: 1
            })
        );
        assert!(board.writes.is_empty());

        let mut board = Board::new();
        board.read_error = Some("timed out");
        let err = Routed::apply(&mut board, &ROUTED, record)
            .err()
            .expect("no answer");
        assert!(
            matches!(err, ApplyError::Unsent(RouteError::Read { register, refused: false, .. })
                if register == AUDIO_MGR_OP_ALL_LABEL),
            "{err:?}"
        );
        assert!(board.writes.is_empty());
        assert!(warned().is_empty());
    }

    #[test]
    fn an_invalid_routing_is_never_sent() {
        let mut board = Board::new();
        let mut bad = ROUTED;
        bad[0] = 200;
        assert!(matches!(
            write_op_all(&mut board, &bad),
            Err(RouteError::Invalid(_))
        ));
        assert!(matches!(
            Routed::apply(&mut board, &bad, record).err(),
            Some(ApplyError::Unsent(RouteError::Invalid(_)))
        ));
        assert!(board.writes.is_empty());
    }

    #[test]
    fn a_routing_in_force_that_could_not_be_put_back_is_never_replaced() {
        let mut board = Board::new();
        board.op_all[6] = 13;
        assert_eq!(
            Routed::apply(&mut board, &ROUTED, record).err(),
            Some(ApplyError::Unsent(RouteError::Invalid(
                "AUDIO_MGR_OP_R_PK0: category 13 is above 12".into()
            )))
        );
        let mut board = Board::new();
        board.op_all[11] = 6;
        assert_eq!(
            Routed::apply(&mut board, &ROUTED, record).err(),
            Some(ApplyError::Unsent(RouteError::Invalid(
                "AUDIO_MGR_OP_R_PK2: source 6 is above 5".into()
            )))
        );
        assert!(board.writes.is_empty());
        assert!(warned().is_empty());
    }

    thread_local! {
        static WARNED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    }

    fn record(not: &NotRestored) {
        WARNED.with(|w| w.borrow_mut().push(not.to_string()));
    }

    fn warned() -> Vec<String> {
        WARNED.with(|w| w.borrow_mut().drain(..).collect())
    }

    #[test]
    fn restore_writes_back_what_the_board_held() {
        let mut board = Board::new();
        let (routed, written) = Routed::apply(&mut board, &ROUTED, record).expect("applied");
        assert_eq!(written.write_error, None);
        assert_eq!(routed.before(), &BASELINE);
        routed.restore().expect("restored");
        assert_eq!(board.op_all, BASELINE);
        assert_eq!(board.writes, [ROUTED, BASELINE]);
        assert!(warned().is_empty());
    }

    #[test]
    fn a_dropped_guard_restores() {
        let mut board = Board::new();
        {
            let _routed = Routed::apply(&mut board, &ROUTED, record).expect("applied");
        }
        assert_eq!(board.op_all, BASELINE);
        assert_eq!(board.writes, [ROUTED, BASELINE]);
        assert!(warned().is_empty());
    }

    #[test]
    fn a_restore_whose_read_back_differs_is_reported_with_what_the_board_held() {
        let mut board = Board::new();
        let (routed, _) = Routed::apply(&mut board, &ROUTED, record).expect("applied");
        routed.transport.ignores_writes = true;
        let not = routed.restore().expect_err("ignored");
        assert!(
            matches!(not.error, RouteError::NotWritten { .. }),
            "{not:?}"
        );
        assert_eq!(not.before, BASELINE);
        assert_eq!(not.holds, Ok(ROUTED));
        assert_eq!(board.writes, [ROUTED, BASELINE, BASELINE]);
        let line = not.to_string();
        assert!(
            line.starts_with(
                "ROUTING NOT RESTORED: AUDIO_MGR_OP_ALL (resid 35 cmd 23) holds \
                 8,0,12,0,1,2,7,3,1,1,1,3; it held 8,0,1,0,1,2,7,3,1,1,1,3 before;"
            ),
            "{line}"
        );
        assert!(
            line.ends_with("; a power cycle returns the board to its stored routing"),
            "{line}"
        );
        assert!(warned().is_empty());

        let mut board = Board::new();
        {
            let (routed, _) = Routed::apply(&mut board, &ROUTED, record).expect("applied");
            routed.transport.ignores_writes = true;
        }
        assert_eq!(board.writes, [ROUTED, BASELINE, BASELINE]);
        let lines = warned();
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(
            lines[0].starts_with("ROUTING NOT RESTORED: "),
            "{}",
            lines[0]
        );
    }

    #[test]
    fn a_restore_that_fails_once_is_tried_again() {
        let mut board = Board::new();
        let (routed, _) = Routed::apply(&mut board, &ROUTED, record).expect("applied");
        routed.transport.ignores_next_write = true;
        routed.restore().expect("restored on the second attempt");
        assert_eq!(board.op_all, BASELINE);
        assert_eq!(board.writes, [ROUTED, BASELINE, BASELINE]);
        assert!(warned().is_empty());

        let mut board = Board::new();
        {
            let (routed, _) = Routed::apply(&mut board, &ROUTED, record).expect("applied");
            routed.transport.ignores_next_write = true;
        }
        assert_eq!(board.op_all, BASELINE);
        assert_eq!(board.writes, [ROUTED, BASELINE, BASELINE]);
        assert!(warned().is_empty());
    }

    #[test]
    fn a_restore_whose_reads_fail_reports_the_routing_held_as_unknown() {
        let mut board = Board::new();
        let (routed, _) = Routed::apply(&mut board, &ROUTED, record).expect("applied");
        routed.transport.read_error = Some("timed out");
        let not = routed.restore().expect_err("no read-back");
        assert!(matches!(not.error, RouteError::Read { .. }), "{not:?}");
        assert!(
            matches!(&not.holds, Err(RouteError::Read { register, .. })
                if *register == AUDIO_MGR_OP_ALL_LABEL),
            "{not:?}"
        );
        let line = not.to_string();
        assert!(
            line.starts_with(
                "ROUTING NOT RESTORED: AUDIO_MGR_OP_ALL (resid 35 cmd 23) holds unknown (\
                 AUDIO_MGR_OP_ALL (resid 35 cmd 23): no answer: timed out"
            ),
            "{line}"
        );
        assert!(warned().is_empty());
    }

    #[test]
    fn a_failed_apply_restores_what_the_board_held() {
        let mut board = Board::new();
        // The board takes the write but mangles it: the read-back differs, and
        // the earlier routing is put back.
        struct Mangling(Board);
        impl ControlTransport for Mangling {
            type Error = BoardError;
            fn control_read_once(
                &mut self,
                resid: u8,
                cmd: u8,
                payload: &mut [u8],
                attempt: u32,
            ) -> Result<u8, BoardError> {
                ControlTransport::control_read_once(&mut self.0, resid, cmd, payload, attempt)
            }
            fn control_write_once(
                &mut self,
                resid: u8,
                cmd: u8,
                payload: &[u8],
                attempt: u32,
            ) -> Result<u8, BoardError> {
                let status = self.0.control_write_once(resid, cmd, payload, attempt)?;
                if payload != BASELINE {
                    self.0.op_all[0] = 0;
                }
                Ok(status)
            }
            fn delay_ms(&mut self, _ms: u32) {}
        }
        board.op_all = BASELINE;
        let mut mangling = Mangling(board);
        let err = Routed::apply(&mut mangling, &ROUTED, record)
            .err()
            .expect("mangled");
        assert!(
            matches!(
                err,
                ApplyError::Failed {
                    error: RouteError::NotWritten { .. },
                    before: BASELINE,
                    restore: Ok(_)
                }
            ),
            "{err:?}"
        );
        assert_eq!(mangling.0.op_all, BASELINE);
        assert_eq!(mangling.0.writes, [ROUTED, BASELINE]);
        assert!(warned().is_empty());
    }

    #[test]
    fn a_failed_apply_whose_restore_fails_says_so() {
        let mut board = Board::new();
        board.write_error = Some("unplugged");
        struct Dying(Board);
        impl ControlTransport for Dying {
            type Error = BoardError;
            fn control_read_once(
                &mut self,
                resid: u8,
                cmd: u8,
                payload: &mut [u8],
                attempt: u32,
            ) -> Result<u8, BoardError> {
                ControlTransport::control_read_once(&mut self.0, resid, cmd, payload, attempt)
            }
            fn control_write_once(
                &mut self,
                resid: u8,
                cmd: u8,
                payload: &[u8],
                attempt: u32,
            ) -> Result<u8, BoardError> {
                // The first write lands and is mangled; the board is gone
                // before any later transfer.
                let first = self.0.writes.is_empty();
                let result = self.0.control_write_once(resid, cmd, payload, attempt);
                if first {
                    self.0.op_all[0] = 0;
                    self.0.read_error = None;
                } else {
                    self.0.read_error = Some("unplugged");
                }
                result
            }
            fn delay_ms(&mut self, _ms: u32) {}
        }
        let mut dying = Dying(board);
        let err = Routed::apply(&mut dying, &ROUTED, record)
            .err()
            .expect("gone");
        let ApplyError::Failed {
            error,
            before,
            restore: Err(not),
        } = &err
        else {
            panic!("expected a failed restore, got {err:?}");
        };
        assert!(matches!(error, RouteError::NotWritten { .. }), "{error:?}");
        assert_eq!(*before, BASELINE);
        assert_eq!(not.before, BASELINE);
        assert!(matches!(not.holds, Err(RouteError::Read { .. })), "{not:?}");
        assert!(
            err.to_string().contains("; ROUTING NOT RESTORED: "),
            "{err}"
        );
        assert!(warned().is_empty());
    }
}
