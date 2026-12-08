//! Capturing utterances allocates nothing: after the state and the sink's
//! storage are made, a grant, a wake word alone, a command, a withdrawal, a
//! settlement by the continuation running out, its decline giving the wait back, a listen request the wait
//! outlasts, a listen request closed by a play, a window muted by one, a
//! barge's window over the play, the blocks of a playback statement, a save
//! of the state and of an ear into reserved room with a restore of each
//! from it, and a discontinuity are counted by a
//! global allocator that counts this thread's allocations.

use std::cell::Cell;

use brenn_stage::{Message, Span, StreamKey, saved};
use counting_alloc::{Counting, allocations};
use own_playback::{Mode, PORTED_TAIL_FRAMES, Playing};
use speech_probability::SpeechProbability;
use utterance_capture::{
    Barged, Capture, Closing, Decline, Ear, Figures, Heard, Listen, Opening, Route, Rule, Said,
};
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
    let mut out = Vec::with_capacity(4096);
    let mut back = Capture::new();
    let ear = Ear {
        stream: STREAM,
        channel: 0,
        direction: DIRECTION,
        route: Route::new("assistant").unwrap(),
    };
    let mut ear_back = None;
    // The wake word, a pause the continuation bridges, a command with a
    // pause in it longer than a release, and silence to the release, with
    // the device silent.
    let script: [(f32, u64); 6] = [
        (0.9, 20),
        (0.1, 12),
        (0.9, 30),
        (0.1, 10),
        (0.9, 20),
        (0.1, 8),
    ];

    let uttered = Cell::new(None);
    let settled = Cell::new(None);
    let ((), allocated) = allocations(|| {
        let mut sink = |m: Said| {
            match &m {
                Said::Utterance(u) => uttered.set(Some(u.span)),
                Said::Settled(s) => settled.set(Some(s.span)),
                _ => {}
            }
            said.push(m)
        };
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
            .granted(
                &rule,
                request(chunk * CHUNK + 20 * CHUNK),
                on,
                chunk * CHUNK,
                &mut sink,
            )
            .unwrap();
        for (p, n) in script {
            for _ in 0..n {
                step(&mut capture, &mut sink, &mut stated, chunk, p, false);
                chunk += 1;
            }
        }
        // Quiet until the continuation runs out and settles the command;
        // speech after belongs to no window.
        let quiet =
            (Figures::PORTED.release_frames + Figures::PORTED.continuation_frames).div_ceil(CHUNK);
        for _ in 0..quiet {
            if settled.get().is_some() {
                break;
            }
            step(&mut capture, &mut sink, &mut stated, chunk, 0.1, false);
            chunk += 1;
        }
        assert_eq!(settled.get(), uttered.get());
        for _ in 0..6 {
            step(&mut capture, &mut sink, &mut stated, chunk, 0.9, false);
            chunk += 1;
        }
        // The command is declined: the wake's wait comes back, and a listen
        // request it outlasts opens nothing.
        let heard = settled.get().unwrap();
        let decline = Message {
            stream: STREAM,
            span: heard,
            body: Decline { readable_from: 0 },
        };
        capture.declined(decline, &mut sink);
        let outlasted = Message {
            stream: STREAM,
            span: Span::new(heard.end() - 100, heard.end()).unwrap(),
            body: Listen {
                channel: 0,
                direction: DIRECTION,
                route: "assistant",
                readable_from: 0,
            },
        };
        capture.listen(&rule, outlasted, &mut sink).unwrap();
        let listen = Message {
            stream: STREAM,
            span: Span::new(chunk * CHUNK - 100, chunk * CHUNK).unwrap(),
            body: Listen {
                channel: 0,
                direction: DIRECTION,
                route: "assistant",
                readable_from: 0,
            },
        };
        capture.listen(&rule, listen, &mut sink).unwrap();
        // A play starts: the listen window closes at its first probability.
        step(&mut capture, &mut sink, &mut stated, chunk, 0.9, true);
        chunk += 1;
        // A grant over the play: speech under it is read as silence.
        capture
            .granted(&rule, request(chunk * CHUNK), on, 0, &mut sink)
            .unwrap();
        for _ in 0..20 {
            step(&mut capture, &mut sink, &mut stated, chunk, 0.9, true);
            chunk += 1;
        }
        // Speech that cut the play opens a barge's window over it, which
        // the play does not close.
        let barged = Message {
            stream: STREAM,
            span: Span::new((chunk - 8) * CHUNK, chunk * CHUNK).unwrap(),
            body: Barged {
                channel: 0,
                direction: DIRECTION,
                route: "assistant",
                readable_from: 0,
            },
        };
        capture.barged(&rule, barged, &mut sink).unwrap();
        for _ in 0..4 {
            step(&mut capture, &mut sink, &mut stated, chunk, 0.9, true);
            chunk += 1;
        }
        capture.save(&mut saved::Put::new(&mut out));
        ear.save(&mut saved::Put::new(&mut out));
        let mut take = saved::Take::new(&out);
        back.restore(&mut take).unwrap();
        ear_back = Some(Ear::restore(&mut take).unwrap());
        take.finish().unwrap();
        capture.discontinuity(&mut sink);
    });

    assert_eq!(allocated, 0);
    assert_eq!(ear_back, Some(ear));
    let mut restored = Vec::new();
    back.discontinuity(&mut |m| restored.push(m));
    assert_eq!(restored.as_slice(), &said[said.len() - 1..]);
    let count = |pick: fn(&Said) -> bool| said.iter().filter(|s| pick(s)).count();
    assert_eq!(count(|s| matches!(s, Said::Held(_))), 1);
    assert_eq!(count(|s| matches!(s, Said::Utterance(_))), 2);
    assert_eq!(count(|s| matches!(s, Said::Withdrawn(_))), 1);
    assert_eq!(count(|s| matches!(s, Said::Settled(_))), 1);
    assert_eq!(settled.get(), uttered.get());
    assert_eq!(
        count(|s| matches!(s, Said::Closed(m) if m.body.reason == Closing::Heard)),
        1
    );
    assert_eq!(count(|s| matches!(s, Said::Opened(_))), 5);
    assert_eq!(
        count(|s| matches!(s, Said::Opened(m) if m.body.opening == Opening::Barge)),
        1
    );
    assert_eq!(
        count(|s| matches!(s, Said::Opened(m) if m.body.restores.is_some())),
        1
    );
    assert_eq!(count(|s| matches!(s, Said::Unopened(_))), 1);
    assert_eq!(
        count(|s| matches!(s, Said::Closed(m) if m.body.reason == Closing::Superseded)),
        2
    );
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
