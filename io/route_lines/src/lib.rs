//! The XVF3800's routing around one capture, as event lines.
//!
//! [`check`] reads the routing and the packing and checks a capture's roles
//! against them; [`apply`] checks the roles against a routing it then writes;
//! [`restore`] puts the earlier routing back. Each states what it did on the
//! caller's [`Lines`], in the envelope of [`event_lines`], so that these lines
//! and a capture's go out through one writer, in order:
//!
//! - `routing_read`: the chip's usbfs `node`, the routing read as `op_all`
//!   (twelve numbers), the `packing` read (two numbers, left then right; the
//!   channels in `decided` are decided as stated only when both are 0),
//!   `decided` (channels 0 and 1, each with its `channel`, `slot`, `category`,
//!   `source` and `role`, `null` for a pair with no known role), and
//!   `unchecked_channels`, the channels given a role that the routing does
//!   not decide.
//! - `routing_written`: the routing the board held `before`, the `op_all`
//!   written, and `write_error`, `null` or the write's own error although the
//!   read-back matched.
//! - `routing_refused`: the caller does not capture. `reason` is `not_flex`,
//!   `open`, `read`, `roles` or `write`; `detail` the error's text.
//! - `routing_restored`: the `op_all` put back, and `write_error` as above.
//! - `routing_restore_failed`: the routing held `before`, what it `holds` now
//!   (twelve numbers, or `null` when that read failed), and `detail`. The
//!   failure is also handed to the caller's `unrestored` function, which can
//!   tell it where a closed stdout would not.

use std::fmt;
use std::io::Write;
use std::path::Path;

use audio_input::ChannelRole;
use event_lines::Lines;
use serde::Serialize;
use xvf_routing::channels::{DECIDED, check_roles, decided};
use xvf_routing::{
    ApplyError, NotRestored, OpAll, Packing, RouteError, Routed, Written, read_op_all, read_packing,
};
use xvf3800_ctrl::{ControlRead, ControlTransport};

/// Why the routing stopped a capture, as `routing_refused`'s `reason` states
/// it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RefuseReason {
    /// The card is not the Flex's six-channel USB image, or is not on USB.
    NotFlex,
    /// The chip's usbfs node would not open, or names another device.
    Open,
    /// A read of the chip got no answer, or a status other than done.
    Read,
    /// The roles cannot be checked against the routing, or do not hold.
    Roles,
    /// A routing write did not take, or was refused before it was sent.
    Write,
}

#[derive(Serialize)]
struct RoutingRefused {
    reason: RefuseReason,
    detail: String,
}

#[derive(Serialize)]
struct DecidedLine {
    channel: usize,
    slot: &'static str,
    category: u8,
    source: u8,
    role: Option<String>,
}

#[derive(Serialize)]
struct RoutingRead {
    node: String,
    op_all: OpAll,
    packing: Packing,
    decided: Vec<DecidedLine>,
    unchecked_channels: Vec<usize>,
}

#[derive(Serialize)]
struct RoutingWritten {
    before: OpAll,
    op_all: OpAll,
    write_error: Option<String>,
}

#[derive(Serialize)]
struct RoutingRestored {
    op_all: OpAll,
    write_error: Option<String>,
}

#[derive(Serialize)]
struct RoutingRestoreFailed {
    before: OpAll,
    holds: Option<OpAll>,
    detail: String,
}

/// `routing_refused`: the caller ends without capturing.
pub fn refused<W: Write>(lines: &mut Lines<W>, reason: RefuseReason, detail: &dyn fmt::Display) {
    lines.emit(
        "routing_refused",
        &RoutingRefused {
            reason,
            detail: detail.to_string(),
        },
    );
}

/// Read the routing, then the packing, and write `routing_read`. A failure
/// of either read is `routing_refused` with `read`, and no `routing_read`.
fn read<R: ControlRead, W: Write>(
    reader: &mut R,
    node: &Path,
    roles: &[ChannelRole],
    lines: &mut Lines<W>,
) -> Option<(OpAll, Packing)>
where
    R::Error: fmt::Display,
{
    let read = read_op_all(reader).and_then(|op_all| Ok((op_all, read_packing(reader)?)));
    let (op_all, packing) = match read {
        Ok(read) => read,
        Err(e) => {
            refused(lines, RefuseReason::Read, &e);
            return None;
        }
    };
    let unchecked_channels = (0..roles.len())
        .filter(|c| !DECIDED.iter().any(|&(channel, _)| channel == *c))
        .collect();
    // TODO(xvf-chip-state-read-with-recorder): this line is what is reported of
    // the chip, and it carries the routing and nothing else of its state.
    lines.emit(
        "routing_read",
        &RoutingRead {
            node: node.display().to_string(),
            op_all,
            packing,
            decided: decided(&op_all)
                .iter()
                .map(|d| DecidedLine {
                    channel: d.channel,
                    slot: d.slot.name,
                    category: d.category,
                    source: d.source,
                    role: d.role.as_ref().map(ChannelRole::to_string),
                })
                .collect(),
            unchecked_channels,
        },
    );
    Some((op_all, packing))
}

/// No routing configured: read the routing and the packing, write
/// `routing_read`, and check `roles` against them. The routing read; `None`
/// after `routing_refused` has been written.
pub fn check<R: ControlRead, W: Write>(
    reader: &mut R,
    node: &Path,
    roles: &[ChannelRole],
    lines: &mut Lines<W>,
) -> Option<OpAll>
where
    R::Error: fmt::Display,
{
    let (op_all, packing) = read(reader, node, roles, lines)?;
    match check_roles(&op_all, &packing, roles) {
        Ok(()) => Some(op_all),
        Err(e) => {
            refused(lines, RefuseReason::Roles, &e);
            None
        }
    }
}

/// A routing configured: read the routing and the packing, write
/// `routing_read`, check `roles` against `op_all` and the packing read, then
/// apply `op_all` as [`Routed::apply`] does and write `routing_written`.
///
/// `None` after `routing_refused` has been written: with `read` for a failed
/// read, `roles` for roles that do not hold, and `write` for a routing
/// [`Routed::apply`] would not send or a write that did not take; nothing is
/// written before the roles are checked. A write that did not take is
/// followed by the restore's line, `routing_restored` or
/// `routing_restore_failed`. `unrestored` is given a restore that failed, here
/// or by the guard [`Routed::apply`] returns when it is dropped.
pub fn apply<'t, T: ControlTransport, W: Write>(
    writer: &'t mut T,
    node: &Path,
    op_all: &OpAll,
    roles: &[ChannelRole],
    unrestored: fn(&NotRestored),
    lines: &mut Lines<W>,
) -> Option<Routed<'t, T>>
where
    T::Error: fmt::Display,
{
    let (_, packing) = read(&mut *writer, node, roles, lines)?;
    if let Err(e) = check_roles(op_all, &packing, roles) {
        refused(lines, RefuseReason::Roles, &e);
        return None;
    }
    match Routed::apply(writer, op_all, unrestored) {
        Ok((routed, written)) => {
            lines.emit(
                "routing_written",
                &RoutingWritten {
                    before: *routed.before(),
                    op_all: *op_all,
                    write_error: written.write_error,
                },
            );
            Some(routed)
        }
        Err(ApplyError::Unsent(e)) => {
            let reason = match e {
                RouteError::Read { .. } | RouteError::Status { .. } => RefuseReason::Read,
                RouteError::Invalid(_) | RouteError::NotWritten { .. } => RefuseReason::Write,
            };
            refused(lines, reason, &ApplyError::Unsent(e));
            None
        }
        Err(ApplyError::Failed {
            error,
            before,
            restore,
        }) => {
            refused(lines, RefuseReason::Write, &error);
            restored(lines, before, restore, unrestored);
            None
        }
    }
}

/// Put the earlier routing back as [`Routed::restore`] does, and write
/// `routing_restored` or `routing_restore_failed`, handing a failure to
/// `unrestored` too. `false` when it was not restored.
pub fn restore<T: ControlTransport, W: Write>(
    routed: Routed<'_, T>,
    unrestored: fn(&NotRestored),
    lines: &mut Lines<W>,
) -> bool
where
    T::Error: fmt::Display,
{
    let before = *routed.before();
    restored(lines, before, routed.restore(), unrestored)
}

/// The line for a restore of `before` that came to `outcome`; a failure goes
/// to `unrestored` too.
fn restored<W: Write>(
    lines: &mut Lines<W>,
    before: OpAll,
    outcome: Result<Written, Box<NotRestored>>,
    unrestored: fn(&NotRestored),
) -> bool {
    match outcome {
        Ok(written) => {
            lines.emit(
                "routing_restored",
                &RoutingRestored {
                    op_all: before,
                    write_error: written.write_error,
                },
            );
            true
        }
        Err(not) => {
            lines.emit(
                "routing_restore_failed",
                &RoutingRestoreFailed {
                    before: not.before,
                    holds: not.holds.as_ref().ok().copied(),
                    detail: not.to_string(),
                },
            );
            unrestored(&not);
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::cell::RefCell;
    use xvf_routing::{PACKING_OFF, is_op_all_write};
    use xvf3800_ctrl::{
        AUDIO_MGR_OP_ALL_CMD, AUDIO_MGR_OP_ALL_LABEL, AUDIO_MGR_OP_PACKED_CMD,
        AUDIO_MGR_OP_PACKED_LABEL, STATUS_DONE,
    };

    const AS_FOUND: OpAll = [8, 0, 1, 0, 1, 2, 7, 3, 1, 1, 1, 3];
    const REFERENCE: OpAll = [12, 0, 1, 0, 1, 2, 7, 3, 1, 1, 1, 3];
    const AS_FOUND_ROLES: &str = "beam0,beam1,mic0,mic1,mic2,mic3";
    const REFERENCE_ROLES: &str = "reference,beam1,mic0,mic1,mic2,mic3";

    fn node() -> &'static Path {
        Path::new("/dev/bus/usb/005/005")
    }

    fn roles(text: &str) -> Vec<ChannelRole> {
        text.split(',').map(|r| r.parse().unwrap()).collect()
    }

    fn lines() -> Lines<Vec<u8>> {
        Lines::new("test", Vec::new())
    }

    fn parsed(lines: Lines<Vec<u8>>) -> Vec<Value> {
        String::from_utf8(lines.into_inner())
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).expect("each line is JSON"))
            .collect()
    }

    fn names(events: &[Value]) -> Vec<&str> {
        events
            .iter()
            .map(|e| e["event"].as_str().unwrap())
            .collect()
    }

    fn unreached(not: &NotRestored) {
        panic!("no restore was to fail: {not}");
    }

    thread_local! {
        static TOLD: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    }

    fn record(not: &NotRestored) {
        TOLD.with(|t| t.borrow_mut().push(not.to_string()));
    }

    fn told() -> Vec<String> {
        TOLD.with(|t| t.borrow_mut().drain(..).collect())
    }

    #[derive(Debug)]
    struct ChipError(&'static str);

    impl fmt::Display for ChipError {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(self.0)
        }
    }

    #[derive(Clone, Copy)]
    enum Answer {
        NoAnswer,
        Status(u8),
    }

    /// A chip's `AUDIO_MGR_OP_ALL` and `AUDIO_MGR_OP_PACKED`, with scripted
    /// misbehaviour.
    struct Chip {
        op_all: OpAll,
        packing: Packing,
        /// Reads of this command are answered so, after `good_reads` of it
        /// answered as the register holds.
        bad_read: Option<(u8, Answer)>,
        good_reads: usize,
        /// Writes after this many are reported done and not applied.
        applies: usize,
        /// The status every write is answered with, once applied.
        write_status: u8,
        /// After this many writes every transfer fails.
        gone_after: Option<usize>,
        writes: Vec<OpAll>,
    }

    impl Chip {
        fn new() -> Self {
            Self {
                op_all: AS_FOUND,
                packing: PACKING_OFF,
                bad_read: None,
                good_reads: 0,
                applies: usize::MAX,
                write_status: STATUS_DONE,
                gone_after: None,
                writes: Vec::new(),
            }
        }

        fn gone(&self) -> bool {
            self.gone_after.is_some_and(|n| self.writes.len() >= n)
        }
    }

    impl ControlTransport for Chip {
        type Error = ChipError;

        fn control_read_once(
            &mut self,
            resid: u8,
            cmd: u8,
            payload: &mut [u8],
            _attempt: u32,
        ) -> Result<u8, ChipError> {
            assert_eq!(resid, xvf3800_ctrl::AUDIO_MGR_RESID);
            if self.gone() {
                return Err(ChipError("no such device"));
            }
            let bad = match self.bad_read {
                Some((c, answer)) if c == cmd && self.good_reads == 0 => Some(answer),
                Some((c, _)) if c == cmd => {
                    self.good_reads -= 1;
                    None
                }
                _ => None,
            };
            match bad {
                Some(Answer::NoAnswer) => Err(ChipError("timed out")),
                Some(Answer::Status(s)) => Ok(s),
                None => {
                    match cmd {
                        AUDIO_MGR_OP_ALL_CMD => payload.copy_from_slice(&self.op_all),
                        AUDIO_MGR_OP_PACKED_CMD => payload.copy_from_slice(&self.packing),
                        _ => panic!("read of cmd {cmd}"),
                    }
                    Ok(STATUS_DONE)
                }
            }
        }

        fn control_write_once(
            &mut self,
            resid: u8,
            cmd: u8,
            payload: &[u8],
            _attempt: u32,
        ) -> Result<u8, ChipError> {
            assert!(is_op_all_write(resid, cmd, payload.len()));
            if self.gone() {
                return Err(ChipError("no such device"));
            }
            let op_all: OpAll = payload.try_into().unwrap();
            if self.writes.len() < self.applies {
                self.op_all = op_all;
            }
            self.writes.push(op_all);
            Ok(self.write_status)
        }

        fn delay_ms(&mut self, _ms: u32) {}
    }

    #[test]
    fn a_routing_that_holds_is_read_reported_and_returned() {
        let mut chip = Chip::new();
        let mut out = lines();
        let read = check(&mut chip, node(), &roles(AS_FOUND_ROLES), &mut out);
        assert_eq!(read, Some(AS_FOUND));
        let events = parsed(out);
        assert_eq!(names(&events), ["routing_read"]);
        let e = &events[0];
        assert_eq!(e["node"], "/dev/bus/usb/005/005");
        assert_eq!(e["op_all"], json!(AS_FOUND));
        assert_eq!(e["packing"], json!([0, 0]));
        assert_eq!(
            e["decided"],
            json!([
                {"channel": 0, "slot": "AUDIO_MGR_OP_L_PK0", "category": 8, "source": 0,
                 "role": "beam0"},
                {"channel": 1, "slot": "AUDIO_MGR_OP_R_PK0", "category": 7, "source": 3,
                 "role": "beam1"},
            ])
        );
        assert_eq!(e["unchecked_channels"], json!([2, 3, 4, 5]));
        assert!(chip.writes.is_empty());
    }

    #[test]
    fn roles_the_routing_disagrees_with_are_refused_after_the_read() {
        let mut chip = Chip::new();
        let mut out = lines();
        assert_eq!(
            check(&mut chip, node(), &roles(REFERENCE_ROLES), &mut out),
            None
        );
        let events = parsed(out);
        assert_eq!(names(&events), ["routing_read", "routing_refused"]);
        assert_eq!(events[1]["reason"], "roles");
        let detail = events[1]["detail"].as_str().unwrap();
        assert!(detail.starts_with("channel 0: "), "{detail}");
        assert!(chip.writes.is_empty());
    }

    #[test]
    fn a_pair_with_no_role_is_null_and_refused() {
        let mut chip = Chip::new();
        chip.op_all = [0; 12];
        let mut out = lines();
        assert_eq!(
            check(&mut chip, node(), &roles(AS_FOUND_ROLES), &mut out),
            None
        );
        let events = parsed(out);
        assert_eq!(names(&events), ["routing_read", "routing_refused"]);
        assert_eq!(events[0]["decided"][0]["role"], Value::Null);
        assert_eq!(events[0]["decided"][1]["role"], Value::Null);
        assert_eq!(events[1]["reason"], "roles");
    }

    #[test]
    fn packing_on_is_refused_whatever_the_roles() {
        for packing in [[1, 0], [0, 1]] {
            let mut chip = Chip::new();
            chip.packing = packing;
            let mut out = lines();
            assert_eq!(
                check(&mut chip, node(), &roles(AS_FOUND_ROLES), &mut out),
                None
            );
            let events = parsed(out);
            assert_eq!(names(&events), ["routing_read", "routing_refused"]);
            assert_eq!(events[0]["packing"], json!(packing));
            assert_eq!(events[1]["reason"], "roles");
            let detail = events[1]["detail"].as_str().unwrap();
            assert!(
                detail.starts_with(&format!(
                    "{AUDIO_MGR_OP_PACKED_LABEL} reads {},{}",
                    packing[0], packing[1]
                )),
                "{detail}"
            );
        }
    }

    #[test]
    fn a_failed_read_of_either_register_is_refused_with_no_routing_read() {
        for (cmd, label) in [
            (AUDIO_MGR_OP_ALL_CMD, AUDIO_MGR_OP_ALL_LABEL),
            (AUDIO_MGR_OP_PACKED_CMD, AUDIO_MGR_OP_PACKED_LABEL),
        ] {
            for answer in [Answer::NoAnswer, Answer::Status(0x03)] {
                let refusal = |events: Vec<Value>| {
                    assert_eq!(names(&events), ["routing_refused"]);
                    assert_eq!(events[0]["reason"], "read");
                    let detail = events[0]["detail"].as_str().unwrap().to_owned();
                    assert!(detail.contains(label), "{detail}");
                };

                let mut chip = Chip::new();
                chip.bad_read = Some((cmd, answer));
                let mut out = lines();
                assert_eq!(
                    check(&mut chip, node(), &roles(AS_FOUND_ROLES), &mut out),
                    None
                );
                refusal(parsed(out));

                let mut out = lines();
                assert!(
                    apply(
                        &mut chip,
                        node(),
                        &REFERENCE,
                        &roles(REFERENCE_ROLES),
                        unreached,
                        &mut out,
                    )
                    .is_none()
                );
                refusal(parsed(out));
                assert!(chip.writes.is_empty());
            }
        }
    }

    #[test]
    fn a_routing_is_written_reported_and_put_back() {
        let mut chip = Chip::new();
        let mut out = lines();
        let routed = apply(
            &mut chip,
            node(),
            &REFERENCE,
            &roles(REFERENCE_ROLES),
            unreached,
            &mut out,
        )
        .expect("routed");
        assert_eq!(routed.before(), &AS_FOUND);
        assert!(restore(routed, unreached, &mut out));
        let events = parsed(out);
        assert_eq!(
            names(&events),
            ["routing_read", "routing_written", "routing_restored"]
        );
        assert_eq!(events[0]["op_all"], json!(AS_FOUND));
        assert_eq!(events[0]["decided"][0]["role"], "beam0");
        assert_eq!(events[1]["before"], json!(AS_FOUND));
        assert_eq!(events[1]["op_all"], json!(REFERENCE));
        assert_eq!(events[1]["write_error"], Value::Null);
        assert_eq!(events[2]["op_all"], json!(AS_FOUND));
        assert_eq!(events[2]["write_error"], Value::Null);
        assert_eq!(chip.writes, [REFERENCE, AS_FOUND]);
        assert_eq!(chip.op_all, AS_FOUND);
    }

    #[test]
    fn roles_that_do_not_hold_or_packing_on_are_refused_before_any_write() {
        let mut chip = Chip::new();
        let mut out = lines();
        assert!(
            apply(
                &mut chip,
                node(),
                &REFERENCE,
                &roles(AS_FOUND_ROLES),
                unreached,
                &mut out,
            )
            .is_none()
        );
        let events = parsed(out);
        assert_eq!(names(&events), ["routing_read", "routing_refused"]);
        assert_eq!(events[1]["reason"], "roles");
        assert!(chip.writes.is_empty());

        chip.packing = [1, 1];
        let mut out = lines();
        assert!(
            apply(
                &mut chip,
                node(),
                &REFERENCE,
                &roles(REFERENCE_ROLES),
                unreached,
                &mut out,
            )
            .is_none()
        );
        let events = parsed(out);
        assert_eq!(names(&events), ["routing_read", "routing_refused"]);
        assert_eq!(events[1]["reason"], "roles");
        assert!(chip.writes.is_empty());
    }

    #[test]
    fn a_routing_in_force_that_could_not_be_put_back_is_refused_before_any_write() {
        let mut chip = Chip::new();
        chip.op_all[10] = 13;
        let mut out = lines();
        assert!(
            apply(
                &mut chip,
                node(),
                &REFERENCE,
                &roles(REFERENCE_ROLES),
                unreached,
                &mut out,
            )
            .is_none()
        );
        let events = parsed(out);
        assert_eq!(names(&events), ["routing_read", "routing_refused"]);
        assert_eq!(events[1]["reason"], "write");
        assert_eq!(
            events[1]["detail"],
            "nothing was written: invalid routing: AUDIO_MGR_OP_R_PK2: category 13 is above 12"
        );
        assert!(chip.writes.is_empty());
    }

    #[test]
    fn a_write_that_does_not_take_is_refused_and_put_back() {
        let mut chip = Chip::new();
        chip.applies = 0;
        let mut out = lines();
        assert!(
            apply(
                &mut chip,
                node(),
                &REFERENCE,
                &roles(REFERENCE_ROLES),
                unreached,
                &mut out,
            )
            .is_none()
        );
        let events = parsed(out);
        assert_eq!(
            names(&events),
            ["routing_read", "routing_refused", "routing_restored"]
        );
        assert_eq!(events[1]["reason"], "write");
        assert_eq!(
            events[1]["detail"],
            format!(
                "{AUDIO_MGR_OP_ALL_LABEL} reads 8,0,1,0,1,2,7,3,1,1,1,3 after a write of \
                 12,0,1,0,1,2,7,3,1,1,1,3; the write reported no error"
            )
        );
        assert_eq!(events[2]["op_all"], json!(AS_FOUND));
        assert_eq!(chip.writes, [REFERENCE, AS_FOUND]);
    }

    #[test]
    fn a_write_that_does_not_take_on_a_board_that_is_gone_is_not_put_back() {
        let mut chip = Chip::new();
        chip.gone_after = Some(1);
        let mut out = lines();
        assert!(
            apply(
                &mut chip,
                node(),
                &REFERENCE,
                &roles(REFERENCE_ROLES),
                record,
                &mut out,
            )
            .is_none()
        );
        let events = parsed(out);
        assert_eq!(
            names(&events),
            ["routing_read", "routing_refused", "routing_restore_failed"]
        );
        assert_eq!(events[1]["reason"], "write");
        assert_eq!(events[2]["before"], json!(AS_FOUND));
        assert_eq!(events[2]["holds"], Value::Null);
        let detail = events[2]["detail"].as_str().unwrap();
        assert!(detail.starts_with("ROUTING NOT RESTORED: "), "{detail}");
        assert_eq!(told(), [detail]);
    }

    #[test]
    fn a_restore_that_fails_is_reported_with_what_the_board_holds() {
        let mut chip = Chip::new();
        chip.applies = 1;
        let mut out = lines();
        let routed = apply(
            &mut chip,
            node(),
            &REFERENCE,
            &roles(REFERENCE_ROLES),
            unreached,
            &mut out,
        )
        .expect("routed");
        assert!(!restore(routed, record, &mut out));
        let events = parsed(out);
        assert_eq!(
            names(&events),
            ["routing_read", "routing_written", "routing_restore_failed"]
        );
        assert_eq!(events[2]["before"], json!(AS_FOUND));
        assert_eq!(events[2]["holds"], json!(REFERENCE));
        let detail = events[2]["detail"].as_str().unwrap();
        assert!(
            detail.starts_with(&format!(
                "ROUTING NOT RESTORED: {AUDIO_MGR_OP_ALL_LABEL} holds 12,0,1,0,1,2,7,3,1,1,1,3; \
                 it held 8,0,1,0,1,2,7,3,1,1,1,3 before;"
            )),
            "{detail}"
        );
        assert_eq!(told(), [detail]);
        assert_eq!(chip.writes, [REFERENCE, AS_FOUND, AS_FOUND]);
    }

    #[test]
    fn a_restore_that_fails_is_told_even_when_no_line_can_be_written() {
        struct Closed;
        impl Write for Closed {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                Err(std::io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let mut chip = Chip::new();
        chip.applies = 1;
        let mut out = Lines::new("test", Closed);
        let routed = apply(
            &mut chip,
            node(),
            &REFERENCE,
            &roles(REFERENCE_ROLES),
            unreached,
            &mut out,
        )
        .expect("routed");
        assert!(!restore(routed, record, &mut out));
        let told = told();
        assert_eq!(told.len(), 1);
        assert!(
            told[0].starts_with("ROUTING NOT RESTORED: ")
                && told[0].ends_with("a power cycle returns the board to its stored routing"),
            "{}",
            told[0]
        );
    }

    #[test]
    fn a_failed_read_by_the_write_itself_is_refused_as_a_read_before_any_write() {
        for answer in [Answer::NoAnswer, Answer::Status(0x03)] {
            let mut chip = Chip::new();
            chip.bad_read = Some((AUDIO_MGR_OP_ALL_CMD, answer));
            chip.good_reads = 1;
            let mut out = lines();
            assert!(
                apply(
                    &mut chip,
                    node(),
                    &REFERENCE,
                    &roles(REFERENCE_ROLES),
                    unreached,
                    &mut out,
                )
                .is_none()
            );
            let events = parsed(out);
            assert_eq!(names(&events), ["routing_read", "routing_refused"]);
            assert_eq!(events[1]["reason"], "read");
            let detail = events[1]["detail"].as_str().unwrap();
            assert!(detail.starts_with("nothing was written: "), "{detail}");
            assert!(detail.contains(AUDIO_MGR_OP_ALL_LABEL), "{detail}");
            assert!(chip.writes.is_empty());
        }
    }

    #[test]
    fn a_write_error_under_a_matching_read_back_is_reported_on_both_lines() {
        let mut chip = Chip::new();
        chip.write_status = 0x03;
        let mut out = lines();
        let routed = apply(
            &mut chip,
            node(),
            &REFERENCE,
            &roles(REFERENCE_ROLES),
            unreached,
            &mut out,
        )
        .expect("routed");
        assert!(restore(routed, unreached, &mut out));
        let events = parsed(out);
        assert_eq!(
            names(&events),
            ["routing_read", "routing_written", "routing_restored"]
        );
        assert_eq!(events[1]["write_error"], "status 0x03 after 1 attempt(s)");
        assert_eq!(events[2]["write_error"], "status 0x03 after 1 attempt(s)");
        assert_eq!(chip.writes, [REFERENCE, AS_FOUND]);
    }

    #[test]
    fn a_refusal_names_its_reason_in_snake_case() {
        let mut out = lines();
        for reason in [
            RefuseReason::NotFlex,
            RefuseReason::Open,
            RefuseReason::Read,
            RefuseReason::Roles,
            RefuseReason::Write,
        ] {
            refused(&mut out, reason, &"why");
        }
        let events = parsed(out);
        let reasons: Vec<&str> = events
            .iter()
            .map(|e| e["reason"].as_str().unwrap())
            .collect();
        assert_eq!(reasons, ["not_flex", "open", "read", "roles", "write"]);
        assert!(events.iter().all(|e| e["event"] == "routing_refused"));
        assert!(events.iter().all(|e| e["detail"] == "why"));
    }
}
