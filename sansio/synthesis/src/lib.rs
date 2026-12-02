//! What a text-to-speech source is asked and what it answers: the seam
//! between whoever holds text to say and whatever turns it into frames.
//!
//! - [`Text`] is what a source is asked to say: text with at least one
//!   character that is not white space.
//! - [`Synthesiser`] is a source: one call, one request, answered with one
//!   whole [`Speech`] or a [`Failure`].
//! - A [`Speech`] is interleaved 16-bit frames, with the nominal rate they
//!   were made for and their channel count, both stated by the source.
//! - A [`Failure`] is one of four [`FailureKind`]s any source has, with a
//!   detail for a record. Both are `source_failure`'s, named here so that a
//!   source and its reader name one crate.
//!
//! The seam names no transport, no stream key and no turn.
//!
//! # Clocks
//!
//! A [`Speech`]'s frames are consecutive frames at a nominal rate and are on
//! no clock until a device plays them: no index, no stream key, no epoch.
//! Its rate is the nominal rate they were made for, compared by whoever plays
//! them and never converted. A [`Text`] and a failure are on no clock. A
//! [`Synthesiser`] reads no frame clock; a budget it keeps is its own, on
//! whatever clock its documentation names.

pub use source_failure::{Failure, FailureKind};

/// What a source is asked to say: text with at least one character that is
/// not white space.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Text<'a> {
    text: &'a str,
}

impl<'a> Text<'a> {
    /// `text`, untrimmed. Refuses text that trims to nothing.
    pub fn new(text: &'a str) -> Option<Text<'a>> {
        if text.trim().is_empty() {
            return None;
        }
        Some(Text { text })
    }

    /// The text, as given.
    pub fn as_str(&self) -> &'a str {
        self.text
    }
}

/// What a source said: interleaved 16-bit frames, their nominal rate and
/// their channel count. Holds at least one whole frame, a rate above zero
/// and at least one channel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Speech {
    samples: Vec<i16>,
    rate_hz: u32,
    channels: u16,
}

impl Speech {
    /// `samples`, interleaved frames of `channels` at `rate_hz`. Refuses no
    /// samples, a rate of zero, no channels, and a length that is not whole
    /// frames.
    pub fn new(samples: Vec<i16>, rate_hz: u32, channels: u16) -> Option<Speech> {
        if samples.is_empty()
            || rate_hz == 0
            || channels == 0
            || !samples.len().is_multiple_of(usize::from(channels))
        {
            return None;
        }
        Some(Speech {
            samples,
            rate_hz,
            channels,
        })
    }

    /// The samples, interleaved.
    pub fn samples(&self) -> &[i16] {
        &self.samples
    }

    /// The nominal rate the frames were made for, in frames per second.
    pub fn rate_hz(&self) -> u32 {
        self.rate_hz
    }

    /// The channel count of each frame.
    pub fn channels(&self) -> u16 {
        self.channels
    }

    /// How many frames it holds: a count, with no index.
    pub fn frames(&self) -> u64 {
        (self.samples.len() / usize::from(self.channels)) as u64
    }

    /// The samples, given up.
    pub fn into_samples(self) -> Vec<i16> {
        self.samples
    }
}

/// A text-to-speech source.
pub trait Synthesiser {
    /// What `text` sounds like, or why there is none. Blocks until the
    /// source has answered or failed. One call is one request and one whole
    /// clip; a source may keep a connection between calls.
    fn synthesise(&mut self, text: Text<'_>) -> Result<Speech, Failure>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_refuses_what_trims_to_nothing_and_keeps_the_rest_untrimmed() {
        assert_eq!(Text::new(""), None);
        assert_eq!(Text::new("  \n\t "), None);
        let text = Text::new("  The kitchen light is on.\n").expect("taken");
        assert_eq!(text.as_str(), "  The kitchen light is on.\n");
    }

    #[test]
    fn speech_refuses_no_samples_a_zero_rate_no_channels_and_a_partial_frame() {
        assert_eq!(Speech::new(Vec::new(), 16_000, 1), None);
        assert_eq!(Speech::new(vec![1, 2], 0, 1), None);
        assert_eq!(Speech::new(vec![1, 2], 16_000, 0), None);
        assert_eq!(Speech::new(vec![1, 2, 3], 16_000, 2), None);

        let speech = Speech::new(vec![1, -1, 2, -2], 16_000, 2).expect("taken");
        assert_eq!(speech.samples(), &[1, -1, 2, -2]);
        assert_eq!(speech.rate_hz(), 16_000);
        assert_eq!(speech.channels(), 2);
        assert_eq!(speech.frames(), 2);
        assert_eq!(speech.into_samples(), vec![1, -1, 2, -2]);

        let mono = Speech::new(vec![5, 6, 7], 24_000, 1).expect("taken");
        assert_eq!(mono.frames(), 3);
    }
}
