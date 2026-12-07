//! Which replies `--say` takes for the answer to its own turn.
//!
//! A reply counts when the server did not replay it and it is the probe's
//! turn's: it names the probe's token, or it names none and the last reply
//! that counted was continued. Every other reply is passed over, with its
//! reason, and changes nothing else.
//!
//! Clocks: none. A reply's `seq` and a span's replay count are counts of
//! messages in one subscription span, on no clock; a span starts with each
//! `Said::Listening` for the replies channel, and rows are handed in in the
//! order the link says them. Nothing here is handed a frame, a frame index or
//! a stream key.
//!
//! The replay count is kept from the `Said`s, not read from the link: a pump
//! hands back a batch, and rows of an old span in it are judged after the
//! link has already taken the next span's count. The copy follows the link's
//! own only while the link sets its count nowhere but where it says
//! `Said::Listening` for the channel, and clears it nowhere but where it says
//! `Said::NotListening` for it or asks again for a hold that is not held.

use brain_codec::{Answers, Reply, TurnRef};
use brain_link::Said;

/// Why a reply was passed over, in the order the reasons are tested.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Passed {
    /// No `Said::Listening` for the replies channel has been seen, or a
    /// `Said::NotListening` for it came after the last one.
    HoldNotOpen,
    /// Its `seq` is at or below its span's replay count.
    Replayed,
    /// It names a turn other than the probe's.
    AnotherTurn,
    /// It names no turn and no continuation of the probe's turn is open.
    NoTurn,
}

impl Passed {
    /// Every reason, in the order they are tested; a reason's place here is
    /// its index.
    const ALL: [Passed; 4] = [
        Passed::HoldNotOpen,
        Passed::Replayed,
        Passed::AnotherTurn,
        Passed::NoTurn,
    ];

    fn index(self) -> usize {
        self as usize
    }

    fn describe(self) -> &'static str {
        match self {
            Passed::HoldNotOpen => "with the hold not open",
            Passed::Replayed => "replayed",
            Passed::AnotherTurn => "naming another turn",
            Passed::NoTurn => "naming no turn",
        }
    }
}

/// What one reply is to the probe's turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// It counts and another message follows.
    Continued,
    /// It counts and ends the turn's reply.
    Final,
    Passed(Passed),
}

/// The replies channel's hold and the probe's turn, as `--say` has seen
/// them.
#[derive(Debug)]
pub(crate) struct Own {
    replies: String,
    turn: TurnRef,
    /// The replay count of the hold's current span; `None` before the first
    /// `Said::Listening` and from a `Said::NotListening` to the next.
    replay_count: Option<u32>,
    /// Whether the last reply that counted was continued.
    continuation_open: bool,
    passed: [u64; Passed::ALL.len()],
}

impl Own {
    pub(crate) fn new(replies: String, turn: TurnRef) -> Self {
        Self {
            replies,
            turn,
            replay_count: None,
            continuation_open: false,
            passed: [0; Passed::ALL.len()],
        }
    }

    /// Keeps the replay count from a `Said::Listening` or `Said::NotListening`
    /// naming the replies channel; every other `Said` changes nothing.
    pub(crate) fn hear(&mut self, said: &Said) {
        match said {
            Said::Listening {
                channel,
                replay_count,
                ..
            } if *channel == self.replies => self.replay_count = Some(*replay_count),
            Said::NotListening { channel, .. } if *channel == self.replies => {
                self.replay_count = None;
            }
            _ => {}
        }
    }

    /// What the reply with `seq` on the replies channel is to the probe's
    /// turn. A reply passed over is counted under its reason.
    pub(crate) fn judge(&mut self, seq: u64, reply: &Reply) -> Verdict {
        let verdict = self.verdict(seq, reply);
        match verdict {
            Verdict::Continued => self.continuation_open = true,
            Verdict::Final => self.continuation_open = false,
            Verdict::Passed(reason) => self.passed[reason.index()] += 1,
        }
        verdict
    }

    fn verdict(&self, seq: u64, reply: &Reply) -> Verdict {
        let Some(replay_count) = self.replay_count else {
            return Verdict::Passed(Passed::HoldNotOpen);
        };
        // TODO(replies-hold-replays-retained-rows): the link hands replayed
        // replies on, so the probe reads the span's replay count and the
        // row's `seq` itself; this check follows the link's rule once it has
        // one.
        if seq <= u64::from(replay_count) {
            return Verdict::Passed(Passed::Replayed);
        }
        let ours = match reply.answers() {
            Answers::Named(turn) => *turn == self.turn,
            Answers::Unnamed => self.continuation_open,
        };
        match (ours, reply.answers()) {
            (true, _) if reply.continued() => Verdict::Continued,
            (true, _) => Verdict::Final,
            (false, Answers::Named(_)) => Verdict::Passed(Passed::AnotherTurn),
            (false, Answers::Unnamed) => Verdict::Passed(Passed::NoTurn),
        }
    }

    /// The replies passed over so far, as `; passed over on <CHANNEL>: ` and
    /// each reason with a count above zero; empty when none was.
    pub(crate) fn passed_over(&self) -> String {
        let reasons: Vec<String> = Passed::ALL
            .iter()
            .filter(|reason| self.passed[reason.index()] > 0)
            .map(|reason| format!("{} {}", self.passed[reason.index()], reason.describe()))
            .collect();
        if reasons.is_empty() {
            String::new()
        } else {
            format!("; passed over on {}: {}", self.replies, reasons.join(", "))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use brain_codec::read_reply;

    use super::*;

    const REPLIES: &str = "brenn:pod.replies";
    const OTHER: &str = "brenn:pod.announcements";

    fn own() -> Own {
        Own::new(REPLIES.to_owned(), TurnRef::new("t1").expect("a token"))
    }

    fn listening(channel: &str, replay_count: u32) -> Said {
        Said::Listening {
            route: "pod".to_owned(),
            channel: channel.to_owned(),
            replay_count,
            gap: None,
        }
    }

    fn not_listening(channel: &str) -> Said {
        Said::NotListening {
            route: "pod".to_owned(),
            channel: channel.to_owned(),
            retry_in: Duration::from_secs(30),
            failure: None,
        }
    }

    fn judge(own: &mut Own, seq: u64, text: &str) -> Verdict {
        own.judge(seq, &read_reply(text))
    }

    #[test]
    fn a_reply_at_or_below_the_replay_count_is_replayed_whatever_it_names() {
        let mut own = own();
        own.hear(&listening(REPLIES, 3));
        let replayed = Verdict::Passed(Passed::Replayed);
        assert_eq!(judge(&mut own, 1, "<reply to=\"t1\"/>Noon."), replayed);
        assert_eq!(judge(&mut own, 2, "<reply to=\"t0\"/>Not yours."), replayed);
        assert_eq!(judge(&mut own, 3, "Nameless."), replayed);
        assert_eq!(
            judge(&mut own, 4, "<reply to=\"t1\"/>Noon."),
            Verdict::Final
        );
    }

    #[test]
    fn with_no_listening_seen_a_reply_is_passed_over_as_hold_not_open() {
        let mut own = own();
        assert_eq!(
            judge(&mut own, 5, "<reply to=\"t1\"/>Noon."),
            Verdict::Passed(Passed::HoldNotOpen)
        );
    }

    #[test]
    fn not_listening_closes_the_hold_and_the_next_listening_rebases_it() {
        let mut own = own();
        own.hear(&listening(REPLIES, 1));
        own.hear(&not_listening(REPLIES));
        assert_eq!(
            judge(&mut own, 5, "<reply to=\"t1\"/>Noon."),
            Verdict::Passed(Passed::HoldNotOpen)
        );
        own.hear(&listening(REPLIES, 4));
        assert_eq!(
            judge(&mut own, 3, "<reply to=\"t1\"/>Noon."),
            Verdict::Passed(Passed::Replayed)
        );
        assert_eq!(
            judge(&mut own, 5, "<reply to=\"t1\"/>Noon."),
            Verdict::Final
        );
    }

    #[test]
    fn listening_on_another_channel_changes_nothing() {
        let mut own = own();
        own.hear(&listening(OTHER, 0));
        assert_eq!(
            judge(&mut own, 1, "<reply to=\"t1\"/>Noon."),
            Verdict::Passed(Passed::HoldNotOpen)
        );
        own.hear(&listening(REPLIES, 2));
        own.hear(&not_listening(OTHER));
        own.hear(&listening(OTHER, 0));
        assert_eq!(
            judge(&mut own, 2, "<reply to=\"t1\"/>Noon."),
            Verdict::Passed(Passed::Replayed)
        );
        assert_eq!(
            judge(&mut own, 3, "<reply to=\"t1\"/>Noon."),
            Verdict::Final
        );
    }

    #[test]
    fn a_reply_naming_another_turn_or_none_with_no_continuation_open_is_passed_over() {
        let mut own = own();
        own.hear(&listening(REPLIES, 0));
        assert_eq!(
            judge(&mut own, 1, "<reply to=\"t0\"/>Not yours."),
            Verdict::Passed(Passed::AnotherTurn)
        );
        assert_eq!(
            judge(&mut own, 2, "Nameless."),
            Verdict::Passed(Passed::NoTurn)
        );
    }

    #[test]
    fn an_unnamed_reply_continues_a_continued_reply_to_the_probes_turn() {
        let mut own = own();
        own.hear(&listening(REPLIES, 0));
        assert_eq!(
            judge(&mut own, 1, "<reply to=\"t1\"/>It is<continued/>"),
            Verdict::Continued
        );
        assert_eq!(judge(&mut own, 2, "noon."), Verdict::Final);
    }

    #[test]
    fn the_continuation_stays_open_across_replies_passed_over() {
        let mut own = own();
        own.hear(&listening(REPLIES, 0));
        assert_eq!(
            judge(&mut own, 1, "<reply to=\"t1\"/>It is<continued/>"),
            Verdict::Continued
        );
        assert_eq!(
            judge(&mut own, 2, "<reply to=\"t0\"/>Not yours."),
            Verdict::Passed(Passed::AnotherTurn)
        );
        // The hold comes back with a span that replays two rows.
        own.hear(&listening(REPLIES, 2));
        assert_eq!(
            judge(&mut own, 1, "Stale."),
            Verdict::Passed(Passed::Replayed)
        );
        assert_eq!(judge(&mut own, 3, "noon."), Verdict::Final);
    }

    #[test]
    fn a_continued_reply_then_one_naming_the_probes_turn_both_count() {
        let mut own = own();
        own.hear(&listening(REPLIES, 0));
        assert_eq!(
            judge(&mut own, 1, "<reply to=\"t1\"/>It is<continued/>"),
            Verdict::Continued
        );
        assert_eq!(
            judge(&mut own, 2, "<reply to=\"t1\"/>noon."),
            Verdict::Final
        );
    }

    #[test]
    fn the_passed_over_counts_are_what_was_handed_in() {
        let mut own = own();
        assert_eq!(own.passed_over(), "");
        judge(&mut own, 1, "Early.");
        own.hear(&listening(REPLIES, 2));
        judge(&mut own, 1, "<reply to=\"t1\"/>Stale.");
        judge(&mut own, 2, "Older.");
        judge(&mut own, 3, "<reply to=\"t0\"/>Not yours.");
        judge(&mut own, 4, "Nameless.");
        judge(&mut own, 5, "<reply to=\"t9\"/>Also not yours.");
        assert_eq!(
            own.passed_over(),
            "; passed over on brenn:pod.replies: 1 with the hold not open, 2 replayed, \
             2 naming another turn, 1 naming no turn"
        );
    }

    #[test]
    fn a_reason_with_no_count_is_left_out() {
        let mut own = own();
        own.hear(&listening(REPLIES, 2));
        judge(&mut own, 1, "Stale.");
        judge(&mut own, 2, "Older.");
        assert_eq!(
            own.passed_over(),
            "; passed over on brenn:pod.replies: 2 replayed"
        );
    }
}
