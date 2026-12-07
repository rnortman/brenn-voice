//! openWakeWord's front, compiled in: the mel-spectrogram and embedding
//! graphs every openWakeWord wake head runs behind.
//!
//! The bytes are those of openWakeWord's v0.5.1 release that this
//! repository pins by digest, read at compile time. A binary that depends on
//! this library carries them, and with them their licence, CC BY-NC-SA 4.0,
//! which is not this repository's (see `//sansio/openwakeword`'s README).
//! `//sansio/openwakeword_embeddings` loads the front from bytes; a dependant
//! that brings its own graphs of the front depends on it and on
//! `//sansio/openwakeword` alone. No wake head is here: a head is bytes its
//! caller brings.
//!
//! **Clocks:** nothing here passes frames, indices or time.

/// The mel-spectrogram graph, the first of the front.
pub const MELSPECTROGRAM: &[u8] = include_bytes!(env!("OWW_MELSPECTROGRAM"));

/// The embedding graph, the second of the front.
pub const EMBEDDING: &[u8] = include_bytes!(env!("OWW_EMBEDDING_MODEL"));

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_front_s_two_graphs_differ_and_have_their_pinned_lengths() {
        assert_ne!(MELSPECTROGRAM, EMBEDDING);
        assert_eq!(MELSPECTROGRAM.len(), 1_087_958);
        assert_eq!(EMBEDDING.len(), 1_326_578);
    }
}
