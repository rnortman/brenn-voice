//! Which replies `--say` takes for the answer to its own turn.
//!
//! The link hands on a reply only where it is neither possibly replayed nor
//! older than its lifetime, and says `Said::Refused` of the others. A reply
//! the link hands on counts when it is the probe's turn's: it names the
//! probe's token, or it names none and the last reply that counted was
//! continued. Every other reply is passed over, with its reason, and changes
//! nothing else; a refusal on the replies channel is counted under its
//! reason.
//!
//! Clocks: none. Nothing here is handed a frame, a frame index, a stream key
//! or a clock reading; replies are judged in the order the link says them.

use brain_codec::{Answers, Reply, TurnRef};
use brain_link::{Refusal, Said};

/// Why a reply was passed over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Passed {
    /// The link refused it as possibly replayed.
    Replayed,
    /// The link refused it as older than its lifetime.
    Expired,
    /// It names a turn other than the probe's.
    AnotherTurn,
    /// It names no turn and no continuation of the probe's turn is open.
    NoTurn,
}

impl Passed {
    /// Every reason, in the order they are told; a reason's place here is
    /// its index.
    const ALL: [Passed; 4] = [
        Passed::Replayed,
        Passed::Expired,
        Passed::AnotherTurn,
        Passed::NoTurn,
    ];

    fn index(self) -> usize {
        self as usize
    }

    fn describe(self) -> &'static str {
        match self {
            Passed::Replayed => "replayed",
            Passed::Expired => "expired",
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

/// The probe's turn, and what was passed over on its replies channel.
#[derive(Debug)]
pub(crate) struct Own {
    replies: String,
    turn: TurnRef,
    /// Whether the last reply that counted was continued.
    continuation_open: bool,
    passed: [u64; Passed::ALL.len()],
}

impl Own {
    pub(crate) fn new(replies: String, turn: TurnRef) -> Self {
        Self {
            replies,
            turn,
            continuation_open: false,
            passed: [0; Passed::ALL.len()],
        }
    }

    /// Counts a `Said::Refused` on the replies channel under its reason;
    /// every other `Said` changes nothing.
    pub(crate) fn hear(&mut self, said: &Said) {
        if let Said::Refused { origin, reason, .. } = said
            && origin.channel == self.replies
        {
            let passed = match reason {
                Refusal::Replayed => Passed::Replayed,
                Refusal::Expired => Passed::Expired,
            };
            self.passed[passed.index()] += 1;
        }
    }

    /// What a reply the link handed on is to the probe's turn. A reply passed
    /// over is counted under its reason.
    pub(crate) fn judge(&mut self, reply: &Reply) -> Verdict {
        let verdict = self.verdict(reply);
        match verdict {
            Verdict::Continued => self.continuation_open = true,
            Verdict::Final => self.continuation_open = false,
            Verdict::Passed(reason) => self.passed[reason.index()] += 1,
        }
        verdict
    }

    fn verdict(&self, reply: &Reply) -> Verdict {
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

    use brain_codec::{Kind, Origin, read_reply};

    use super::*;

    const REPLIES: &str = "brenn:pod.replies";
    const OTHER: &str = "brenn:pod.announcements";

    fn own() -> Own {
        Own::new(REPLIES.to_owned(), TurnRef::new("t1").expect("a token"))
    }

    fn refused(channel: &str, text: &str, reason: Refusal) -> Said {
        Said::Refused {
            route: "pod".to_owned(),
            kind: Kind::Reply,
            reply: read_reply(text),
            origin: Origin {
                channel: channel.to_owned(),
                message_id: "m".to_owned(),
                published_unix_ms: 0,
                released_unix_ms: None,
                body: text.to_owned(),
            },
            seq: 1,
            dropped: 0,
            reason,
            age: Duration::ZERO,
            lifetime: Duration::from_secs(5),
        }
    }

    fn judge(own: &mut Own, text: &str) -> Verdict {
        own.judge(&read_reply(text))
    }

    #[test]
    fn a_replayed_reply_is_passed_over_through_the_links_refusal_and_counted() {
        let mut own = own();
        own.hear(&refused(
            REPLIES,
            "<reply to=\"t1\"/>Noon.",
            Refusal::Replayed,
        ));
        own.hear(&refused(REPLIES, "Stale.", Refusal::Expired));
        own.hear(&refused(OTHER, "Elsewhere.", Refusal::Replayed));
        assert_eq!(
            own.passed_over(),
            "; passed over on brenn:pod.replies: 1 replayed, 1 expired"
        );
        assert_eq!(judge(&mut own, "<reply to=\"t1\"/>Noon."), Verdict::Final);
    }

    #[test]
    fn a_reply_naming_another_turn_or_none_with_no_continuation_open_is_passed_over() {
        let mut own = own();
        assert_eq!(
            judge(&mut own, "<reply to=\"t0\"/>Not yours."),
            Verdict::Passed(Passed::AnotherTurn)
        );
        assert_eq!(
            judge(&mut own, "Nameless."),
            Verdict::Passed(Passed::NoTurn)
        );
    }

    #[test]
    fn an_unnamed_reply_continues_a_continued_reply_to_the_probes_turn() {
        let mut own = own();
        assert_eq!(
            judge(&mut own, "<reply to=\"t1\"/>It is<continued/>"),
            Verdict::Continued
        );
        assert_eq!(judge(&mut own, "noon."), Verdict::Final);
    }

    #[test]
    fn the_continuation_stays_open_across_replies_passed_over() {
        let mut own = own();
        assert_eq!(
            judge(&mut own, "<reply to=\"t1\"/>It is<continued/>"),
            Verdict::Continued
        );
        assert_eq!(
            judge(&mut own, "<reply to=\"t0\"/>Not yours."),
            Verdict::Passed(Passed::AnotherTurn)
        );
        own.hear(&refused(REPLIES, "Stale.", Refusal::Replayed));
        assert_eq!(judge(&mut own, "noon."), Verdict::Final);
    }

    #[test]
    fn a_continued_reply_then_one_naming_the_probes_turn_both_count() {
        let mut own = own();
        assert_eq!(
            judge(&mut own, "<reply to=\"t1\"/>It is<continued/>"),
            Verdict::Continued
        );
        assert_eq!(judge(&mut own, "<reply to=\"t1\"/>noon."), Verdict::Final);
    }

    #[test]
    fn the_passed_over_counts_are_what_was_handed_in() {
        let mut own = own();
        assert_eq!(own.passed_over(), "");
        own.hear(&refused(REPLIES, "Early.", Refusal::Replayed));
        own.hear(&refused(REPLIES, "Older.", Refusal::Replayed));
        judge(&mut own, "<reply to=\"t0\"/>Not yours.");
        judge(&mut own, "Nameless.");
        judge(&mut own, "<reply to=\"t9\"/>Also not yours.");
        assert_eq!(
            own.passed_over(),
            "; passed over on brenn:pod.replies: 2 replayed, 2 naming another turn, \
             1 naming no turn"
        );
    }
}
