//! openWakeWord's pinned graphs, embedded once: the front's two graphs, and
//! the wake heads by name.
//!
//! The bytes are those of openWakeWord's v0.5.1 release that this
//! repository pins by digest, read at compile time. A binary that depends on
//! this library carries them, and with them their licence, CC BY-NC-SA 4.0,
//! which is not this repository's (see `//sansio/openwakeword`'s README). A
//! dependant that brings its own graphs builds [`OwwGraphs`] from them and
//! depends on `//sansio/openwakeword` alone.
//!
//! A head is named by the name of its release file without the version:
//! `alexa` detects "Alexa", `hey_jarvis` "Hey Jarvis", `hey_mycroft` "Hey
//! Mycroft". Every pinned head reads a window of 16 embeddings and answers
//! one score.
//!
//! **Clocks:** nothing here passes frames, indices or time.

use std::fmt;

use openwakeword::{OwwError, OwwGraphs, OwwModels};

/// The mel-spectrogram graph, the first of the front.
pub const MELSPECTROGRAM: &[u8] = include_bytes!(env!("OWW_MELSPECTROGRAM"));

/// The embedding graph, the second of the front.
pub const EMBEDDING: &[u8] = include_bytes!(env!("OWW_EMBEDDING_MODEL"));

/// Each pinned head's name and bytes, in the order of their names.
const PINNED: [(&str, &[u8]); 3] = [
    ("alexa", include_bytes!(env!("OWW_ALEXA"))),
    ("hey_jarvis", include_bytes!(env!("OWW_HEY_JARVIS"))),
    ("hey_mycroft", include_bytes!(env!("OWW_HEY_MYCROFT"))),
];

/// The names of the pinned heads, in the order of their names.
pub const HEADS: [&str; 3] = [PINNED[0].0, PINNED[1].0, PINNED[2].0];

const _: () = assert!(HEADS.len() == PINNED.len());

/// The bytes of the pinned head called `name`, or `None` if none is.
pub fn head(name: &str) -> Option<&'static [u8]> {
    PINNED
        .iter()
        .find(|(pinned, _)| *pinned == name)
        .map(|(_, bytes)| *bytes)
}

/// A failure to give the models asked for.
#[derive(Debug)]
pub enum GraphsError {
    /// `name`, at `index` of the names asked, is no pinned head.
    UnknownHead { index: usize, name: String },
    /// The scorer refused the graphs.
    Load(OwwError),
}

impl fmt::Display for GraphsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownHead { index, name } => write!(
                f,
                "head {index}, {name:?}, is no pinned head; the pinned heads are {}",
                HEADS.join(", ")
            ),
            Self::Load(e) => write!(f, "loading the graphs: {e}"),
        }
    }
}

impl std::error::Error for GraphsError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::UnknownHead { .. } => None,
            Self::Load(e) => Some(e),
        }
    }
}

/// The front and the heads named in `heads`, loaded, head `i` of the models
/// being `heads[i]`. A name that is no pinned head is refused before any
/// graph is loaded, and the first such name is the one named.
pub fn models(heads: &[&str]) -> Result<OwwModels, GraphsError> {
    let bytes = heads
        .iter()
        .enumerate()
        .map(|(index, &name)| {
            head(name).ok_or_else(|| GraphsError::UnknownHead {
                index,
                name: name.to_owned(),
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    OwwModels::from_bytes(&OwwGraphs {
        melspectrogram: MELSPECTROGRAM,
        embedding: EMBEDDING,
        wake_heads: &bytes,
    })
    .map_err(GraphsError::Load)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pinned_head_loads() {
        for name in HEADS {
            assert_eq!(models(&[name]).unwrap().heads(), 1, "{name}");
        }
        assert_eq!(models(&HEADS).unwrap().heads(), HEADS.len());
    }

    #[test]
    fn each_name_gives_its_own_head() {
        let bytes: Vec<_> = HEADS.iter().map(|&name| head(name).unwrap()).collect();
        for (i, a) in bytes.iter().enumerate() {
            for b in &bytes[i + 1..] {
                assert_ne!(a, b);
            }
            assert_ne!(*a, MELSPECTROGRAM);
            assert_ne!(*a, EMBEDDING);
        }
        assert_eq!(head("alexa").unwrap().len(), 854_246);
        assert_eq!(head("hey_mycroft").unwrap().len(), 857_691);
    }

    #[test]
    fn an_unknown_name_is_refused_with_its_place_naming_the_names() {
        for (asked, index) in [
            (&["hey_jarvis", "Hey Jarvis"][..], 1),
            (&["timer"][..], 0),
            (&["alexa", "hey_mycroft", "", "nope"][..], 2),
        ] {
            let Err(err) = models(asked) else {
                panic!("{asked:?} loaded");
            };
            match &err {
                GraphsError::UnknownHead { index: at, name } => {
                    assert_eq!(*at, index);
                    assert_eq!(name, asked[index]);
                }
                other => panic!("{asked:?}: {other:?}"),
            }
            let said = err.to_string();
            for name in HEADS {
                assert!(said.contains(name), "{said}");
            }
        }
        assert!(head("hey_jarviss").is_none());
        assert!(head("hey_jarvi").is_none());
    }

    #[test]
    fn no_head_is_the_scorer_s_refusal() {
        assert!(matches!(
            models(&[]),
            Err(GraphsError::Load(OwwError::NoHeads))
        ));
    }

    /// The models' heads are in the order asked: each order gives each
    /// head's score at that head's place, as the head scores alone.
    #[test]
    fn the_models_heads_are_in_the_order_asked() {
        use openwakeword::{ChunkScore, OwwStream};

        let alone: Vec<Vec<u32>> = HEADS
            .iter()
            .map(|&name| first_scores(&mut models(&[name]).unwrap(), 1))
            .map(|per_head| per_head.into_iter().next().unwrap())
            .collect();
        let orders = [
            ["hey_mycroft", "alexa", "hey_jarvis"],
            ["hey_jarvis", "hey_mycroft", "alexa"],
        ];
        for order in orders {
            let per_head = first_scores(&mut models(&order).unwrap(), 3);
            for (at, name) in order.iter().enumerate() {
                let i = HEADS.iter().position(|h| h == name).unwrap();
                assert_eq!(per_head[at], alone[i], "{name} at {at}");
            }
        }

        /// The bits of every score each of `heads` heads gives three seconds
        /// of a deterministic tone, by head.
        fn first_scores(models: &mut OwwModels, heads: usize) -> Vec<Vec<u32>> {
            use brenn_stage::{FrameSource, Planar, StreamKey};

            let pcm: Vec<i16> = (0..48_000)
                .map(|i| ((i as f32 * 0.07).sin() * 3_000.0) as i16)
                .collect();
            let channels = [pcm.as_slice()];
            let source = Planar::new(StreamKey(1), 0, &channels).unwrap();
            let mut stream = OwwStream::new(heads);
            let mut out = Vec::new();
            let mut sink = |m| out.push(m);
            stream
                .score(models, &source, source.held(), &mut sink)
                .unwrap();
            let mut per_head = vec![Vec::new(); heads];
            for m in out {
                if let ChunkScore::Score(s) = m.body.score {
                    per_head[m.body.head].push(s.to_bits());
                }
            }
            assert!(per_head.iter().all(|s| !s.is_empty()));
            per_head
        }
    }
}
