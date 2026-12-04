//! Capturing utterances allocates nothing: after the state and the sink's
//! storage are made, a grant, a wake word alone, a command, a withdrawal, a
//! settlement, a listen request closed by a play, a window muted by one, the
//! blocks of a playback statement and a discontinuity are counted by a
//! global allocator that counts this thread's allocations.

use brenn_stage::{Message, Span, StreamKey};
use counting_alloc::{Counting, allocations};
use own_playback::{Mode, PORTED_TAIL_FRAMES, Playing};
use speech_probability::SpeechProbability;
use utterance_capture::{Capture, Closing, Figures, Heard, Listen, Rule, Said};
use wake_claim::{Direction, WakeClaim};
use wake_policy::{Meaning, WakeRequest};

#[global_allocator]
static GLOBAL: Counting = Counting;

const CHUNK: u64 = 512;
const BLOCK: u64 = 256;
const STREAM: StreamKey = StreamKey(1);
const REFERENCE: StreamKey = StreamKey(2);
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
fn grants_speech_playback_and_a_discontinuity_allocate_nothing() {
    let own = own_playback::Rule::new(own_playback::Figures {
        mode: Mode::Mute,
        tail_frames: PORTED_TAIL_FRAMES,
    })
    .unwrap();
    let rule = Rule::new(Figures::PORTED, Some(own)).unwrap();
    let on = Heard {
        stream: STREAM,
        channel: 0,
        direction: DIRECTION,
    };
    let mut capture = Capture::new();
    let mut said: Vec<Said> = Vec::with_capacity(1024);
    // The wake word, a pause the continuation bridges, a command with a
    // pause in it longer than a release, and silence past the continuation,
    // with the device silent.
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
        let mut stated = 0u64;
        // States blocks until the statement reaches `upto`, then hands one
        // probability of chunk `chunk`.
        let step = |capture: &mut Capture,
                    sink: &mut dyn FnMut(Said),
                    stated: &mut u64,
                    chunk: u64,
                    p: f32,
                    active: bool| {
            let upto = (chunk + 1) * CHUNK;
            while *stated < upto {
                let block = Message {
                    stream: REFERENCE,
                    span: Span::from_len(*stated, BLOCK).unwrap(),
                    body: Playing { active },
                };
                capture.playback(&rule, block).unwrap();
                *stated += BLOCK;
            }
            let probability = Message {
                stream: STREAM,
                span: Span::from_len(chunk * CHUNK, CHUNK).unwrap(),
                body: SpeechProbability { p },
            };
            capture
                .probability(&rule, probability, &mut |m| sink(m))
                .unwrap();
        };
        let mut chunk = 1_000u64;
        capture
            .granted(&rule, request(chunk * CHUNK + 20 * CHUNK), on, &mut sink)
            .unwrap();
        for (p, n) in script {
            for _ in 0..n {
                step(&mut capture, &mut sink, &mut stated, chunk, p, false);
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
        // A play starts: the listen window closes at its first probability.
        step(&mut capture, &mut sink, &mut stated, chunk, 0.9, true);
        chunk += 1;
        // A grant over the play: speech under it is read as silence.
        capture
            .granted(&rule, request(chunk * CHUNK), on, &mut sink)
            .unwrap();
        for _ in 0..20 {
            step(&mut capture, &mut sink, &mut stated, chunk, 0.9, true);
            chunk += 1;
        }
        capture.discontinuity(&mut sink);
    });

    assert_eq!(allocated, 0);
    let count = |pick: fn(&Said) -> bool| said.iter().filter(|s| pick(s)).count();
    assert_eq!(count(|s| matches!(s, Said::Held(_))), 1);
    assert_eq!(count(|s| matches!(s, Said::Utterance(_))), 2);
    assert_eq!(count(|s| matches!(s, Said::Withdrawn(_))), 1);
    assert_eq!(count(|s| matches!(s, Said::Settled(_))), 1);
    assert_eq!(count(|s| matches!(s, Said::Opened(_))), 3);
    // Only the wake word onsets: the command resumes its run, and nothing
    // begins in the listen window or under the mute.
    assert_eq!(count(|s| matches!(s, Said::Onset(_))), 1);
    assert_eq!(
        count(|s| matches!(s, Said::Closed(m) if m.body.reason == Closing::Playback)),
        1
    );
    assert_eq!(
        count(|s| matches!(s, Said::Closed(m) if m.body.reason == Closing::Discontinuity)),
        1
    );
}
