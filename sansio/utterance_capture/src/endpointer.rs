//! The endpointer: a state machine over speech probabilities that says where
//! a run of speech begins and ends.
//!
//! Three states:
//!
//! ```text
//! Idle   --P>=onset for onset_frames-------------> Speech (start = onset run's start - preroll)
//! Speech --P<release for release_frames----------> Ended   (Endpoint::Ended, End::Speech)
//! Speech --span end - start >= max_utterance------> Idle    (Endpoint::Ended, End::Capped)
//! Ended  --P>=onset-------------------------------> Speech  (Endpoint::Resumed, same start)
//! Ended  --continuation_frames with no resume-----> Idle    (Endpoint::Final)
//! any    --reset()--------------------------------> Idle
//! ```
//!
//! # Clocks
//!
//! Every span handed to one [`Endpointer`] is frames of one stream's clock in
//! one epoch, handed in order with none missing; it holds no stream key and
//! compares none, and is handed no clock and no epoch. Every index it reports
//! (a run's span, [`Endpointer::speaking`]) is a frame index of that clock,
//! and every length it reads from [`Rule`] is a count of frames of that
//! clock, a duration only at its nominal rate. Where frames are missing it
//! does not measure across them: a span that does not continue the last is
//! refused and nothing changes, and its caller states the discontinuity with
//! [`Endpointer::reset`], which drops whatever was in progress. A
//! probability is on no clock.

use brenn_stage::{Cursor, Span, SpanError, saved};

use crate::Rule;

/// What a probability ended or continued.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Endpoint {
    /// A run of speech ended: `run` is its frames, from its start less the
    /// preroll to the end of its last probability at or above `release`, or
    /// to the cap.
    Ended {
        /// The run's frames.
        run: Span,
        /// Why it ended.
        end: End,
    },
    /// Speech resumed within the continuation of a run that had ended: the
    /// run continues from its old start.
    Resumed,
    /// The continuation of a run that ended by [`End::Speech`] ran out with
    /// no resume: the run is final.
    Final,
}

/// Why a run of speech ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// Probabilities below `release` for `release_frames`. The machine then
    /// waits `continuation_frames` for speech to resume.
    Speech,
    /// The run reached `max_utterance_frames`. The machine is idle at once,
    /// and speech that goes on begins a fresh run.
    Capped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// No speech; `onset_from` is the start of the onset run building, if any.
    Idle { onset_from: Option<u64> },
    /// Speech from `start`; `end` is the end of the last probability at or
    /// above `release`.
    Speech { start: u64, end: u64 },
    /// A run from `start` ended by [`End::Speech`] at the end of the
    /// probability ending at `at`; waiting for a continuation.
    Ended { start: u64, at: u64 },
}

const IDLE: State = State::Idle { onset_from: None };

/// The endpointer's state: a value its caller owns, plain data, `Copy`, and
/// allocating nothing. A copy continues exactly as the original would.
///
/// It reads its figures from the [`Rule`] handed on every call and keeps its
/// place in its input with a `brenn_stage` [`Cursor`]: the first span after
/// [`Endpointer::new`] or [`Endpointer::reset`] anchors it, and a later span
/// that does not start where the last ended is refused. See the module's
/// **Clocks**.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Endpointer {
    state: State,
    cursor: Cursor,
}

impl Default for Endpointer {
    fn default() -> Self {
        Self::new()
    }
}

impl Endpointer {
    /// An idle machine whose next span anchors it.
    pub const fn new() -> Self {
        Self {
            state: IDLE,
            cursor: Cursor::new(),
        }
    }

    /// Whether [`probability`](Endpointer::probability) would take `span`:
    /// [`SpanError::NotContinuous`] where it does not start where the last
    /// one ended, unless the machine is new or was
    /// [`reset`](Endpointer::reset) since. Changes nothing.
    pub fn check(&self, span: Span) -> Result<(), SpanError> {
        self.cursor.check(span)
    }

    /// Takes the probability `p` that `span` holds speech, and says what it
    /// ended or continued, if anything. `p` is compared with the rule's
    /// thresholds and is not checked: the caller hands it a finite value in
    /// `[0, 1]`.
    ///
    /// Refuses with [`SpanError::NotContinuous`], changing nothing, a span
    /// that does not start where the last one ended, unless the machine is
    /// new or was [`reset`](Endpointer::reset) since.
    pub fn probability(
        &mut self,
        rule: &Rule,
        span: Span,
        p: f32,
    ) -> Result<Option<Endpoint>, SpanError> {
        self.cursor.check(span)?;
        self.cursor.advance(span);
        let figures = rule.figures();
        let (state, endpoint) = match self.state {
            State::Idle { onset_from } => {
                if p >= figures.onset {
                    let from = onset_from.unwrap_or(span.start());
                    if span.end().saturating_sub(from) >= figures.onset_frames {
                        let start = from.saturating_sub(figures.preroll_frames);
                        let speech = State::Speech {
                            start,
                            end: span.end(),
                        };
                        (speech, None)
                    } else {
                        let building = State::Idle {
                            onset_from: Some(from),
                        };
                        (building, None)
                    }
                } else {
                    (IDLE, None)
                }
            }
            State::Speech { start, end } => {
                if span.end().saturating_sub(start) >= figures.max_utterance_frames {
                    let run = Span::new(start, span.end()).expect("a run starts before it ends");
                    let ended = Endpoint::Ended {
                        run,
                        end: End::Capped,
                    };
                    (IDLE, Some(ended))
                } else if p >= figures.release {
                    let speech = State::Speech {
                        start,
                        end: span.end(),
                    };
                    (speech, None)
                } else if span.end().saturating_sub(end) >= figures.release_frames {
                    let run = Span::new(start, end).expect("a run starts before it ends");
                    let ended = Endpoint::Ended {
                        run,
                        end: End::Speech,
                    };
                    let waiting = State::Ended {
                        start,
                        at: span.end(),
                    };
                    (waiting, Some(ended))
                } else {
                    (self.state, None)
                }
            }
            State::Ended { start, at } => {
                if p >= figures.onset {
                    let speech = State::Speech {
                        start,
                        end: span.end(),
                    };
                    (speech, Some(Endpoint::Resumed))
                } else if span.end().saturating_sub(at) >= figures.continuation_frames {
                    (IDLE, Some(Endpoint::Final))
                } else {
                    (self.state, None)
                }
            }
        };
        self.state = state;
        Ok(endpoint)
    }

    /// The start of the speech now running: `None` when idle, an onset run
    /// building included, and `None` while waiting for a continuation, whose
    /// speech has ended.
    pub fn speaking(&self) -> Option<u64> {
        match self.state {
            State::Speech { start, .. } => Some(start),
            State::Idle { .. } | State::Ended { .. } => None,
        }
    }

    /// Whether nothing is in flight: idle, with no onset run building.
    pub fn idle(&self) -> bool {
        matches!(self.state, State::Idle { onset_from: None })
    }

    /// States a discontinuity, for any frames the machine will not be given:
    /// a loss, a break, a new epoch. Returns to idle from any state, dropping
    /// a speech run, a continuation wait or a building onset run, so speech
    /// after it begins with a fresh onset and resumes nothing; the next span
    /// may start anywhere.
    pub fn reset(&mut self) {
        self.state = IDLE;
        self.cursor.lost();
    }

    /// Appends the machine's state to `put`: which of its three states it is
    /// in with that state's indices, and its cursor. It allocates nothing
    /// where `put`'s vector has room.
    ///
    /// Clocks: the indices saved are frames of the clock of the stream it
    /// was handed, in that epoch; the bytes name neither.
    pub fn save(&self, put: &mut saved::Put<'_>) {
        put.mark(ENDPOINTER_MARK);
        match self.state {
            State::Idle { onset_from } => {
                put.u8(0);
                put.option(onset_from, saved::Put::u64);
            }
            State::Speech { start, end } => {
                put.u8(1);
                put.u64(start);
                put.u64(end);
            }
            State::Ended { start, at } => {
                put.u8(2);
                put.u64(start);
                put.u64(at);
            }
        }
        self.cursor.save(put);
    }

    /// Restores a state [`Endpointer::save`] saved. Refuses, changing
    /// nothing, another mark, a state tag it has no state for, a run that
    /// ends before it starts, and bytes that end early.
    ///
    /// Clocks: its caller answers for handing it next the probability of the
    /// same stream, in the same epoch, that starts where the saved machine's
    /// last ended, or for calling [`Endpointer::reset`] first.
    pub fn restore(&mut self, take: &mut saved::Take<'_>) -> Result<(), saved::Refused> {
        let mut ahead = take.clone();
        ahead.mark(ENDPOINTER_MARK)?;
        let run = saved::Refused::Value {
            what: "endpointer's run",
        };
        let state = match ahead.u8()? {
            0 => State::Idle {
                onset_from: ahead.option("onset run", saved::Take::u64)?,
            },
            1 => {
                let (start, end) = (ahead.u64()?, ahead.u64()?);
                if end < start {
                    return Err(run);
                }
                State::Speech { start, end }
            }
            2 => {
                let (start, at) = (ahead.u64()?, ahead.u64()?);
                if at < start {
                    return Err(run);
                }
                State::Ended { start, at }
            }
            _ => {
                return Err(saved::Refused::Value {
                    what: "endpointer's state",
                });
            }
        };
        let mut cursor = Cursor::new();
        cursor.restore(&mut ahead)?;
        *take = ahead;
        *self = Endpointer { state, cursor };
        Ok(())
    }
}

/// [`Endpointer`]'s mark in saved bytes.
const ENDPOINTER_MARK: u32 = u32::from_le_bytes(*b"ept1");

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Figures;

    const CHUNK: u64 = 512;

    /// Short figures so tests stay compact: onset two chunks, release three,
    /// continuation four, preroll 100 frames, cap twenty chunks.
    fn rule() -> Rule {
        Rule::new(
            Figures {
                onset: 0.5,
                release: 0.35,
                onset_frames: 2 * CHUNK,
                release_frames: 3 * CHUNK,
                continuation_frames: 4 * CHUNK,
                preroll_frames: 100,
                max_utterance_frames: 20 * CHUNK,
                ..Figures::PORTED
            },
            None,
        )
        .unwrap()
    }

    fn chunk(i: u64) -> Span {
        Span::from_len(i * CHUNK, CHUNK).unwrap()
    }

    /// Feeds `probs` as consecutive chunks from chunk `first`, returning each
    /// endpoint with the chunk that said it.
    fn feed_from(ep: &mut Endpointer, first: u64, probs: &[f32]) -> Vec<(u64, Endpoint)> {
        let rule = rule();
        let mut out = Vec::new();
        for (i, &p) in probs.iter().enumerate() {
            let i = first + i as u64;
            if let Some(e) = ep.probability(&rule, chunk(i), p).unwrap() {
                out.push((i, e));
            }
        }
        out
    }

    fn feed(ep: &mut Endpointer, probs: &[f32]) -> Vec<(u64, Endpoint)> {
        feed_from(ep, 0, probs)
    }

    fn ended(start: u64, end: u64, why: End) -> Endpoint {
        Endpoint::Ended {
            run: Span::new(start, end).unwrap(),
            end: why,
        }
    }

    #[test]
    fn a_building_onset_run_is_not_idle() {
        let mut ep = Endpointer::new();
        assert!(ep.idle());
        feed(&mut ep, &[0.9]);
        assert_eq!(ep.speaking(), None, "the run is still building");
        assert!(!ep.idle(), "but the speech that began is visible");
        feed_from(&mut ep, 1, &[0.1]);
        assert!(ep.idle(), "and gone once it lapses");
    }

    #[test]
    fn onset_then_end() {
        let mut ep = Endpointer::new();
        // Chunk 0 high, 1 low resets, 2 and 3 high: speech from chunk 2's
        // start less the preroll. Chunks 4 to 6 low: the run ends at chunk
        // 3's end, said on chunk 6.
        let events = feed(&mut ep, &[0.9, 0.1, 0.9, 0.9, 0.1, 0.1, 0.1]);
        assert_eq!(
            events,
            vec![(6, ended(2 * CHUNK - 100, 4 * CHUNK, End::Speech))]
        );
        assert!(!ep.idle(), "waiting for a continuation");
        assert_eq!(ep.speaking(), None);
    }

    #[test]
    fn a_release_run_is_reset_by_speech() {
        let mut ep = Endpointer::new();
        let events = feed(&mut ep, &[0.9, 0.9, 0.1, 0.1, 0.9, 0.1, 0.1, 0.1]);
        assert_eq!(events, vec![(7, ended(0, 5 * CHUNK, End::Speech))]);
    }

    #[test]
    fn the_cap_ends_a_run_and_the_next_onset_starts_fresh() {
        let mut ep = Endpointer::new();
        let cap = 20 * CHUNK;
        let mut caps = Vec::new();
        for i in 0..45 {
            if let Some(e) = ep.probability(&rule(), chunk(i), 0.9).unwrap() {
                caps.push(e);
                assert_eq!(ep.speaking(), None, "a cap leaves the machine idle");
            }
        }
        assert_eq!(
            caps,
            vec![
                ended(0, cap, End::Capped),
                // The fresh onset at `cap` reaches back one preroll.
                ended(cap - 100, 2 * cap, End::Capped),
            ]
        );
    }

    #[test]
    fn a_resume_keeps_the_start() {
        let mut ep = Endpointer::new();
        let probs = [0.9, 0.9, 0.1, 0.1, 0.1, 0.9, 0.9, 0.1, 0.1, 0.1];
        let events = feed(&mut ep, &probs);
        assert_eq!(
            events,
            vec![
                (4, ended(0, 2 * CHUNK, End::Speech)),
                (5, Endpoint::Resumed),
                (9, ended(0, 7 * CHUNK, End::Speech)),
            ]
        );
    }

    #[test]
    fn the_continuation_running_out_is_final() {
        let mut ep = Endpointer::new();
        let probs = [0.9, 0.9, 0.1, 0.1, 0.1, 0.1, 0.1, 0.1, 0.1];
        let events = feed(&mut ep, &probs);
        assert_eq!(
            events,
            vec![(4, ended(0, 2 * CHUNK, End::Speech)), (8, Endpoint::Final)]
        );
        assert!(ep.idle());
    }

    #[test]
    fn reset_drops_a_run() {
        let mut ep = Endpointer::new();
        feed(&mut ep, &[0.9, 0.9]);
        assert_eq!(ep.speaking(), Some(0));
        ep.reset();
        assert!(ep.idle());
        let events = feed_from(&mut ep, 100, &[0.9, 0.9, 0.1, 0.1, 0.1]);
        assert_eq!(
            events,
            vec![(104, ended(100 * CHUNK - 100, 102 * CHUNK, End::Speech))],
            "a fresh run, nothing of the old"
        );
    }

    #[test]
    fn a_span_that_does_not_continue_is_refused_and_changes_nothing() {
        let mut ep = Endpointer::new();
        feed(&mut ep, &[0.9, 0.9]);
        let before = ep;
        assert_eq!(
            ep.probability(&rule(), chunk(3), 0.1),
            Err(SpanError::NotContinuous {
                expected: 2 * CHUNK,
                got: 3 * CHUNK
            })
        );
        assert_eq!(ep, before);
        let mut twin = before;
        let events = feed_from(&mut ep, 2, &[0.1, 0.1, 0.1]);
        assert_eq!(events, feed_from(&mut twin, 2, &[0.1, 0.1, 0.1]));
        assert_eq!(events, vec![(4, ended(0, 2 * CHUNK, End::Speech))]);
    }

    #[test]
    fn after_reset_a_span_starting_anywhere_is_taken() {
        let mut ep = Endpointer::new();
        feed(&mut ep, &[0.9, 0.9]);
        ep.reset();
        assert_eq!(ep.probability(&rule(), chunk(1), 0.1), Ok(None));
        ep.reset();
        assert_eq!(ep.probability(&rule(), chunk(1000), 0.1), Ok(None));
    }

    #[test]
    fn the_ported_figures_give_the_legacy_chunk_counts() {
        let rule = Rule::new(Figures::PORTED, None).unwrap();
        let mut ep = Endpointer::new();
        let mut events = Vec::new();
        let mut push = |ep: &mut Endpointer, i: u64, p: f32| {
            if let Some(e) = ep.probability(&rule, chunk(i), p).unwrap() {
                events.push((i, e));
            }
        };
        // Three chunks onset; eight end the run; thirty-one make it final.
        for i in 0..3 {
            push(&mut ep, i, 0.9);
        }
        assert_eq!(ep.speaking(), Some(0));
        for i in 3..3 + 8 + 31 {
            push(&mut ep, i, 0.1);
        }
        assert_eq!(
            events,
            vec![
                (10, ended(0, 3 * CHUNK, End::Speech)),
                (41, Endpoint::Final)
            ]
        );
    }

    fn saved_bytes(ep: &Endpointer) -> Vec<u8> {
        let mut out = Vec::new();
        ep.save(&mut saved::Put::new(&mut out));
        out
    }

    #[test]
    fn a_restored_machine_continues_as_the_saved_one_in_each_state() {
        let probs = [
            0.9, 0.1, 0.9, 0.9, 0.9, 0.1, 0.1, 0.1, 0.1, 0.9, 0.1, 0.1, 0.1, 0.1,
        ];
        let mut whole = Endpointer::new();
        let events = feed(&mut whole, &probs);
        assert!(events.len() >= 3, "{events:?}");
        for cut in 0..probs.len() {
            let mut ep = Endpointer::new();
            feed(&mut ep, &probs[..cut]);
            let bytes = saved_bytes(&ep);
            let mut back = Endpointer::new();
            let mut take = saved::Take::new(&bytes);
            back.restore(&mut take).unwrap();
            take.finish().unwrap();
            assert_eq!(saved_bytes(&back), bytes);
            let rest = &probs[cut..];
            assert_eq!(
                feed_from(&mut back, cut as u64, rest),
                feed_from(&mut ep, cut as u64, rest),
                "after a restore at {cut}"
            );
        }
    }

    #[test]
    fn restore_refuses_a_bad_state_and_an_inverted_run_changing_nothing() {
        let mut ep = Endpointer::new();
        feed(&mut ep, &[0.9, 0.9]);
        let bytes = saved_bytes(&ep);
        let mut tag = bytes.clone();
        tag[4] = 3;
        let mut inverted = bytes.clone();
        inverted[5..13].copy_from_slice(&u64::MAX.to_le_bytes());
        let mut ended_early = Vec::new();
        {
            let mut put = saved::Put::new(&mut ended_early);
            put.mark(ENDPOINTER_MARK);
            put.u8(2);
            put.u64(10 * CHUNK);
            put.u64(10 * CHUNK - 1);
            Cursor::new().save(&mut put);
        }
        let mut target = Endpointer::new();
        feed(&mut target, &[0.9]);
        let before = target;
        for (bad, what) in [
            (&tag, "endpointer's state"),
            (&inverted, "endpointer's run"),
            (&ended_early, "endpointer's run"),
        ] {
            let mut take = saved::Take::new(bad);
            assert_eq!(
                target.restore(&mut take),
                Err(saved::Refused::Value { what })
            );
            assert_eq!(take.left(), bad.len());
            assert_eq!(target, before);
        }
    }
}
