//! Capturing utterances allocates nothing: after the state and the sink's
//! storage are made, a grant, a wake word alone, a command, a withdrawal, a
//! settlement, a listen request and a discontinuity are counted by a global
//! allocator that counts this thread's allocations.

use brenn_stage::{Message, Span, StreamKey};
use counting_alloc::{Counting, allocations};
use speech_probability::SpeechProbability;
use utterance_capture::{Capture, Figures, Heard, Listen, Rule, Said};
use wake_claim::{Direction, WakeClaim};
use wake_policy::{Meaning, WakeRequest};

#[global_allocator]
static GLOBAL: Counting = Counting;

const CHUNK: u64 = 512;
const STREAM: StreamKey = StreamKey(1);
const DIRECTION: Direction = Direction::FixedBeam { angle: 0.0 };

fn request(wake_end: u64) -> Message<WakeRequest<'static>> {
    Message {
        stream: STREAM,
        span: Span::new(wake_end - 31_840, wake_end + 1_280).unwrap(),
        body: WakeRequest {
            claim: WakeClaim {
                word: "hey_brenn",
                channel: 0,
                score: 0.9,
                level: 1e-4,
                direction: DIRECTION,
                wake_end,
            },
            meaning: Meaning::Address { route: "assistant" },
            claims: 1,
        },
    }
}

#[test]
fn grants_speech_and_a_discontinuity_allocate_nothing() {
    let rule = Rule::new(Figures::PORTED).unwrap();
    let on = Heard {
        stream: STREAM,
        channel: 0,
        direction: DIRECTION,
    };
    let mut capture = Capture::new();
    let mut said: Vec<Said> = Vec::with_capacity(1024);
    // The wake word, a pause the continuation bridges, a command with a
    // pause in it longer than a release, and silence past the continuation.
    let script: [(f32, u64); 7] = [
        (0.9, 20),
        (0.1, 12),
        (0.9, 30),
        (0.1, 10),
        (0.9, 20),
        (0.1, 40),
        (0.9, 6),
    ];

    let ((), allocated) = allocations(|| {
        let mut sink = |m| said.push(m);
        let mut chunk = 1_000u64;
        capture
            .granted(&rule, request(chunk * CHUNK + 20 * CHUNK), on, &mut sink)
            .unwrap();
        for (p, n) in script {
            for _ in 0..n {
                let span = Span::from_len(chunk * CHUNK, CHUNK).unwrap();
                let probability = Message {
                    stream: STREAM,
                    span,
                    body: SpeechProbability { p },
                };
                capture.probability(&rule, probability, &mut sink).unwrap();
                chunk += 1;
            }
        }
        let listen = Message {
            stream: STREAM,
            span: Span::new(chunk * CHUNK - 100, chunk * CHUNK).unwrap(),
            body: Listen {
                channel: 0,
                direction: DIRECTION,
                route: "assistant",
            },
        };
        capture.listen(&rule, listen, &mut sink).unwrap();
        capture
            .granted(&rule, request(chunk * CHUNK + 40 * CHUNK), on, &mut sink)
            .unwrap();
        capture.discontinuity(&mut sink);
    });

    assert_eq!(allocated, 0);
    let count = |pick: fn(&Said) -> bool| said.iter().filter(|s| pick(s)).count();
    assert_eq!(count(|s| matches!(s, Said::Held(_))), 1);
    assert_eq!(count(|s| matches!(s, Said::Utterance(_))), 2);
    assert_eq!(count(|s| matches!(s, Said::Withdrawn(_))), 1);
    assert_eq!(count(|s| matches!(s, Said::Settled(_))), 1);
    assert_eq!(count(|s| matches!(s, Said::Opened(_))), 3);
    assert_eq!(count(|s| matches!(s, Said::Closed(_))), 3);
}
