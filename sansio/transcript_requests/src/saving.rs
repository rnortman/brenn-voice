//! The requests saved to bytes and restored from them, by the rules of
//! `brenn_stage::saved`.

use std::collections::VecDeque;

use brenn_stage::{Addressed, saved};
use transcript::{Confidence, Failure, FailureKind, Transcript};
use utterance_capture::Utterance;

use crate::{Answer, Request, Requests, State};

/// [`Requests`]' mark in saved bytes.
pub(crate) const REQUESTS_MARK: u32 = u32::from_le_bytes(*b"trq2");

impl Requests {
    /// Appends the requests outstanding to `put`: their count, then each
    /// one's address, utterance and state, in the order asked, and for one
    /// in hand or due its answer: a transcript's text and confidence, or a
    /// failure's kind and detail.
    ///
    /// **Clocks:** each address names its own stream and epoch, those its
    /// utterance was said in; nothing else saved is of a clock.
    pub fn save(&self, put: &mut saved::Put<'_>) {
        put.mark(REQUESTS_MARK);
        put.usize(self.requests.len());
        for request in &self.requests {
            put.address(request.utterance.address);
            request.utterance.body.save(put);
            put.u8(match request.state {
                State::Unsettled => 0,
                State::Unmade => 1,
                State::InHand => 2,
                State::Settled => 3,
                State::Forgone => 4,
                State::Due => 5,
            });
            if let Some(answer) = &request.answer {
                save_answer(answer, put);
            }
        }
    }

    /// Restores a state [`Requests::save`] saved, in place of the requests
    /// held. Refuses, changing nothing, another mark, a state tag no request
    /// has, an answer's tag or failure kind it does not know, a confidence
    /// [`Confidence::new`] refuses, a request unsettled, unmade or in hand
    /// that is not the last, one in hand or due with a request ahead of it
    /// that is not due, an utterance its reader refuses, and bytes that end
    /// early.
    ///
    /// **Clocks:** an address of any stream and epoch is taken as it is; its
    /// holder checks the streams through [`Requests::outstanding`], and
    /// answers for handing next the messages of the utterances capture says
    /// after those the saved state took.
    pub fn restore(&mut self, take: &mut saved::Take<'_>) -> Result<(), saved::Refused> {
        let refused = |what| saved::Refused::Value { what };
        let mut ahead = take.clone();
        ahead.mark(REQUESTS_MARK)?;
        let count = ahead.usize("request count")?;
        if count > ahead.left() {
            return Err(refused("request count"));
        }
        let mut requests = VecDeque::with_capacity(count);
        for _ in 0..count {
            let address = ahead.address()?;
            let body = Utterance::restore(&mut ahead)?;
            let state = match ahead.u8()? {
                0 => State::Unsettled,
                1 => State::Unmade,
                2 => State::InHand,
                3 => State::Settled,
                4 => State::Forgone,
                5 => State::Due,
                _ => return Err(refused("request's state")),
            };
            let answer = match state.holds() {
                true => Some(restore_answer(&mut ahead)?),
                false => None,
            };
            requests.push_back(Request {
                utterance: Addressed { address, body },
                state,
                answer,
            });
        }
        // Only the last request may be open, and every request ahead of one
        // holding an answer is due.
        let misplaced = requests.iter().enumerate().any(|(i, request)| {
            (request.state.open() && i + 1 != count)
                || (request.state.holds() && requests.iter().take(i).any(|r| r.state != State::Due))
        });
        if misplaced {
            return Err(refused("request's state"));
        }
        self.requests = requests;
        *take = ahead;
        Ok(())
    }
}

fn save_answer(answer: &Answer, put: &mut saved::Put<'_>) {
    match answer {
        Ok(transcript) => {
            put.u8(0);
            put.str(&transcript.text);
            put.option(transcript.confidence, |put, c| {
                put.f32(c.avg_logprob());
                put.f32(c.no_speech_prob());
                put.f32(c.compression_ratio());
                put.u32(c.segments());
            });
        }
        Err(failure) => {
            put.u8(1);
            put.u8(match failure.kind {
                FailureKind::Unreachable => 0,
                FailureKind::TimedOut => 1,
                FailureKind::Refused => 2,
                FailureKind::Unreadable => 3,
            });
            put.str(&failure.detail);
        }
    }
}

fn restore_answer(take: &mut saved::Take<'_>) -> Result<Answer, saved::Refused> {
    let refused = |what| saved::Refused::Value { what };
    match take.u8()? {
        0 => {
            let text = take.str("transcript's text")?.to_owned();
            let confidence = take.option("transcript's confidence", |take| {
                let avg_logprob = take.f32()?;
                let no_speech_prob = take.f32()?;
                let compression_ratio = take.f32()?;
                let segments = take.u32()?;
                Confidence::new(avg_logprob, no_speech_prob, compression_ratio, segments)
                    .ok_or(refused("transcript's confidence"))
            })?;
            Ok(Ok(Transcript { text, confidence }))
        }
        1 => {
            let kind = match take.u8()? {
                0 => FailureKind::Unreachable,
                1 => FailureKind::TimedOut,
                2 => FailureKind::Refused,
                3 => FailureKind::Unreadable,
                _ => return Err(refused("failure's kind")),
            };
            let detail = take.str("failure's detail")?.to_owned();
            Ok(Err(Failure { kind, detail }))
        }
        _ => Err(refused("answer's tag")),
    }
}
