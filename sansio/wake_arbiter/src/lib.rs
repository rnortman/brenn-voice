//! The wake arbiter: which source answers a wake. It owns the grant.
//!
//! A source is one wake policy's output, `wake_policy`'s [`WakeRequest`]s.
//! The arbiter takes each request as a [`Sourced`]: the source it is from and
//! the request under its full address, and rules on it with one [`Ruling`],
//! which carries the request whole, unchanged. The grant is also the
//! observation of what was granted, for consumers that never held the
//! request.
//!
//! [`OneSource`] is the arbiter for one source: it grants that source's
//! requests at once and refuses any other's with
//! [`Refusal::UnknownSource`]. An arbiter among several sources is another
//! type on the same three types; none is built.
//!
//! **Not a stage.** The arbiter reads no frame and consumes no span in order,
//! so it states no `Timing` and has no discontinuity operation. Its requests
//! come from sources' memories, possibly over a wire, so it takes them under
//! their full address, `brenn_stage`'s `Addressed`, as a reader of a record
//! does; a consumer that never held a source's memory cannot read a span
//! without its epoch. It keeps what a sans-I/O library of the constrained
//! tier keeps: no I/O, no clock read, no allocation, and nothing that changes
//! in [`OneSource`].
//!
//! **Clocks.** A request's indices mean nothing in the arbiter's memory, and
//! its address says which stream, which epoch of its clock and which span.
//! [`OneSource`] reads no index, compares no two addresses and no two
//! requests, and takes no time: it rules in the call that hands it the
//! request. A ruling's address is the request's, on the request's stream's
//! clock in the request's epoch. An arbiter that waits for competing requests
//! needs time as an argument on a clock of its own and relations between the
//! sources' clocks; none of that is here.

use brenn_stage::{Addressed, MessageSink};
use wake_policy::WakeRequest;

/// Which source a request is from: one wake policy's output. Assigned by
/// configuration, stable across reboots, and unique among the sources one
/// arbiter hears. On no clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SourceId(pub u32);

/// A wake request from one source, under its full address: the stream,
/// the epoch of its clock and the span of the claim its source kept.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sourced<'r> {
    /// The source the request is from.
    pub source: SourceId,
    /// The request, under the kept claim's full address.
    pub request: Addressed<WakeRequest<'r>>,
}

/// An arbiter's ruling on one request, carrying the request whole and
/// unchanged, its address included.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ruling<'r> {
    /// The request is granted: its source answers the wake.
    Granted(Sourced<'r>),
    /// The request is refused.
    Refused {
        /// The request refused.
        request: Sourced<'r>,
        /// Why.
        reason: Refusal,
    },
}

/// Why a request was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The request is from a source the arbiter was not configured for.
    UnknownSource,
}

/// The arbiter for one source: grants its requests at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OneSource {
    source: SourceId,
}

impl OneSource {
    /// The arbiter for `source`.
    pub fn new(source: SourceId) -> Self {
        Self { source }
    }

    /// Rules on one request, saying exactly one ruling: [`Ruling::Granted`]
    /// for a request from its source, and [`Ruling::Refused`] with
    /// [`Refusal::UnknownSource`] for one from any other, which may have come
    /// over a wire and so is answered with a message. Reads nothing of the
    /// request's address or body.
    pub fn request<'r>(&self, request: Sourced<'r>, said: &mut impl MessageSink<Ruling<'r>>) {
        if request.source == self.source {
            said.emit(Ruling::Granted(request));
        } else {
            said.emit(Ruling::Refused {
                request,
                reason: Refusal::UnknownSource,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use brenn_stage::{Address, EpochId, Span, StreamKey};
    use wake_claim::{Direction, WakeClaim};
    use wake_policy::Meaning;

    fn sourced(source: u32) -> Sourced<'static> {
        Sourced {
            source: SourceId(source),
            request: Addressed {
                address: Address {
                    stream: StreamKey(4),
                    epoch: EpochId(0x5eed),
                    span: Span::new(10_000, 41_840).unwrap(),
                },
                body: WakeRequest {
                    claim: WakeClaim {
                        word: "hey_brenn",
                        channel: 2,
                        score: 0.9,
                        level: 1e-4,
                        direction: Direction::FixedBeam { angle: 1.5 },
                        wake_end: 40_560,
                    },
                    meaning: Meaning::Address { route: "assistant" },
                    claims: 5,
                },
            },
        }
    }

    #[test]
    fn a_request_from_its_source_is_granted_carried_unchanged() {
        let arbiter = OneSource::new(SourceId(3));
        let mut said = Vec::new();
        arbiter.request(sourced(3), &mut |m| said.push(m));
        assert_eq!(said, vec![Ruling::Granted(sourced(3))]);
    }

    #[test]
    fn a_request_from_another_source_is_refused_carried_unchanged() {
        let arbiter = OneSource::new(SourceId(3));
        let mut said = Vec::new();
        arbiter.request(sourced(4), &mut |m| said.push(m));
        assert_eq!(
            said,
            vec![Ruling::Refused {
                request: sourced(4),
                reason: Refusal::UnknownSource,
            }]
        );
    }

    #[test]
    fn every_request_has_exactly_one_ruling() {
        let arbiter = OneSource::new(SourceId(0));
        let mut said = Vec::new();
        for source in [0, 1, 0, 0, 7] {
            arbiter.request(sourced(source), &mut |m| said.push(m));
        }
        let granted: Vec<_> = said
            .iter()
            .map(|ruling| matches!(ruling, Ruling::Granted(_)))
            .collect();
        assert_eq!(granted, vec![true, false, true, true, false]);
    }
}
