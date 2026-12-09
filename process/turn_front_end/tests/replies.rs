//! `Replies` over a scripted playback stream: what it writes of each clip and
//! each play, what it tells each turn, and that a long answer plays whole.

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use alert_policy::Trouble;
use alsa_pcm::{Opened, StreamGranted};
use announcements::{Id, Owner};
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
        notices: Notices::default(),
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
    cuts: Sender<Owner>,
    voices: Receiver<Input>,
    troubles: Receiver<Trouble>,
    lines: Lines<Vec<u8>>,
}

fn rig(out: FakeOut) -> Rig {
    rig_with(out, Box::new(counting()))
}

fn rig_with(out: FakeOut, clocks: Box<dyn FnMut() -> ClockPair>) -> Rig {
    let (spoken, spoken_rx) = mpsc::channel();
    let (cuts, cuts_rx) = mpsc::channel();
    let (voices_tx, voices) = mpsc::channel();
    let (troubles_tx, troubles) = mpsc::channel();
    let replies = Replies::new(
        out,
        device(),
        &speech(),
        spoken_rx,
        cuts_rx,
        voices_tx,
        troubles_tx,
        clocks,
    );
    Rig {
        replies,
        spoken,
        cuts,
        voices,
        troubles,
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

    /// Every fate told so far, as its owner, a turn's token or
    /// `announcement` and the number, and the fate.
    fn fates(&self) -> Vec<(String, Voice)> {
        self.voices
            .try_iter()
            .map(|input| match input {
                Input::Voice {
                    owner: Owner::Turn(turn),
                    voice,
                } => (turn.as_str().to_owned(), voice),
                Input::Voice {
                    owner: Owner::Announcement(id),
                    voice,
                } => (format!("announcement {}", id.get()), voice),
                other => panic!("not a fate: {other:?}"),
            })
            .collect()
    }

    /// Every trouble sent so far.
    fn troubles(&self) -> Vec<Trouble> {
        self.troubles.try_iter().collect()
    }
}

fn events(lines: &[Value]) -> Vec<&str> {
    lines.iter().map(|l| l["event"].as_str().unwrap()).collect()
}

/// The turn of `token`, as a play's owner.
fn turn(token: &str) -> Owner {
    Owner::Turn(TurnRef::new(token).unwrap())
}

/// The announcement numbered `number`, as a play's owner.
fn announcement(number: u64) -> Owner {
    Owner::Announcement(Id::new(number.try_into().unwrap()))
}

/// A clip of `frames` frames for the stream, each frame's samples `mark`,
/// of the thing `token` asked `said`th.
fn ready(token: &str, said: u32, text: &str, frames: usize, mark: i16) -> Spoken {
    ready_for(turn(token), said, text, frames, mark)
}

/// [`ready`], of the thing `owner` asked `said`th.
fn ready_for(owner: Owner, said: u32, text: &str, frames: usize, mark: i16) -> Spoken {
    let samples: Vec<i16> = vec![mark; frames * OUT_CHANNELS];
    Spoken::Ready {
        owner,
        said,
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
        .send(ready("t-1", 1, "It is noon.", 100, 7))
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
            (
                "t-1".to_owned(),
                // A hundred frames at 16 kHz.
                Voice::Started {
                    said: 1,
                    length: Duration::from_micros(6_250)
                }
            ),
            ("t-1".to_owned(), Voice::Played)
        ]
    );
    assert_eq!(rig.troubles(), []);
}

#[test]
fn an_announcement_s_clip_is_played_and_its_fate_told_under_the_announcement() {
    let mut rig = rig(FakeOut::default());
    rig.spoken
        .send(ready_for(announcement(3), 1, "Dinner is ready.", 100, 7))
        .unwrap();
    rig.step(0, 4).unwrap();
    let lines = rig.lines();
    assert_eq!(
        events(&lines),
        ["speech_synthesised", "playback_started", "playback_ended"]
    );
    assert_eq!(lines[1]["text"], "Dinner is ready.");
    assert_eq!(lines[2]["reason"], "played");
    assert_eq!(
        rig.fates(),
        [
            (
                "announcement 3".to_owned(),
                Voice::Started {
                    said: 1,
                    length: Duration::from_micros(6_250)
                }
            ),
            ("announcement 3".to_owned(), Voice::Played)
        ]
    );
}

#[test]
fn a_cut_naming_an_announcement_takes_its_play_and_no_turn_s() {
    let mut out = FakeOut::default();
    out.writes.extend([OutWrite::Take(10); 4]);
    let mut rig = rig(out);
    // The announcement runs; a turn's play waits behind it.
    rig.spoken
        .send(ready_for(announcement(1), 1, "The timer is done.", 500, 1))
        .unwrap();
    rig.spoken.send(ready("t-a", 1, "Words.", 500, 2)).unwrap();
    rig.step(0, 2).unwrap();
    let _ = rig.lines();
    let _ = rig.fates();
    rig.cuts.send(announcement(1)).unwrap();
    rig.step(640, 1).unwrap();
    let lines = rig.lines();
    assert_eq!(events(&lines), ["playback_ended", "playback_started"]);
    assert_eq!(lines[0]["reason"], "cut");
    assert_eq!(lines[0]["play"], 1);
    assert_eq!(lines[1]["play"], 2);
    assert_eq!(lines[1]["text"], "Words.");
    assert_eq!(
        rig.fates(),
        [
            ("announcement 1".to_owned(), Voice::Cut),
            (
                "t-a".to_owned(),
                Voice::Started {
                    said: 1,
                    length: Duration::from_micros(31_250)
                }
            ),
        ]
    );
}

/// A file's clip of `frames` frames for the stream, each sample `mark`, of
/// the thing `token` asked `said`th.
fn loaded(token: &str, said: u32, frames: usize, mark: i16) -> Spoken {
    let samples: Vec<i16> = vec![mark; frames * OUT_CHANNELS];
    Spoken::Clip {
        owner: turn(token),
        said,
        path: "/srv/could-not-hear.wav".to_owned(),
        file_channels: 1,
        interruptible: true,
        clip: Clip::for_stream(Arc::from(samples), STREAM, STREAM, Gain::UNITY).unwrap(),
    }
}

#[test]
fn a_file_s_clip_plays_as_the_file_with_no_synthesis_line_and_its_turn_is_told() {
    let mut rig = rig(FakeOut::default());
    rig.spoken.send(loaded("t-n", 1, 100, 7)).unwrap();
    rig.step(0, 4).unwrap();
    let lines = rig.lines();
    assert_eq!(events(&lines), ["playback_started", "playback_ended"]);
    assert_eq!(lines[0]["source"], "file");
    assert_eq!(lines[0]["path"], "/srv/could-not-hear.wav");
    assert_eq!(lines[0]["file_channels"], 1);
    assert_eq!(lines[1]["reason"], "played");
    assert_eq!(
        rig.fates(),
        [
            (
                "t-n".to_owned(),
                Voice::Started {
                    said: 1,
                    length: Duration::from_micros(6_250)
                }
            ),
            ("t-n".to_owned(), Voice::Played)
        ]
    );
    assert_eq!(rig.troubles(), []);
}

#[test]
fn a_file_s_clip_is_cut_with_its_turn_and_dropped_after_the_cut() {
    let mut out = FakeOut::default();
    out.writes.extend([OutWrite::Take(10); 2]);
    let mut rig = rig(out);
    rig.spoken.send(loaded("t-n", 1, 500, 7)).unwrap();
    rig.step(0, 1).unwrap();
    let _ = rig.lines();
    let _ = rig.fates();
    rig.cuts.send(turn("t-n")).unwrap();
    rig.step(320, 1).unwrap();
    let lines = rig.lines();
    assert_eq!(events(&lines), ["playback_ended"]);
    assert_eq!(lines[0]["reason"], "cut");
    assert_eq!(rig.fates(), [("t-n".to_owned(), Voice::Cut)]);

    rig.spoken.send(loaded("t-n", 2, 50, 7)).unwrap();
    rig.step(640, 1).unwrap();
    let lines = rig.lines();
    assert_eq!(events(&lines), ["playback_dropped"]);
    assert_eq!(lines[0]["path"], "/srv/could-not-hear.wav");
    assert_eq!(rig.fates(), [("t-n".to_owned(), Voice::Lost)]);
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
            owner: turn("t-9"),
            said: 1,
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
            owner: turn("t-2"),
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
            owner: turn("t-3"),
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
        rig.troubles(),
        [
            Trouble::Synthesis(Failure {
                kind: FailureKind::TimedOut,
                detail: "no answer".to_owned(),
            }),
            Trouble::SynthesisShape {
                detail: ClipError::Rate {
                    clip_hz: 24_000,
                    stream_hz: RATE,
                }
                .to_string(),
            },
        ]
    );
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
            .send(ready(
                "t-4",
                part as u32 + 1,
                &format!("Part {part}."),
                50,
                part,
            ))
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
    // Each play's start names the thing asked it is of.
    assert!(
        fates.chunks(2).zip(1..).all(|(pair, said)| pair
            == [
                (
                    "t-4".to_owned(),
                    Voice::Started {
                        said,
                        length: FIFTY
                    }
                ),
                ("t-4".to_owned(), Voice::Played)
            ]),
        "{fates:?}"
    );
}

/// Fifty frames at 16 kHz.
const FIFTY: Duration = Duration::from_micros(3_125);

#[test]
fn an_underrun_is_its_line_then_a_trouble_with_the_play_and_its_count() {
    let mut out = FakeOut::default();
    out.writes
        .extend([OutWrite::Take(10), OutWrite::Underrun, OutWrite::Take(40)]);
    let mut rig = rig(out);
    rig.spoken.send(ready("t-a", 1, "Words.", 50, 1)).unwrap();
    for at in [0, 160, 320, 480] {
        assert_eq!(rig.step(at, 1), Ok(()));
    }
    let lines = rig.lines();
    let underrun = lines
        .iter()
        .find(|l| l["event"] == "playback_underrun")
        .expect("the underrun is a line");
    assert_eq!(underrun["play"], 1);
    assert_eq!(underrun["frames_taken"], 10);
    assert_eq!(underrun["underruns"], 1);
    assert_eq!(
        rig.troubles(),
        [Trouble::PlaybackUnderrun {
            detail: "play 1 underran after 10 frames taken; 1 underruns in the play".to_owned(),
        }]
    );
    assert!(
        rig.fates()
            .iter()
            .all(|(_, voice)| matches!(voice, Voice::Started { .. } | Voice::Played)),
        "an underrun tells the turn nothing"
    );
}

#[test]
fn a_stream_that_dies_tells_lost_for_the_running_the_waiting_and_the_kept() {
    let mut out = FakeOut::default();
    out.writes
        .extend([OutWrite::Take(10), OutWrite::Fatal("the device went away")]);
    let mut rig = rig(out);
    for (token, mark) in [("t-a", 1), ("t-b", 2), ("t-c", 3), ("t-d", 4)] {
        rig.spoken
            .send(ready(token, 1, "Words.", 50, mark))
            .unwrap();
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
    assert_eq!(
        rig.troubles(),
        [Trouble::PlaybackDied {
            detail: lines[5]["detail"].as_str().unwrap().to_owned(),
        }]
    );
    let fates = rig.fates();
    assert_eq!(
        fates,
        [
            (
                "t-a".to_owned(),
                Voice::Started {
                    said: 1,
                    length: FIFTY
                }
            ),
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
        rig.spoken
            .send(ready(token, 1, "Words.", 50, mark))
            .unwrap();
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
        rig.spoken
            .send(ready(token, 1, "Words.", 500, mark))
            .unwrap();
    }
    rig.step(0, 2).unwrap();
    rig.spoken.send(ready("t-e", 1, "Late.", 50, 5)).unwrap();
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

#[test]
fn a_cut_ends_the_running_play_cut_drops_the_kept_clip_and_leaves_another_turns_plays() {
    let mut out = FakeOut::default();
    out.writes.extend([OutWrite::Take(10); 4]);
    let mut rig = rig(out);
    // One running and two waiting fill the queue; the fourth is kept.
    for (token, said, mark) in [("t-a", 1, 1), ("t-b", 1, 2), ("t-b", 2, 3), ("t-a", 2, 4)] {
        rig.spoken
            .send(ready(token, said, "Words.", 500, mark))
            .unwrap();
    }
    rig.step(0, 2).unwrap();
    let _ = rig.lines();
    let _ = rig.fates();
    rig.cuts.send(turn("t-a")).unwrap();
    rig.step(640, 1).unwrap();
    let lines = rig.lines();
    assert_eq!(
        events(&lines),
        ["playback_dropped", "playback_ended", "playback_started"]
    );
    assert_eq!(lines[0]["reason"], "cut");
    assert_eq!(lines[0]["text"], "Words.");
    assert_eq!(lines[0]["at_frame"], 640);
    assert_eq!(lines[1]["reason"], "cut");
    assert_eq!(lines[1]["play"], 1);
    assert_eq!(lines[1]["frames"], 20);
    assert_eq!(lines[2]["play"], 2);
    assert_eq!(
        rig.fates(),
        [
            ("t-a".to_owned(), Voice::Lost),
            ("t-a".to_owned(), Voice::Cut),
            (
                "t-b".to_owned(),
                Voice::Started {
                    said: 1,
                    length: Duration::from_micros(31_250)
                }
            ),
        ]
    );
}

#[test]
fn a_cut_evicts_every_waiting_play_of_its_turn() {
    let mut out = FakeOut::default();
    out.writes.extend([OutWrite::Take(10); 4]);
    let mut rig = rig(out);
    for (token, said) in [("t-b", 1), ("t-a", 1), ("t-a", 2)] {
        rig.spoken
            .send(ready(token, said, "Words.", 500, 1))
            .unwrap();
    }
    // The second step's offer queues the third behind the one running.
    rig.step(0, 2).unwrap();
    let _ = rig.lines();
    let _ = rig.fates();
    rig.cuts.send(turn("t-a")).unwrap();
    rig.step(640, 1).unwrap();
    let lines = rig.lines();
    assert_eq!(events(&lines), ["playback_evicted", "playback_evicted"]);
    assert!(lines.iter().all(|l| l["reason"] == "cut"), "{lines:?}");
    assert_eq!(
        rig.fates(),
        [
            ("t-a".to_owned(), Voice::Lost),
            ("t-a".to_owned(), Voice::Lost),
        ]
    );
}

#[test]
fn a_clip_arriving_after_its_turns_cut_is_dropped_until_the_marker_passes() {
    let mut rig = rig(FakeOut::default());
    rig.cuts.send(turn("t-a")).unwrap();
    rig.step(0, 1).unwrap();
    // Nothing of the turn's was held: the cut writes nothing.
    assert!(rig.lines().is_empty());
    rig.spoken
        .send(ready("t-a", 1, "Too late.", 50, 1))
        .unwrap();
    rig.step(320, 1).unwrap();
    let lines = rig.lines();
    assert_eq!(events(&lines), ["speech_synthesised", "playback_dropped"]);
    assert_eq!(lines[1]["text"], "Too late.");
    assert_eq!(rig.fates(), [("t-a".to_owned(), Voice::Lost)]);

    // After the marker the turn is forgotten: a clip of it plays.
    rig.spoken
        .send(Spoken::CutPassed { owner: turn("t-a") })
        .unwrap();
    rig.spoken.send(ready("t-a", 2, "Again.", 50, 2)).unwrap();
    rig.step(640, 1).unwrap();
    assert_eq!(
        events(&rig.lines()),
        ["speech_synthesised", "playback_started"]
    );
}

#[test]
fn a_cut_and_its_marker_sent_within_one_step_drop_the_clip_kept_in_it_and_forget_the_turn() {
    let (cut_tx, cut_rx) = mpsc::channel::<(Sender<Spoken>, Sender<Owner>)>();
    let mut count = counting();
    let mut senders = None;
    let clocks = Box::new(move || {
        // At the first line written, the pipeline's thread cuts the turn:
        // the cut, then its marker.
        if senders.is_none()
            && let Ok((spoken, cuts)) = cut_rx.try_recv()
        {
            cuts.send(turn("t-a")).unwrap();
            spoken
                .send(Spoken::CutPassed { owner: turn("t-a") })
                .unwrap();
            senders = Some((spoken, cuts));
        }
        count()
    }) as Box<dyn FnMut() -> ClockPair>;
    let mut rig = rig_with(FakeOut::default(), clocks);
    cut_tx.send((rig.spoken.clone(), rig.cuts.clone())).unwrap();
    rig.spoken.send(ready("t-a", 1, "Kept.", 50, 1)).unwrap();
    rig.step(0, 1).unwrap();
    let lines = rig.lines();
    assert_eq!(events(&lines), ["speech_synthesised", "playback_dropped"]);
    assert_eq!(rig.fates(), [("t-a".to_owned(), Voice::Lost)]);

    rig.spoken.send(ready("t-a", 2, "Later.", 50, 2)).unwrap();
    rig.step(320, 1).unwrap();
    assert_eq!(
        events(&rig.lines()),
        ["speech_synthesised", "playback_started"]
    );
}

#[test]
fn a_stream_that_dies_at_a_cut_ends_the_step_and_tells_lost_for_everything_held() {
    let mut out = FakeOut::default();
    out.writes.extend([OutWrite::Take(10); 4]);
    out.stop_fails = true;
    let mut rig = rig(out);
    // One running and two waiting fill the queue; the fourth is kept.
    for (token, said, mark) in [("t-a", 1, 1), ("t-b", 1, 2), ("t-b", 2, 3), ("t-c", 1, 4)] {
        rig.spoken
            .send(ready(token, said, "Words.", 500, mark))
            .unwrap();
    }
    rig.step(0, 2).unwrap();
    let _ = rig.lines();
    let _ = rig.fates();
    rig.cuts.send(turn("t-a")).unwrap();
    rig.spoken.send(ready("t-d", 1, "Later.", 50, 5)).unwrap();
    assert_eq!(rig.step(640, 1), Err(Died));
    let lines = rig.lines();
    assert_eq!(
        events(&lines),
        ["playback_failed", "playback_evicted", "playback_evicted"]
    );
    assert_eq!(lines[0]["reason"], "stream_died");
    assert_eq!(lines[0]["play"], 1);
    assert_eq!(
        rig.fates(),
        [
            ("t-a".to_owned(), Voice::Lost),
            ("t-b".to_owned(), Voice::Lost),
            ("t-b".to_owned(), Voice::Lost),
            ("t-c".to_owned(), Voice::Lost),
        ]
    );
}

#[test]
fn a_stream_that_dies_at_a_cut_taken_at_its_marker_reads_nothing_behind_the_marker() {
    let (cut_tx, cut_rx) = mpsc::channel::<(Sender<Spoken>, Sender<Owner>)>();
    let mut count = counting();
    let mut senders = None;
    let clocks = Box::new(move || {
        // At the first line written once armed, after the step has taken
        // its waiting cuts: the cut, its marker, and a clip behind it.
        if senders.is_none()
            && let Ok((spoken, cuts)) = cut_rx.try_recv()
        {
            cuts.send(turn("t-a")).unwrap();
            spoken
                .send(Spoken::CutPassed { owner: turn("t-a") })
                .unwrap();
            spoken.send(ready("t-d", 1, "Behind.", 50, 5)).unwrap();
            senders = Some((spoken, cuts));
        }
        count()
    }) as Box<dyn FnMut() -> ClockPair>;
    let mut out = FakeOut::default();
    out.writes.extend([OutWrite::Take(10); 4]);
    out.stop_fails = true;
    let mut rig = rig_with(out, clocks);
    // One running and two waiting fill the queue.
    for (token, said, mark) in [("t-a", 1, 1), ("t-b", 1, 2), ("t-b", 2, 3)] {
        rig.spoken
            .send(ready(token, said, "Words.", 500, mark))
            .unwrap();
    }
    rig.step(0, 2).unwrap();
    let _ = rig.lines();
    let _ = rig.fates();
    cut_tx.send((rig.spoken.clone(), rig.cuts.clone())).unwrap();
    // Its line arms the cut; the clip is kept, the queue being full.
    rig.spoken.send(ready("t-c", 1, "Kept.", 50, 4)).unwrap();
    assert_eq!(rig.step(640, 1), Err(Died));
    let lines = rig.lines();
    assert_eq!(
        events(&lines),
        [
            "speech_synthesised",
            "playback_failed",
            "playback_evicted",
            "playback_evicted"
        ]
    );
    assert_eq!(lines[0]["text"], "Kept.");
    assert_eq!(lines[1]["reason"], "stream_died");
    assert_eq!(lines[1]["play"], 1);
    assert_eq!(
        rig.fates(),
        [
            ("t-a".to_owned(), Voice::Lost),
            ("t-b".to_owned(), Voice::Lost),
            ("t-b".to_owned(), Voice::Lost),
            ("t-c".to_owned(), Voice::Lost),
        ]
    );
}

#[test]
fn a_cut_after_the_stream_died_is_refused_dead() {
    let mut out = FakeOut::default();
    out.writes.extend([OutWrite::Fatal("the device went away")]);
    let mut rig = rig(out);
    rig.spoken.send(ready("t-a", 1, "Words.", 50, 1)).unwrap();
    assert_eq!(rig.step(0, 1), Err(Died));
    let _ = rig.lines();
    let _ = rig.fates();
    rig.cuts.send(turn("t-a")).unwrap();
    assert_eq!(rig.replies.stop(320, &mut rig.lines), Ok(()));
    let lines = rig.lines();
    assert_eq!(events(&lines), ["playback_cut_refused"]);
    assert_eq!(lines[0]["reason"], "stream_dead");
    assert_eq!(lines[0]["at_frame"], 320);
    assert!(rig.fates().is_empty());
}

#[test]
fn a_cut_of_a_play_that_may_not_be_interrupted_is_refused_and_changes_nothing() {
    let mut out = FakeOut::default();
    out.writes.extend([OutWrite::Take(10); 4]);
    let mut rig = rig(out);
    let Spoken::Ready {
        owner,
        said,
        text,
        clip,
        made,
        frames,
        took,
        ..
    } = ready("t-a", 1, "Hear me.", 500, 1)
    else {
        unreachable!()
    };
    rig.spoken
        .send(Spoken::Ready {
            owner,
            said,
            text,
            interruptible: false,
            clip,
            made,
            frames,
            took,
        })
        .unwrap();
    rig.step(0, 1).unwrap();
    let _ = rig.lines();
    let _ = rig.fates();
    rig.cuts.send(turn("t-a")).unwrap();
    rig.step(320, 1).unwrap();
    let lines = rig.lines();
    assert_eq!(events(&lines), ["playback_cut_refused"]);
    assert_eq!(lines[0]["reason"], "not_interruptible");
    assert_eq!(lines[0]["at_frame"], 320);
    assert!(rig.fates().is_empty());
}
