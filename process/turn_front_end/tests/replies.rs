//! `Replies` over a scripted playback stream: what it writes of each clip and
//! each play, what it tells each turn, and that a long answer plays whole.

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use alsa_pcm::{Opened, StreamGranted};
use audio_input::{ClockPair, SampleFormat};
use brain_codec::TurnRef;
use event_lines::Lines;
use playback_lines::{Device, Unsynthesised};
use reply_playback::{Clip, ClipError, Gain, PORTED_WAITING, Shape};
use scripted_card::{FakeOut, OUT_CHANNELS, OutWrite};
use serde_json::Value;
use synthesis::{Failure, FailureKind};
use turn_front_end::{Died, Notices, Replies, SpeechArgs, Spoken};
use turn_ledger::Voice;
use turn_lines::Input;

const RATE: u32 = 16_000;

const STREAM: Shape = Shape {
    rate_hz: RATE,
    channels: OUT_CHANNELS as u16,
};

fn device() -> Device {
    Device::from(&Opened {
        card: None,
        device: "scripted-out".to_owned(),
        granted: StreamGranted {
            rate_hz: RATE,
            channels: OUT_CHANNELS as u32,
            format: SampleFormat::S16Le,
            period_frames: 320,
            buffer_frames: 1_280,
        },
    })
}

fn speech() -> SpeechArgs {
    SpeechArgs {
        url: "http://127.0.0.1:8000".to_owned(),
        model: "kokoro".to_owned(),
        voice: "af_heart".to_owned(),
        notices: Notices {
            unsent: None,
            unanswered: None,
            unfinished: None,
        },
    }
}

/// Readings that count up by one microsecond a call, so each line's
/// readings are the closure's.
fn counting() -> impl FnMut() -> ClockPair {
    let mut n = 0;
    move || {
        n += 1;
        ClockPair {
            mono_us: n,
            wall_us: 1_000_000 + n,
        }
    }
}

struct Rig {
    replies: Replies<FakeOut, Box<dyn FnMut() -> ClockPair>>,
    spoken: Sender<Spoken>,
    voices: Receiver<Input>,
    lines: Lines<Vec<u8>>,
}

fn rig(out: FakeOut) -> Rig {
    let (spoken, spoken_rx) = mpsc::channel();
    let (voices_tx, voices) = mpsc::channel();
    let replies = Replies::new(
        out,
        device(),
        &speech(),
        spoken_rx,
        voices_tx,
        Box::new(counting()) as Box<dyn FnMut() -> ClockPair>,
    );
    Rig {
        replies,
        spoken,
        voices,
        lines: Lines::new("test", Vec::new()),
    }
}

impl Rig {
    /// `steps` steps with the capture moving 320 frames a step from `from`,
    /// or until one fails.
    fn step(&mut self, from: u64, steps: u64) -> Result<(), Died> {
        for i in 0..steps {
            self.replies.step(from + i * 320, &mut self.lines)?;
        }
        Ok(())
    }

    /// The lines written so far, parsed, and taken.
    fn lines(&mut self) -> Vec<Value> {
        let lines = std::mem::replace(&mut self.lines, Lines::new("test", Vec::new()));
        std::str::from_utf8(&lines.into_inner())
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    /// Every fate told so far, as its turn's token and the fate.
    fn fates(&self) -> Vec<(String, Voice)> {
        self.voices
            .try_iter()
            .map(|input| match input {
                Input::Voice { turn, voice } => (turn.as_str().to_owned(), voice),
                other => panic!("not a fate: {other:?}"),
            })
            .collect()
    }
}

fn events(lines: &[Value]) -> Vec<&str> {
    lines.iter().map(|l| l["event"].as_str().unwrap()).collect()
}

fn turn(token: &str) -> TurnRef {
    TurnRef::new(token).unwrap()
}

/// A clip of `frames` frames for the stream, each frame's samples `mark`.
fn ready(token: &str, text: &str, frames: usize, mark: i16) -> Spoken {
    let samples: Vec<i16> = vec![mark; frames * OUT_CHANNELS];
    Spoken::Ready {
        turn: turn(token),
        text: text.to_owned(),
        interruptible: true,
        clip: Clip::for_stream(Arc::from(samples), STREAM, STREAM, Gain::UNITY).unwrap(),
        made: STREAM,
        frames: frames as u64,
        took: Duration::from_millis(250),
    }
}

#[test]
fn a_clip_is_synthesised_started_and_ended_and_its_turn_told_started_then_played() {
    let mut rig = rig(FakeOut::default());
    rig.spoken
        .send(ready("t-1", "It is noon.", 100, 7))
        .unwrap();
    rig.step(640, 4).unwrap();
    let lines = rig.lines();
    assert_eq!(
        events(&lines),
        ["speech_synthesised", "playback_started", "playback_ended"]
    );
    let synthesised = &lines[0];
    assert_eq!(synthesised["text"], "It is noon.");
    assert_eq!(synthesised["url"], "http://127.0.0.1:8000");
    assert_eq!(synthesised["model"], "kokoro");
    assert_eq!(synthesised["voice"], "af_heart");
    assert_eq!(synthesised["frames"], 100);
    assert_eq!(synthesised["elapsed_us"], 250_000);
    assert_eq!(synthesised["gain_db"], 0.0);
    assert_eq!(synthesised["clipped_samples"], 0);
    assert_eq!(synthesised["mono_us"], 1);
    assert_eq!(lines[1]["source"], "speech");
    assert_eq!(lines[1]["text"], "It is noon.");
    assert_eq!(lines[1]["device"], "scripted-out");
    assert_eq!(lines[1]["at_frame"], 640);
    assert_eq!(lines[1]["mono_us"], 2);
    assert_eq!(lines[1]["wall_us"], 1_000_002);
    assert_eq!(lines[2]["reason"], "played");
    assert_eq!(lines[2]["at_frame"], 960);
    assert_eq!(
        rig.fates(),
        [
            ("t-1".to_owned(), Voice::Started),
            ("t-1".to_owned(), Voice::Played)
        ]
    );
}

#[test]
fn a_clip_made_at_a_saturating_gain_states_the_gain_and_its_count() {
    let mut rig = rig(FakeOut::default());
    // Ten frames near full scale and thirty quiet ones: at +6 dB the first
    // ten frames' samples saturate and the rest do not.
    let mut samples = vec![20_000i16; 10 * OUT_CHANNELS];
    samples.extend(vec![100i16; 30 * OUT_CHANNELS]);
    let gain = Gain::from_db(6.0).unwrap();
    rig.spoken
        .send(Spoken::Ready {
            turn: turn("t-9"),
            text: "Loud.".to_owned(),
            interruptible: true,
            clip: Clip::for_stream(Arc::from(samples), STREAM, STREAM, gain).unwrap(),
            made: STREAM,
            frames: 40,
            took: Duration::from_millis(5),
        })
        .unwrap();
    rig.step(0, 1).unwrap();
    let lines = rig.lines();
    assert_eq!(lines[0]["event"], "speech_synthesised");
    assert_eq!(lines[0]["gain_db"], 6.0);
    assert_eq!(lines[0]["clipped_samples"], 10 * OUT_CHANNELS);
}

#[test]
fn a_failed_synthesis_is_its_line_and_its_turn_told_lost() {
    let mut rig = rig(FakeOut::default());
    rig.spoken
        .send(Spoken::Failed {
            turn: turn("t-2"),
            text: "It is noon.".to_owned(),
            why: Unsynthesised::Source(Failure {
                kind: FailureKind::TimedOut,
                detail: "no answer".to_owned(),
            }),
            took: Duration::from_secs(15),
        })
        .unwrap();
    rig.spoken
        .send(Spoken::Failed {
            turn: turn("t-3"),
            text: "It is one.".to_owned(),
            why: Unsynthesised::Shape(ClipError::Rate {
                clip_hz: 24_000,
                stream_hz: RATE,
            }),
            took: Duration::from_millis(80),
        })
        .unwrap();
    rig.step(0, 2).unwrap();
    let lines = rig.lines();
    assert_eq!(
        events(&lines),
        ["speech_not_synthesised", "speech_not_synthesised"]
    );
    assert_eq!(lines[0]["text"], "It is noon.");
    assert_eq!(lines[0]["kind"], "timed_out");
    assert_eq!(lines[0]["detail"], "no answer");
    assert_eq!(lines[0]["elapsed_us"], 15_000_000);
    assert_eq!(lines[1]["kind"], "shape");
    assert_eq!(
        rig.fates(),
        [
            ("t-2".to_owned(), Voice::Lost),
            ("t-3".to_owned(), Voice::Lost)
        ]
    );
}

#[test]
fn five_clips_of_one_turn_against_a_queue_of_two_waiting_all_play_in_order() {
    // Five is more than the one running and the most waiting.
    assert_eq!(PORTED_WAITING, 2);
    let mut rig = rig(FakeOut::default());
    for part in 0..5 {
        rig.spoken
            .send(ready("t-4", &format!("Part {part}."), 50, part))
            .unwrap();
    }
    rig.step(0, 40).unwrap();
    let lines = rig.lines();
    assert!(
        !events(&lines).contains(&"playback_rejected"),
        "{:?}",
        events(&lines)
    );
    let started: Vec<(u64, &str)> = lines
        .iter()
        .filter(|l| l["event"] == "playback_started")
        .map(|l| (l["play"].as_u64().unwrap(), l["text"].as_str().unwrap()))
        .collect();
    assert_eq!(
        started,
        [
            (1, "Part 0."),
            (2, "Part 1."),
            (3, "Part 2."),
            (4, "Part 3."),
            (5, "Part 4.")
        ]
    );
    let played = lines
        .iter()
        .filter(|l| l["event"] == "playback_ended" && l["reason"] == "played")
        .count();
    assert_eq!(played, 5);
    let fates = rig.fates();
    assert_eq!(fates.len(), 10);
    assert!(
        fates.chunks(2).all(|pair| pair
            == [
                ("t-4".to_owned(), Voice::Started),
                ("t-4".to_owned(), Voice::Played)
            ]),
        "{fates:?}"
    );
}

#[test]
fn a_stream_that_dies_tells_lost_for_the_running_the_waiting_and_the_kept() {
    let mut out = FakeOut::default();
    out.writes
        .extend([OutWrite::Take(10), OutWrite::Fatal("the device went away")]);
    let mut rig = rig(out);
    for (token, mark) in [("t-a", 1), ("t-b", 2), ("t-c", 3), ("t-d", 4)] {
        rig.spoken.send(ready(token, "Words.", 50, mark)).unwrap();
    }
    assert_eq!(rig.step(0, 1), Ok(()));
    assert_eq!(rig.step(320, 1), Err(Died));
    let lines = rig.lines();
    let tail: Vec<&str> = events(&lines).into_iter().skip(4).collect();
    assert_eq!(
        tail,
        [
            "playback_started",
            "playback_failed",
            "playback_evicted",
            "playback_evicted"
        ]
    );
    assert_eq!(lines[5]["reason"], "stream_died");
    assert_eq!(lines[5]["play"], 1);
    assert_eq!(lines[5]["at_frame"], 320);
    let fates = rig.fates();
    assert_eq!(
        fates,
        [
            ("t-a".to_owned(), Voice::Started),
            ("t-a".to_owned(), Voice::Lost),
            ("t-b".to_owned(), Voice::Lost),
            ("t-c".to_owned(), Voice::Lost),
            ("t-d".to_owned(), Voice::Lost),
        ]
    );
}

#[test]
fn a_stream_that_dies_on_an_idle_queue_s_first_write_tells_lost_for_the_play_it_began() {
    let mut out = FakeOut::default();
    out.writes.extend([OutWrite::Fatal("the device went away")]);
    let mut rig = rig(out);
    for (token, mark) in [("t-a", 1), ("t-b", 2)] {
        rig.spoken.send(ready(token, "Words.", 50, mark)).unwrap();
    }
    assert_eq!(rig.step(0, 1), Err(Died));
    let lines = rig.lines();
    assert_eq!(
        events(&lines),
        [
            "speech_synthesised",
            "speech_synthesised",
            "playback_failed",
            "playback_evicted"
        ]
    );
    assert_eq!(lines[2]["play"], 1);
    assert_eq!(
        rig.fates(),
        [
            ("t-a".to_owned(), Voice::Lost),
            ("t-b".to_owned(), Voice::Lost),
        ]
    );
}

#[test]
fn a_stop_tells_a_fate_for_everything_held() {
    let mut out = FakeOut::default();
    out.writes.extend([OutWrite::Take(10); 4]);
    let mut rig = rig(out);
    for (token, mark) in [("t-a", 1), ("t-b", 2), ("t-c", 3), ("t-d", 4)] {
        rig.spoken.send(ready(token, "Words.", 500, mark)).unwrap();
    }
    rig.step(0, 2).unwrap();
    rig.spoken.send(ready("t-e", "Late.", 50, 5)).unwrap();
    let _ = rig.lines();
    let _ = rig.fates();
    assert_eq!(rig.replies.stop(640, &mut rig.lines), Ok(()));
    let lines = rig.lines();
    assert_eq!(
        events(&lines),
        [
            "speech_synthesised",
            "playback_ended",
            "playback_evicted",
            "playback_evicted"
        ]
    );
    assert_eq!(lines[1]["reason"], "stopped");
    assert_eq!(
        rig.fates(),
        [
            ("t-a".to_owned(), Voice::Lost),
            ("t-b".to_owned(), Voice::Lost),
            ("t-c".to_owned(), Voice::Lost),
            ("t-d".to_owned(), Voice::Lost),
            ("t-e".to_owned(), Voice::Lost),
        ]
    );
}
