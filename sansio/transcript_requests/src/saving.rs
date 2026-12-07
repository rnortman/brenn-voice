//! The requests saved to bytes and restored from them, by the rules of
//! `brenn_stage::saved`.

use std::collections::VecDeque;

use brenn_stage::{Addressed, saved};
use utterance_capture::Utterance;

use crate::{Request, Requests, State};

/// [`Requests`]' mark in saved bytes.
pub(crate) const REQUESTS_MARK: u32 = u32::from_le_bytes(*b"trq1");

impl Requests {
    /// Appends the requests outstanding to `put`: their count, then each
    /// one's address, utterance and state, in the order asked.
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
            });
        }
    }

    /// Restores a state [`Requests::save`] saved, in place of the requests
    /// held. Refuses, changing nothing, another mark, a state tag no request
    /// has, a request unsettled, unmade or in hand that is not the last, one
    /// in hand that is not the first, an utterance its reader refuses, and
    /// bytes that end early.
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
                _ => return Err(refused("request's state")),
            };
            requests.push_back(Request {
                utterance: Addressed { address, body },
                state,
            });
        }
        // Only the last request may be open, and one in hand has none ahead.
        let misplaced = requests.iter().enumerate().any(|(i, request)| {
            (request.state.open() && i + 1 != count) || (request.state == State::InHand && i != 0)
        });
        if misplaced {
            return Err(refused("request's state"));
        }
        self.requests = requests;
        *take = ahead;
        Ok(())
    }
}
