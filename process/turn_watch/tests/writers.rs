//! The operator's view held to the real writers of every line that puts a
//! health item in trouble or takes one out. Each line is written by its own
//! library into a buffer, handed to a [`View`], and the item's state read
//! back; the view flags none of them.
//!
//! **Clocks.** The clock readings and frame indices handed to the writers
//! are fixed figures on no running clock; the view shows them and compares
//! none of them.

// TODO(quality-told-fixtures-are-hand-copied-writer-shapes-and-already-drifted):
// write the told lines whose writers take plain values here too, so each
// sentence is read from its real writer's line and not only from a fixture.

use std::fmt;
use std::path::Path;
use std::time::Duration;

use alert_bus::{Outcome, Raised};
use alert_policy::{Kind, NotRaised};
use alsa_pcm::ClockPair;
use audio_input::ChannelRole;
use brain_codec::TurnRef;
use brain_link::Said;
use brenn_stage::{Address, EpochId, Span, StreamKey};
use bus::{Alert, AlertFailure, CallFailure, End, Facts, Severity};
use capture_lines::{CaptureLines, FailReason};
use event_lines::Lines;
use front_end_lines::Stopped;
use operator_view::{Item, Shown, State, View};
use playback_lines::{InPlay, NotSynthesised, Synthesised, Unsynthesised};
use transcript::{Failure, FailureKind, Transcript};
use turn_lines::{Input, Placed, Stopping};
use xvf_routing::{NotRestored, OpAll, PACKING_OFF};
use xvf3800_ctrl::{AUDIO_MGR_OP_ALL_CMD, AUDIO_MGR_OP_PACKED_CMD, ControlTransport, STATUS_DONE};

const AT: ClockPair = ClockPair {
    mono_us: 1_000,
    wall_us: 1_764_000_000_000_000,
};

const ROUTE: &str = "pod";
const REPLIES: &str = "brenn:pod.replies";
const UTTERANCES: &str = "brenn:pod.utterances";

type Out = Lines<Vec<u8>>;

fn lines() -> Out {
    Lines::new("writers_test", Vec::new())
}

/// What `write` writes on fresh lines.
fn written(write: impl FnOnce(&mut Out)) -> Vec<u8> {
    let mut lines = lines();
    write(&mut lines);
    lines.into_inner()
}

/// What `write` writes through a capture's lines.
fn captured(write: impl FnOnce(&mut CaptureLines<Vec<u8>>)) -> Vec<u8> {
    let mut capture = CaptureLines::new(lines());
    write(&mut capture);
    capture.into_inner()
}

/// A view, and everything it has shown.
#[derive(Default)]
struct Watched {
    view: View,
    shown: String,
}

impl Watched {
    /// Hands every line of `bytes` to the view, shown, and panics where the
    /// view flagged any of them.
    fn hand(&mut self, bytes: Vec<u8>) -> &mut Self {
        let text = String::from_utf8(bytes).unwrap();
        assert!(!text.is_empty(), "the writer wrote nothing");
        for line in text.lines() {
            self.view.line(line, Shown::Yes, &mut self.shown);
        }
        assert_eq!(
            self.view.state(Item::View),
            State::Ok,
            "the view flagged\n{text}\nand showed\n{}",
            self.shown
        );
        self
    }

    /// Panics unless `item` is in `state`.
    fn is(&mut self, item: Item, state: State) -> &mut Self {
        assert_eq!(
            self.view.state(item),
            state,
            "{}:\n{}",
            item.name(),
            self.shown
        );
        self
    }
}

fn front_end_stopped(end: front_end_lines::End, detail: Option<&str>) -> Vec<u8> {
    written(|l| {
        front_end_lines::stopped(
            l,
            &Stopped {
                blocks_offered: 100,
                blocks_dropped_queue_full: 1,
                blocks_dropped_catching_up: 1,
                frames_dropped: 640,
                end,
                detail,
            },
        )
    })
}

fn stream_died() -> Vec<u8> {
    captured(|c| c.failed_as(FailReason::StreamDied, "the stream died", Some(4_800), AT))
}

fn capture_stopped() -> Vec<u8> {
    captured(|c| c.stopped(16_000, 0, AT))
}

#[test]
fn the_capture_s_failures_put_it_in_trouble_and_a_clean_stop_does_not() {
    use front_end_lines::End as FrontEnd;

    Watched::default()
        .hand(front_end_stopped(FrontEnd::Stopped, None))
        .is(Item::Capture, State::Ok)
        .hand(capture_stopped())
        .is(Item::Capture, State::Ok)
        .is(Item::Stop, State::Ok);

    Watched::default()
        .hand(stream_died())
        .is(Item::Capture, State::Trouble)
        .is(Item::Stop, State::Trouble);
    Watched::default()
        .hand(written(|l| {
            front_end_lines::failed(l, 4_800, &"the turn record cannot be written")
        }))
        .is(Item::Capture, State::Trouble);
    Watched::default()
        .hand(written(|l| {
            front_end_lines::failed(
                l,
                4_800,
                &"the front end did not keep up: no block was taken for it for 160000 \
                  frames of the capture; its thread is left to itself",
            )
        }))
        .is(Item::Capture, State::Trouble);
    for end in [FrontEnd::Failed, FrontEnd::Stalled] {
        Watched::default()
            .hand(front_end_stopped(end, Some("it failed")))
            .is(Item::Capture, State::Trouble);
    }
}

fn said(said: Said) -> Vec<u8> {
    written(|l| brain_lines::emit(l, &said))
}

fn attached() -> Vec<u8> {
    said(Said::Attached(Facts {
        session: "s-1".to_owned(),
        protocol: 6,
        max_body_bytes: 65_536,
        alert_granted: true,
    }))
}

#[test]
fn the_bus_is_in_trouble_while_detached_and_after_it_ends() {
    Watched::default()
        .hand(attached())
        .is(Item::Bus, State::Ok)
        .hand(said(Said::Detached {
            detail: "transport closed (1006)".to_owned(),
        }))
        .is(Item::Bus, State::Trouble)
        .hand(attached())
        .is(Item::Bus, State::Ok)
        .hand(said(Said::Ended(End::CredentialRejected { status: 401 })))
        .is(Item::Bus, State::Trouble);
}

fn subscribed() -> Vec<u8> {
    said(Said::Listening {
        route: ROUTE.to_owned(),
        channel: REPLIES.to_owned(),
        replay_count: 0,
        gap: None,
    })
}

#[test]
fn a_channel_is_in_trouble_while_unavailable() {
    Watched::default()
        .hand(subscribed())
        .is(Item::Channels, State::Ok)
        .hand(said(Said::NotListening {
            route: ROUTE.to_owned(),
            channel: REPLIES.to_owned(),
            retry_in: Duration::from_secs(30),
            failure: Some(CallFailure::TimedOut),
        }))
        .is(Item::Channels, State::Trouble)
        .hand(subscribed())
        .is(Item::Channels, State::Ok);
}

fn transcript(heard: Result<Transcript, Failure>) -> Vec<u8> {
    let utterance = Address {
        stream: StreamKey(2),
        epoch: EpochId(0xab),
        span: Span::new(1_600, 32_000).unwrap(),
    };
    let placed = Placed {
        at: Some(Address {
            span: Span::new(32_000, 32_000).unwrap(),
            ..utterance
        }),
        now: Duration::from_millis(2_000),
    };
    written(|l| turn_lines::input(l, &placed, &Input::Transcript { utterance, heard }))
}

fn heard() -> Vec<u8> {
    transcript(Ok(Transcript {
        text: "what time is it".to_owned(),
        confidence: None,
    }))
}

#[test]
fn transcription_is_in_trouble_while_the_last_transcript_failed() {
    Watched::default()
        .hand(heard())
        .is(Item::Transcription, State::Ok)
        .hand(transcript(Err(Failure {
            kind: FailureKind::Unreachable,
            detail: "connection refused".to_owned(),
        })))
        .is(Item::Transcription, State::Trouble)
        .hand(heard())
        .is(Item::Transcription, State::Ok);
}

fn turn() -> TurnRef {
    TurnRef::new("41").unwrap()
}

fn sent() -> Vec<u8> {
    said(Said::Sent {
        route: ROUTE.to_owned(),
        turn: turn(),
    })
}

#[test]
fn the_brain_is_in_trouble_while_the_last_utterance_publish_failed() {
    Watched::default()
        .hand(sent())
        .is(Item::Brain, State::Ok)
        .hand(said(Said::SendFailed {
            route: ROUTE.to_owned(),
            channel: UTTERANCES.to_owned(),
            turn: turn(),
            failure: CallFailure::TimedOut,
        }))
        .is(Item::Brain, State::Trouble)
        .hand(sent())
        .is(Item::Brain, State::Ok);
}

const TEXT: &str = "It is noon.";
const URL: &str = "http://127.0.0.1:1";

fn synthesised() -> Vec<u8> {
    written(|l| {
        playback_lines::synthesised(
            l,
            Synthesised {
                text: TEXT,
                url: URL,
                model: "tts-1",
                voice: "alloy",
                rate_hz: 16_000,
                channels: 1,
                frames: 1_600,
                elapsed_us: 120_000,
                gain_db: -6.0,
                clipped_samples: 0,
            },
            AT,
        )
    })
}

#[test]
fn synthesis_is_in_trouble_while_the_last_was_not_synthesised() {
    let why = Unsynthesised::Source(Failure {
        kind: FailureKind::TimedOut,
        detail: "no answer in 10 s".to_owned(),
    });
    Watched::default()
        .hand(synthesised())
        .is(Item::Synthesis, State::Ok)
        .hand(written(|l| {
            playback_lines::not_synthesised(
                l,
                NotSynthesised {
                    text: TEXT,
                    url: URL,
                    model: "tts-1",
                    voice: "alloy",
                    why: &why,
                    elapsed_us: 10_000_000,
                },
                AT,
            )
        }))
        .is(Item::Synthesis, State::Trouble)
        .hand(synthesised())
        .is(Item::Synthesis, State::Ok);
}

#[test]
fn playback_is_in_trouble_after_it_failed() {
    Watched::default()
        .hand(written(|l| {
            playback_lines::failed(
                l,
                playback_lines::FailReason::StreamDied,
                &"the device went away",
                Some(InPlay {
                    play: 1,
                    frames: 800,
                    at_frame: 48_000,
                }),
                AT,
            )
        }))
        .is(Item::Playback, State::Trouble);
    Watched::default()
        .hand(written(|l| {
            playback_lines::failed(
                l,
                playback_lines::FailReason::Open,
                &"no such device",
                None,
                AT,
            )
        }))
        .is(Item::Playback, State::Trouble);
}

const CHECKPOINT: &str = "run-0003-abcdef-0001.checkpoint.bin";

fn checkpoint_written() -> Vec<u8> {
    written(|l| turn_lines::checkpoint_written(l, CHECKPOINT, 4_096))
}

#[test]
fn the_record_is_in_trouble_while_the_last_checkpoint_failed() {
    Watched::default()
        .hand(checkpoint_written())
        .is(Item::Record, State::Ok)
        .hand(written(|l| {
            turn_lines::checkpoint_failed(l, CHECKPOINT, "no space left on device")
        }))
        .is(Item::Record, State::Trouble)
        .hand(checkpoint_written())
        .is(Item::Record, State::Ok);
}

fn alert(raised: Raised) -> Vec<u8> {
    let outcome = Outcome {
        kind: Kind::Transcriber,
        alert: Alert {
            severity: Severity::Warning,
            title: "speech-to-text failed: unreachable".to_owned(),
            body: "flex_assistant, pod kitchen\nconnection refused".to_owned(),
        },
        earlier: 3,
        raised,
    };
    written(|l| alert_bus::line(l, &outcome))
}

#[test]
fn alerts_are_in_trouble_while_the_last_was_not_handed_off() {
    Watched::default()
        .hand(alert(Raised::HandedOff))
        .is(Item::Alerts, State::Ok)
        .hand(alert(Raised::NotHandedOff(AlertFailure::TimedOut)))
        .is(Item::Alerts, State::Trouble)
        .hand(alert(Raised::NotRaised(NotRaised::HeldDown)))
        .is(Item::Alerts, State::Trouble)
        .hand(alert(Raised::HandedOff))
        .is(Item::Alerts, State::Ok)
        .hand(alert(Raised::NotRaised(NotRaised::OncePerRun)))
        .is(Item::Alerts, State::Ok);
}

/// A chip's routing registers that apply the first write and report every
/// later one done without applying it, so a restore after the first write
/// does not hold.
struct Chip {
    op_all: OpAll,
    writes: usize,
}

#[derive(Debug)]
struct ChipError;

impl fmt::Display for ChipError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("unreached")
    }
}

impl ControlTransport for Chip {
    type Error = ChipError;

    fn control_read_once(
        &mut self,
        _resid: u8,
        cmd: u8,
        payload: &mut [u8],
        _attempt: u32,
    ) -> Result<u8, ChipError> {
        match cmd {
            AUDIO_MGR_OP_ALL_CMD => payload.copy_from_slice(&self.op_all),
            AUDIO_MGR_OP_PACKED_CMD => payload.copy_from_slice(&PACKING_OFF),
            _ => panic!("read of cmd {cmd}"),
        }
        Ok(STATUS_DONE)
    }

    fn control_write_once(
        &mut self,
        _resid: u8,
        _cmd: u8,
        payload: &[u8],
        _attempt: u32,
    ) -> Result<u8, ChipError> {
        if self.writes == 0 {
            self.op_all = payload.try_into().unwrap();
        }
        self.writes += 1;
        Ok(STATUS_DONE)
    }

    fn delay_ms(&mut self, _ms: u32) {}
}

fn told_unrestored(_: &NotRestored) {}

/// `routing_read` and `routing_written`, then `routing_restore_failed`,
/// written by a routing settled on a [`Chip`] and put back.
fn routing_not_restored() -> Vec<u8> {
    const AS_FOUND: OpAll = [8, 0, 1, 0, 1, 2, 7, 3, 1, 1, 1, 3];
    let roles: Vec<ChannelRole> = "reference,beam1,mic0,mic1,mic2,mic3"
        .split(',')
        .map(|r| r.parse().unwrap())
        .collect();
    let mut chip = Chip {
        op_all: AS_FOUND,
        writes: 0,
    };
    written(|l| {
        let settled = route_lines::settle(
            &mut chip,
            Path::new("/dev/bus/usb/005/005"),
            &roles,
            told_unrestored,
            l,
        )
        .expect("the routing is settled");
        assert!(settled.written());
        assert!(route_lines::restore(settled, l).is_err());
    })
}

#[test]
fn the_stop_is_in_trouble_unless_the_capture_stopped_as_asked() {
    Watched::default()
        .hand(capture_stopped())
        .is(Item::Stop, State::Ok);
    for reason in [Stopping::BusEnded, Stopping::ThreadPanicked] {
        Watched::default()
            .hand(written(|l| turn_lines::assistant_stopping(l, reason)))
            .is(Item::Stop, State::Trouble);
    }
    Watched::default()
        .hand(stream_died())
        .is(Item::Stop, State::Trouble);
    Watched::default()
        .hand(routing_not_restored())
        .is(Item::Stop, State::Trouble);
}
