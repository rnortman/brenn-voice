//! `wake_score`: run the openWakeWord scorer over one channel of a recorded
//! frame log and print every score.
//!
//! ```text
//! wake_score --log <PATH> --channel <NAME> --head <FILE> --threshold <T> [--gain-db <DB>]
//! ```
//!
//! The recording must be at the scorer's 16 kHz, in 16-bit samples, with its
//! channels named; `--channel` picks one by name. `--head` names the
//! file of the openWakeWord wake head the channel is scored by, and has no
//! default: a threshold is tuned for one head. The file is read and loaded,
//! and the head's shape checked, before the recording is opened. `--threshold`, inside
//! (0, 1), is handed to the scorer's fire step on every chunk. `--gain-db`
//! multiplies every sample by `10^(dB/20)` before it is scored, rounded to
//! nearest and saturated to the 16-bit range; it is a measurement's knob, and
//! absent the samples are scored as recorded. A `--gain-db` whose factor is
//! not finite and above zero is refused. The process embeds openWakeWord's
//! front, its two graphs, through `//sansio/openwakeword_graphs`, reads the
//! head through `//io/wake_head_files`, and scores with the front and that
//! head.
//!
//! It finds no run and compares the head with nothing. The heads a run
//! scored with are stated beside its recording, in
//! `<run>-<record_id>-0000000000.heads.json`: each word's name, its `model`
//! as stated, the absolute path it was read from and the SHA-256 of the
//! bytes that scored.
//!
//! The recording's header must state its `timebase`: the scored channel is
//! keyed with the recorded stream's key, and its frames keep the recording's
//! indices, which count the recorded clock in the header's epoch.
//!
//! Prints event lines on stdout, every frame index the recording's own:
//!
//! - `stream`: `stream_key`, `clock_id`, `nominal_rate_hz` (the hello's
//!   rate), `epoch_id` (16 hex digits), `host_boot_id` and `channel`, the
//!   channel scored; the first line. Every frame index on every later line is
//!   of that stream in that epoch, so the lines together state the full
//!   address of what was scored.
//! - `warmup`: `chunks`, `first_chunk_end_frame`, `last_chunk_end_frame`; the
//!   chunks scored nothing after a start or a reset, printed when the first
//!   score after them arrives, or at a reset or the tail if none does.
//! - `score`: `end_frame`, `score`; every scored chunk. `end_frame` is the
//!   frame after the last one the score saw.
//! - `fire`: `score`, `wake_end_frame`; every fire, after its chunk's `score`
//!   line. `wake_end_frame` is one chunk before the firing score's
//!   `end_frame`.
//! - `reset`: `reason`, `at_frame`, `resume_frame`, and for a loss `cause` and
//!   `samples` (null when unknown). The scorer starts over at `resume_frame`
//!   wherever the audio does not continue from `at_frame`: at a loss
//!   (`loss`), at an index jump the log reports (`gap`, `overlap`), and at any
//!   other audio that does not start where the last ended (`index`).
//! - `summary`: `chunks_scored`, `fires`, `max_score` and
//!   `max_score_end_frame` (both null when nothing scored), `samples_clipped`,
//!   and `tail`, the log's tail verdict; the last line.
//!
//! A trailing partial chunk is not scored: padding it would score samples the
//! recording does not hold.
//!
//! Exit status 0 when the run reached the log's tail and printed its last
//! line, whatever the tail's verdict; 1, with the reason on stderr, for a
//! head that cannot be read or that the scorer refuses, the reason naming
//! its path, a recording the scorer cannot take, a channel the recording does not name, a
//! recording whose header states no `timebase`, or a failed read, write or
//! inference; 2 for a command line this does not understand.
//!
//! A loss of known length and a loss of unknown length (a break of the
//! recorded clock) each reset the scorer: to it each is a discontinuity. One
//! file is one epoch, and a later file of a series is scored alone.

mod cli;

use std::ffi::OsString;
use std::io::{self, BufWriter, Read, Write};
use std::num::NonZeroU32;
use std::process::ExitCode;

use brenn_stage::{
    ClockId, ClockSpec, EpochId, FrameSource, Message, Planar, StreamClocks, StreamKey,
};
use frame_log::{AudioStep, Step, Walk};
use openwakeword::{ChunkScore, HeadScore, OWW_SAMPLE_RATE_HZ};
use serde::Serialize;
use wake_scoring_pipeline::{ChannelScorer, Models};
use wire_frames::wide::LossCause;
use wire_frames::wire::{ChannelSource, Codec, Hello};

const EXIT_OK: u8 = 0;
const EXIT_FAILED: u8 = 1;
const EXIT_USAGE: u8 = 2;

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let code = run(&args, &mut io::stdout().lock(), &mut io::stderr().lock());
    ExitCode::from(code)
}

/// Score what `args` asks for onto `out`, reporting a failure or a command
/// line not understood on `err`; returns the exit status.
fn run(args: &[OsString], out: &mut impl Write, err: &mut impl Write) -> u8 {
    let args = match cli::parse(args) {
        Ok(args) => args,
        Err(e) => {
            // Nothing is left to report a failed write of the usage on.
            let _ = writeln!(err, "wake_score: {e}\n{}", cli::USAGE);
            return EXIT_USAGE;
        }
    };
    match score(&args, BufWriter::new(out)) {
        Ok(()) => EXIT_OK,
        Err(e) => {
            let _ = writeln!(err, "wake_score: {e}");
            EXIT_FAILED
        }
    }
}

/// Walk the log, scoring the channel asked for, and print the lines.
fn score(args: &cli::Args, out: impl Write) -> Result<(), String> {
    let models: Models = wake_head_files::read(&[args.head.as_path()])
        .and_then(|heads| heads.models())
        .map_err(|e| e.to_string())?
        .into();
    let reader = frame_log_file::open(&args.log)
        .map_err(|e| format!("opening {}: {e}", args.log.display()))?;
    let mut walk = frame_log::walk(reader);
    let read = |e: io::Error| format!("reading {}: {e}", args.log.display());
    // The walker yields the hello first and, for a hello whose channels are
    // described, the `Describe` directly after it; a log that does neither
    // ends the walk there.
    let (channels, rate_hz) = match walk.next().transpose().map_err(read)? {
        Some(Step::Hello { hello, .. }) => (accept(&hello)?, hello.sample_rate_hz),
        _ => return Err(stopped("the log has no hello", &walk)),
    };
    let channel = match walk.next().transpose().map_err(read)? {
        Some(Step::Describe { description, .. }) => {
            let names = &description.channel_names;
            names
                .iter()
                .position(|n| *n == args.channel)
                .ok_or_else(|| {
                    format!(
                        "the recording has no channel {:?}; it has {}",
                        args.channel,
                        names.join(", ")
                    )
                })?
        }
        _ => return Err(stopped("the log ends before its channels are named", &walk)),
    };
    // TODO(replay-of-recordings-without-timebase): a recording made before
    // the header stated its `timebase` is refused here, and nothing scores it.
    let timebase = walk
        .meta()
        .capture
        .as_ref()
        .and_then(|c| c.timebase.clone())
        .ok_or("the recording states no stream key, clock or epoch")?;
    let key = StreamKey(timebase.stream_key);
    let nominal_hz = NonZeroU32::new(rate_hz).expect("the scorer's rate is not zero");
    let mut clocks = StreamClocks::<1>::new();
    clocks
        .register(
            key,
            ClockSpec {
                id: ClockId(timebase.clock_id),
                nominal_hz,
            },
        )
        .expect("an empty table of one takes a stream");
    // With one stream registered, `shared` has nothing to refuse: it returns
    // the clock registered above.
    let clock = clocks
        .shared(&[key])
        .expect("the recorded stream is registered");
    let epoch = EpochId(
        timebase
            .epoch
            .id_bits()
            .expect("the reader refuses a header whose epoch is not 16 hex digits"),
    );
    let mut scorer = Scorer {
        scorer: ChannelScorer::new(&models),
        models,
        threshold: args.threshold,
        gain: args.gain_db.map(wake_scoring_front_end::gain_factor),
        out,
        channels,
        channel,
        key,
        next_frame: None,
        samples: Vec::new(),
        messages: Vec::new(),
        warmup: None,
        chunks_scored: 0,
        fires: 0,
        max: None,
        samples_clipped: 0,
    };
    scorer.stream_line(clock, epoch, &timebase.host_boot_id, &args.channel)?;
    for step in walk.by_ref() {
        match step.map_err(read)? {
            Step::Audio(audio) => scorer.audio(&audio)?,
            Step::Loss {
                cause,
                at_frame,
                samples,
                ..
            } => {
                scorer.reset(Reset {
                    reason: "loss",
                    at_frame,
                    // The walker refuses a loss whose end overflows.
                    resume_frame: at_frame + samples.unwrap_or(0),
                    cause: Some(cause),
                    samples: Some(samples),
                })?;
            }
            _ => {}
        }
    }
    let tail = walk
        .tail()
        .expect("a walk that ended without an I/O error has a tail")
        .verdict
        .name();
    scorer.finish(tail)
}

/// `what`, then where the walk ended and why: the walker ends at a record it
/// refuses as well as at the end of the file.
fn stopped<R: Read>(what: &str, walk: &Walk<R>) -> String {
    let tail = walk
        .tail()
        .expect("a walk that ended without an I/O error has a tail");
    format!(
        "{what}: the log is {} at byte {} ({})",
        tail.verdict.name(),
        tail.offset,
        tail.reason()
    )
}

/// The hello's channel count, if the scorer can take the stream it opens.
fn accept(hello: &Hello) -> Result<usize, String> {
    if hello.sample_rate_hz != OWW_SAMPLE_RATE_HZ {
        return Err(format!(
            "the recording is at {} Hz, and the scorer takes {OWW_SAMPLE_RATE_HZ}",
            hello.sample_rate_hz
        ));
    }
    // The walker refuses a hello whose bits and codec disagree.
    if hello.codec != Codec::S16Le {
        return Err(format!(
            "the recording's samples are {}-bit {}, and the scorer takes 16-bit",
            hello.bits_per_sample,
            hello.codec.name()
        ));
    }
    if hello.channel_source != ChannelSource::Described {
        return Err("the recording carries no channel names".to_owned());
    }
    Ok(usize::from(hello.channels))
}

#[derive(Serialize)]
struct StreamLine<'a> {
    stream_key: u32,
    clock_id: u32,
    nominal_rate_hz: u32,
    #[serde(serialize_with = "event_lines::epoch_id")]
    epoch_id: EpochId,
    host_boot_id: &'a str,
    channel: &'a str,
}

#[derive(Serialize)]
struct Warmup {
    chunks: u32,
    first_chunk_end_frame: u64,
    last_chunk_end_frame: u64,
}

#[derive(Serialize)]
struct Score {
    end_frame: u64,
    score: f32,
}

#[derive(Serialize)]
struct Fire {
    score: f32,
    wake_end_frame: u64,
}

#[derive(Serialize)]
struct Reset {
    reason: &'static str,
    at_frame: u64,
    resume_frame: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    cause: Option<LossCause>,
    #[serde(skip_serializing_if = "Option::is_none")]
    samples: Option<Option<u64>>,
}

#[derive(Serialize)]
struct Summary {
    chunks_scored: u64,
    fires: u64,
    max_score: Option<f32>,
    max_score_end_frame: Option<u64>,
    samples_clipped: u64,
    tail: &'static str,
}

/// A run of warm-up chunks not yet printed: how many, and where the first and
/// last end.
#[derive(Clone, Copy)]
struct WarmupRun {
    chunks: u32,
    first_chunk_end: u64,
    last_chunk_end: u64,
}

/// One channel's scoring, and the lines it prints: the glue between the frame
/// log and the scorer. It owns the one buffer of samples the pipeline retains,
/// holds the scorer's state and prints the scorer's messages.
struct Scorer<W: Write> {
    /// The front and the head run on its embeddings.
    models: Models,
    threshold: f32,
    /// The factor every sample is multiplied by; `None` leaves them as
    /// recorded.
    gain: Option<f64>,
    out: W,
    /// The hello's channel count.
    channels: usize,
    /// The index of the channel scored.
    channel: usize,
    /// The recorded stream's key, which the scored channel's frames carry:
    /// they are one channel of that stream, optionally scaled.
    key: StreamKey,
    /// The front's state and the head's; the first span after a start or a
    /// reset anchors both.
    scorer: ChannelScorer,
    /// The frame the stream expects next; `None` before the first audio or
    /// loss.
    next_frame: Option<u64>,
    /// The scored channel's samples of the current audio step, reused.
    samples: Vec<i16>,
    /// The scorer's messages for the current audio step, reused.
    messages: Vec<Message<HeadScore>>,
    /// Unscored chunks since the last start or reset, not yet printed.
    warmup: Option<WarmupRun>,
    chunks_scored: u64,
    fires: u64,
    /// The highest score and its chunk's end.
    max: Option<(f32, u64)>,
    samples_clipped: u64,
}

impl<W: Write> Scorer<W> {
    fn line(&mut self, event: &str, fields: &impl Serialize) -> Result<(), String> {
        let line = event_lines::format_line_at(event_lines::now_ms(), event, fields);
        writeln!(self.out, "{line}").map_err(|e| format!("writing stdout: {e}"))
    }

    /// The `stream` line: the address, apart from its indices, of every frame
    /// the later lines name: the scorer's stream on `clock`, counting in
    /// `epoch`, its readings in boot `host_boot_id`; and the channel scored.
    fn stream_line(
        &mut self,
        clock: ClockSpec,
        epoch: EpochId,
        host_boot_id: &str,
        channel: &str,
    ) -> Result<(), String> {
        let line = StreamLine {
            stream_key: self.key.0,
            clock_id: clock.id.0,
            nominal_rate_hz: clock.nominal_hz.get(),
            epoch_id: epoch,
            host_boot_id,
            channel,
        };
        self.line("stream", &line)
    }

    fn print_warmup(&mut self) -> Result<(), String> {
        match self.warmup.take() {
            Some(run) => self.line(
                "warmup",
                &Warmup {
                    chunks: run.chunks,
                    first_chunk_end_frame: run.first_chunk_end,
                    last_chunk_end_frame: run.last_chunk_end,
                },
            ),
            None => Ok(()),
        }
    }

    /// Start the scorer over at `reset.resume_frame`, and say so.
    fn reset(&mut self, reset: Reset) -> Result<(), String> {
        self.print_warmup()?;
        self.line("reset", &reset)?;
        self.scorer.reset();
        self.next_frame = Some(reset.resume_frame);
        Ok(())
    }

    fn audio(&mut self, audio: &AudioStep) -> Result<(), String> {
        let (channels, channel) = (self.channels, self.channel);
        match self.next_frame {
            Some(next) if audio.first_frame != next => {
                let reason = audio.jump.map_or("index", |jump| jump.kind.name());
                self.reset(Reset {
                    reason,
                    at_frame: next,
                    resume_frame: audio.first_frame,
                    cause: None,
                    samples: None,
                })?;
            }
            _ => {}
        }
        self.samples.clear();
        for frame in audio.pcm.chunks_exact(2 * channels) {
            let at = 2 * channel;
            self.samples
                .push(i16::from_le_bytes([frame[at], frame[at + 1]]));
        }
        if let Some(factor) = self.gain {
            // The parse refuses a gain whose factor is not finite.
            self.samples_clipped += audio_input::gain_s16(&mut self.samples, factor)
                .expect("the gain's factor is finite");
        }
        let one = [self.samples.as_slice()];
        // The walker refuses audio whose end overflows.
        let source = Planar::new(self.key, audio.first_frame, &one)
            .map_err(|e| format!("audio at frame {}: {e}", audio.first_frame))?;
        let span = source.held();
        self.next_frame = Some(span.end());
        self.messages.clear();
        let messages = &mut self.messages;
        self.scorer
            .score(&mut self.models, &source, span, &mut |m| messages.push(m))
            .map_err(|e| format!("scoring: {e}"))?;
        let messages = std::mem::take(&mut self.messages);
        let printed = messages.iter().try_for_each(|m| self.message(m));
        self.messages = messages;
        printed
    }

    fn message(&mut self, message: &Message<HeadScore>) -> Result<(), String> {
        let end = message.span.end();
        let score = match message.body.score {
            ChunkScore::Warmup => {
                self.warmup = Some(match self.warmup {
                    Some(before) => WarmupRun {
                        chunks: before.chunks + 1,
                        last_chunk_end: end,
                        ..before
                    },
                    None => WarmupRun {
                        chunks: 1,
                        first_chunk_end: end,
                        last_chunk_end: end,
                    },
                });
                return Ok(());
            }
            ChunkScore::Score(score) => score,
        };
        self.print_warmup()?;
        self.line(
            "score",
            &Score {
                end_frame: end,
                score,
            },
        )?;
        self.chunks_scored += 1;
        if self.max.is_none_or(|(max, _)| score > max) {
            self.max = Some((score, end));
        }
        if let Some(fire) = self
            .scorer
            .arm(message.body.head, message.span, score, self.threshold)
        {
            self.fires += 1;
            self.line(
                "fire",
                &Fire {
                    score: fire.score,
                    wake_end_frame: fire.wake_end_sample,
                },
            )?;
        }
        Ok(())
    }

    fn finish(mut self, tail: &'static str) -> Result<(), String> {
        self.print_warmup()?;
        let summary = Summary {
            chunks_scored: self.chunks_scored,
            fires: self.fires,
            max_score: self.max.map(|(score, _)| score),
            max_score_end_frame: self.max.map(|(_, end)| end),
            samples_clipped: self.samples_clipped,
            tail,
        };
        self.line("summary", &summary)?;
        self.out.flush().map_err(|e| format!("writing stdout: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, File};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    use audio_input::{ChannelRole, ClockPair, InputBlock, StreamSpec};
    use frame_log::capture_stream::{
        Block, End, Event, Gap, Granted, Limits, MIN_FILE_BYTES, Recording, SampleFormat,
    };
    use frame_log::{
        BuildSource, Device, DeviceControl, Epoch, HostMicros, LogMeta, Timebase, WriterBuild,
        WriterInfo,
    };
    use frame_log_file::LogFile;
    use serde_json::Value;
    use wire_frames::wide::{
        CAPTURE_SCHEMA_VERSION, CaptureFrame, FrontEndDropCause, StreamEndReason, WideFrame,
        encode_wide,
    };
    use wire_frames::wire::{AUDIO_PROTOCOL_VERSION, SegmentStart};

    /// Frames per block, as a 20 ms read at 16 kHz.
    const PERIOD: usize = 320;
    const CHUNK: u64 = 1_280;
    /// The recordings' first frame: not 0, so a position counted from the
    /// stream's start instead of the recording's shows.
    const START: u64 = 48_000;
    /// Silence ahead of the phrase in the `reference` channel.
    const LEAD: usize = 32_000;
    /// Silence after it.
    const TAIL: usize = 16_000;
    /// Where, after the stream's start, the phrase's first fire at 0.5 lands.
    const FIRE_AFTER_START: u64 = 46_080;

    fn wake_phrase() -> Vec<i16> {
        let path = std::env::var("WAKE_PHRASE_WAV").expect("set by the test target");
        let mut reader = hound::WavReader::open(path).unwrap();
        assert_eq!(reader.spec().channels, 1);
        assert_eq!(reader.spec().sample_rate, OWW_SAMPLE_RATE_HZ);
        reader.samples::<i16>().map(Result::unwrap).collect()
    }

    /// The `reference` channel: the phrase between silences. `mic0` is
    /// silence of the same length.
    fn reference() -> Vec<i16> {
        let mut pcm = vec![0; LEAD];
        pcm.extend(wake_phrase());
        pcm.extend(vec![0; TAIL]);
        pcm
    }

    fn recording(rate_hz: u32, sample_format: SampleFormat) -> Recording {
        let period = rate_hz / 50;
        Recording {
            record_id: "0123456789abcdef0123456789abcdef".to_owned(),
            pod_id: "bench".to_owned(),
            writer: WriterInfo {
                program: "test".to_owned(),
                build: WriterBuild {
                    commit: "c".repeat(40),
                    dirty: None,
                    source: BuildSource::Caller,
                },
            },
            device: Device {
                selector: "null".to_owned(),
                card_index: 0,
                card_name: "null".to_owned(),
                card_long_name: "null".to_owned(),
                pcm: "null".to_owned(),
                usb_id: None,
                usb: None,
            },
            granted: Granted {
                rate_hz,
                channels: 2,
                sample_format,
                period_frames: period,
                buffer_frames: 16 * period,
            },
            layout: vec!["reference".to_owned(), "mic0".to_owned()],
            device_control: DeviceControl { performed: false },
            device_state: None,
            timebase: Timebase {
                stream_key: STREAM_KEY,
                clock_id: CLOCK_ID,
                epoch: Epoch::new(EPOCH_ID, 1_794_000_000_000_000),
                host_boot_id: BOOT_ID.to_owned(),
            },
        }
    }

    const STREAM_KEY: u32 = 7;
    const CLOCK_ID: u32 = 3;
    const EPOCH_ID: u64 = 0x0123_4567_89ab_cdef;
    const BOOT_ID: &str = "6f0c1d2e-3f40-4162-8384-95a6b7c8d9e0";

    enum Item {
        /// Blocks of `PERIOD` frames from `first_frame`: `reference()` from
        /// frame `from` on, `frames` long, beside silence.
        Audio {
            first_frame: u64,
            from: usize,
            frames: usize,
        },
        Loss {
            at_frame: u64,
            frames: Option<u64>,
        },
    }

    /// A 16 kHz, 16-bit recording of `items` in a file, ended as stopped.
    fn write_log(items: &[Item]) -> (tempfile::TempDir, PathBuf) {
        write_log_with(items, |_| false)
    }

    /// As [`write_log`], each block whose first frame `front_end_dropped`
    /// names recorded as dropped by the capturing process's front end with
    /// the queue full.
    fn write_log_with(
        items: &[Item],
        front_end_dropped: impl Fn(u64) -> bool,
    ) -> (tempfile::TempDir, PathBuf) {
        let reference = reference();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("capture.framelog");
        let mut w = recording(16_000, SampleFormat::S16Le)
            .open(
                LogFile(File::create_new(&path).unwrap()),
                1_000_000,
                HostMicros(5_000_000),
            )
            .unwrap();
        for item in items {
            match *item {
                Item::Audio {
                    first_frame,
                    from,
                    frames,
                } => {
                    let channel = &reference[from..from + frames];
                    for (i, run) in channel.chunks(PERIOD).enumerate() {
                        let pcm = run
                            .iter()
                            .flat_map(|s| s.to_le_bytes().into_iter().chain([0, 0]))
                            .collect();
                        let first_frame = first_frame + (i * PERIOD) as u64;
                        w.block(Block {
                            mono_us: 1_020_000,
                            wall_us: HostMicros(5_020_000),
                            first_frame,
                            backlog_frames: 0,
                            pcm,
                            front_end_dropped: front_end_dropped(first_frame)
                                .then_some(FrontEndDropCause::QueueFull),
                        })
                        .unwrap();
                    }
                }
                Item::Loss { at_frame, frames } => w
                    .event(
                        1_020_000,
                        Event::Gap(Gap {
                            cause: if frames.is_some() {
                                LossCause::WriterBacklog
                            } else {
                                LossCause::Overrun
                            },
                            at_frame,
                            frames,
                            wall_us: HostMicros(5_020_000),
                            detail: "lost".to_owned(),
                        }),
                    )
                    .unwrap(),
            }
        }
        let at_frame = w.position();
        w.event(
            1_020_100,
            Event::End(End {
                reason: StreamEndReason::Stopped,
                at_frame,
                wall_us: HostMicros(5_020_100),
                detail: "told to stop".to_owned(),
            }),
        )
        .unwrap();
        (dir, path)
    }

    /// The whole `reference()` as one stretch of audio from `START`.
    fn whole() -> (tempfile::TempDir, PathBuf) {
        write_log(&[Item::Audio {
            first_frame: START,
            from: 0,
            frames: reference().len(),
        }])
    }

    struct Ran {
        code: u8,
        out: String,
        err: String,
    }

    fn wake_score(args: &[&dyn AsRef<std::ffi::OsStr>]) -> Ran {
        let args: Vec<OsString> = args.iter().map(|a| a.as_ref().to_owned()).collect();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run(&args, &mut out, &mut err);
        Ran {
            code,
            out: String::from_utf8(out).unwrap(),
            err: String::from_utf8(err).unwrap(),
        }
    }

    /// Every line of the run scoring `hey_jarvis`, asserting it exited 0,
    /// began with a `stream` line and ended with a summary.
    fn all_lines_of(log: &Path, extra: &[&str]) -> Vec<Value> {
        let head = oww_test_data::head_path("hey_jarvis");
        let mut args: Vec<&dyn AsRef<std::ffi::OsStr>> = vec![&"--log", &log, &"--head", &head];
        for a in extra {
            args.push(a);
        }
        let ran = wake_score(&args);
        assert_eq!(ran.code, 0, "{}", ran.err);
        assert!(ran.err.is_empty(), "{}", ran.err);
        let lines: Vec<Value> = ran
            .out
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines[0]["event"], "stream", "{}", ran.out);
        assert_eq!(lines.last().unwrap()["event"], "summary", "{}", ran.out);
        lines
    }

    /// The run's lines after its `stream` line, asserting the run exited 0,
    /// that line states `recording()`'s address and the channel scored, and
    /// the run ended with a summary.
    fn lines_of(log: &Path, extra: &[&str]) -> Vec<Value> {
        let mut lines = all_lines_of(log, extra);
        let channel = extra[extra.iter().position(|a| *a == "--channel").unwrap() + 1];
        let mut stream = lines.remove(0);
        stream.as_object_mut().unwrap().remove("ts_ms");
        assert_eq!(
            stream,
            serde_json::json!({
                "event": "stream", "stream_key": STREAM_KEY, "clock_id": CLOCK_ID,
                "nominal_rate_hz": 16_000, "epoch_id": "0123456789abcdef",
                "host_boot_id": BOOT_ID, "channel": channel
            })
        );
        lines
    }

    fn events<'a>(lines: &'a [Value], event: &str) -> Vec<&'a Value> {
        lines.iter().filter(|l| l["event"] == event).collect()
    }

    fn frame(v: &Value) -> u64 {
        v.as_u64().unwrap()
    }

    #[test]
    fn a_run_that_fires() {
        let (_dir, log) = whole();
        let lines = lines_of(&log, &["--channel", "reference", "--threshold", "0.5"]);
        assert_eq!(lines[0]["event"], "warmup");
        assert_eq!(lines[0]["chunks"], 5);
        assert_eq!(frame(&lines[0]["first_chunk_end_frame"]), START + CHUNK);
        assert_eq!(frame(&lines[0]["last_chunk_end_frame"]), START + 5 * CHUNK);
        assert_eq!(events(&lines, "warmup").len(), 1);

        let scores = events(&lines, "score");
        let chunks = reference().len() as u64 / CHUNK;
        assert_eq!(scores.len() as u64, chunks - 5);
        for (i, s) in scores.iter().enumerate() {
            assert_eq!(frame(&s["end_frame"]), START + (i as u64 + 6) * CHUNK);
        }

        let fires = events(&lines, "fire");
        assert_eq!(fires.len(), 1, "{lines:?}");
        let wake_end = frame(&fires[0]["wake_end_frame"]);
        assert_eq!(wake_end, START + FIRE_AFTER_START);
        let at = lines.iter().position(|l| l["event"] == "fire").unwrap();
        assert_eq!(lines[at - 1]["event"], "score");
        assert_eq!(frame(&lines[at - 1]["end_frame"]), wake_end + CHUNK);
        assert_eq!(lines[at - 1]["score"], fires[0]["score"]);

        let summary = lines.last().unwrap();
        assert_eq!(summary["chunks_scored"], scores.len());
        assert_eq!(summary["fires"], 1);
        let max = scores
            .iter()
            .max_by(|a, b| {
                a["score"]
                    .as_f64()
                    .unwrap()
                    .total_cmp(&b["score"].as_f64().unwrap())
            })
            .unwrap();
        assert_eq!(summary["max_score"], max["score"]);
        assert_eq!(summary["max_score_end_frame"], max["end_frame"]);
        assert!(summary["max_score"].as_f64().unwrap() > 0.5);
        assert_eq!(summary["samples_clipped"], 0);
        assert_eq!(summary["tail"], "ended");
    }

    /// A recording whose blocks the front end partly did not take is scored
    /// as the same recording without the flags: the recorded channel is whole.
    #[test]
    fn a_front_end_loss_changes_no_line() {
        let items = [Item::Audio {
            first_frame: START,
            from: 0,
            frames: reference().len(),
        }];
        let lost = |first: u64| (first / PERIOD as u64).is_multiple_of(3);
        let (_dir, flagged) = write_log_with(&items, lost);
        let (_plain_dir, plain) = write_log(&items);
        let summary = frame_log_file::summarize(&flagged).unwrap();
        assert!(!summary.front_end_losses.is_empty());
        let args = ["--channel", "reference", "--threshold", "0.5"];
        let strip = |lines: Vec<Value>| -> Vec<Value> {
            lines
                .into_iter()
                .map(|mut l| {
                    l.as_object_mut().unwrap().remove("ts_ms");
                    l
                })
                .collect()
        };
        let flagged_lines = strip(all_lines_of(&flagged, &args));
        assert_eq!(flagged_lines, strip(all_lines_of(&plain, &args)));
        assert_eq!(events(&flagged_lines, "fire").len(), 1);
        assert!(events(&flagged_lines, "reset").is_empty());
    }

    #[test]
    fn a_channel_that_does_not_fire() {
        let (_dir, log) = whole();
        let lines = lines_of(&log, &["--channel", "mic0", "--threshold", "0.5"]);
        let scores = events(&lines, "score");
        assert_eq!(scores.len() as u64, reference().len() as u64 / CHUNK - 5);
        assert!(events(&lines, "fire").is_empty());
        let summary = lines.last().unwrap();
        assert_eq!(summary["fires"], 0);
        assert!(summary["max_score"].as_f64().unwrap() < 0.5);
    }

    /// The lines of a reset at `at`, resumed at `resume`, are a `reset` line
    /// followed by a fresh warm-up; every score before it ends by `at`, and
    /// every score after it is a whole number of chunks past `resume`.
    fn assert_resets(lines: &[Value], at: u64, resume: u64) -> Value {
        let resets = events(lines, "reset");
        assert_eq!(resets.len(), 1, "{lines:?}");
        let reset = resets[0].clone();
        assert_eq!(frame(&reset["at_frame"]), at);
        assert_eq!(frame(&reset["resume_frame"]), resume);
        let warmups = events(lines, "warmup");
        assert_eq!(warmups.len(), 2, "{lines:?}");
        assert_eq!(warmups[1]["chunks"], 5);
        assert_eq!(frame(&warmups[1]["first_chunk_end_frame"]), resume + CHUNK);
        let i = lines.iter().position(|l| l["event"] == "reset").unwrap();
        assert_eq!(lines[i + 1]["event"], "warmup");
        for s in events(&lines[..i], "score") {
            assert!(frame(&s["end_frame"]) <= at, "{s} ends past the reset");
        }
        let after: Vec<u64> = events(&lines[i..], "score")
            .iter()
            .map(|s| frame(&s["end_frame"]))
            .collect();
        assert!(!after.is_empty());
        for end in after {
            assert!(
                end > resume && (end - resume).is_multiple_of(CHUNK),
                "{end}"
            );
        }
        reset
    }

    #[test]
    fn a_loss_resets() {
        let cut = 20_000;
        let at = START + cut as u64;
        let (_dir, log) = write_log(&[
            Item::Audio {
                first_frame: START,
                from: 0,
                frames: cut,
            },
            Item::Loss {
                at_frame: at,
                frames: None,
            },
            Item::Audio {
                first_frame: at,
                from: cut,
                frames: reference().len() - cut,
            },
        ]);
        let lines = lines_of(&log, &["--channel", "reference", "--threshold", "0.5"]);
        let reset = assert_resets(&lines, at, at);
        assert_eq!(reset["reason"], "loss");
        assert_eq!(reset["cause"], "overrun");
        assert_eq!(reset["samples"], Value::Null);
    }

    #[test]
    fn a_measured_loss_resumes_after_the_samples_lost() {
        let cut = 20_000;
        let lost = 5_000;
        let at = START + cut as u64;
        let (_dir, log) = write_log(&[
            Item::Audio {
                first_frame: START,
                from: 0,
                frames: cut,
            },
            Item::Loss {
                at_frame: at,
                frames: Some(lost),
            },
            Item::Audio {
                first_frame: at + lost,
                from: cut + lost as usize,
                frames: reference().len() - cut - lost as usize,
            },
        ]);
        let lines = lines_of(&log, &["--channel", "reference", "--threshold", "0.5"]);
        let reset = assert_resets(&lines, at, at + lost);
        assert_eq!(reset["reason"], "loss");
        assert_eq!(reset["cause"], "writer_backlog");
        assert_eq!(reset["samples"], lost);
    }

    #[test]
    fn a_jump_resets() {
        let cut = 20_000;
        let skip = 10_000;
        let at = START + cut as u64;
        let (_dir, log) = write_log(&[
            Item::Audio {
                first_frame: START,
                from: 0,
                frames: cut,
            },
            Item::Audio {
                first_frame: at + skip,
                from: cut + skip as usize,
                frames: reference().len() - cut - skip as usize,
            },
        ]);
        let lines = lines_of(&log, &["--channel", "reference", "--threshold", "0.5"]);
        let reset = assert_resets(&lines, at, at + skip);
        assert_eq!(reset["reason"], "gap");
        assert!(reset.get("cause").is_none() && reset.get("samples").is_none());
    }

    #[test]
    fn a_backwards_jump_resets_as_an_overlap() {
        let cut = 20_000;
        let back = 5_000;
        let at = START + cut as u64;
        let (_dir, log) = write_log(&[
            Item::Audio {
                first_frame: START,
                from: 0,
                frames: cut,
            },
            Item::Audio {
                first_frame: at - back,
                from: cut - back as usize,
                frames: reference().len() - cut + back as usize,
            },
        ]);
        let lines = lines_of(&log, &["--channel", "reference", "--threshold", "0.5"]);
        let reset = assert_resets(&lines, at, at - back);
        assert_eq!(reset["reason"], "overlap");
        assert!(reset.get("cause").is_none() && reset.get("samples").is_none());
    }

    /// After a loss of unknown length the log opens a new segment wherever the
    /// next audio starts, so the log reports no jump: a second reset, `index`,
    /// follows the loss's.
    #[test]
    fn audio_resuming_away_from_a_loss_resets_by_index() {
        let cut = 20_000;
        let skip = 10_000;
        let at = START + cut as u64;
        let (_dir, log) = write_log(&[
            Item::Audio {
                first_frame: START,
                from: 0,
                frames: cut,
            },
            Item::Loss {
                at_frame: at,
                frames: None,
            },
            Item::Audio {
                first_frame: at + skip,
                from: cut + skip as usize,
                frames: reference().len() - cut - skip as usize,
            },
        ]);
        let lines = lines_of(&log, &["--channel", "reference", "--threshold", "0.5"]);
        let resets = events(&lines, "reset");
        assert_eq!(resets.len(), 2, "{lines:?}");
        assert_eq!(resets[0]["reason"], "loss");
        assert_eq!(frame(&resets[0]["at_frame"]), at);
        assert_eq!(frame(&resets[0]["resume_frame"]), at);
        assert_eq!(resets[1]["reason"], "index");
        assert_eq!(frame(&resets[1]["at_frame"]), at);
        assert_eq!(frame(&resets[1]["resume_frame"]), at + skip);
        assert!(resets[1].get("cause").is_none() && resets[1].get("samples").is_none());
        let i = lines.iter().position(|l| l["event"] == "reset").unwrap();
        assert_eq!(lines[i + 1]["event"], "reset");
        assert_eq!(lines[i + 2]["event"], "warmup");
        assert_eq!(
            frame(&lines[i + 2]["first_chunk_end_frame"]),
            at + skip + CHUNK
        );
        assert_eq!(events(&lines, "warmup").len(), 2, "{lines:?}");
    }

    #[test]
    fn a_loss_before_any_audio_starts_the_stream_where_the_audio_resumes() {
        let lost = 1_000;
        let (_dir, log) = write_log(&[
            Item::Loss {
                at_frame: START,
                frames: Some(lost),
            },
            Item::Audio {
                first_frame: START + lost,
                from: lost as usize,
                frames: reference().len() - lost as usize,
            },
        ]);
        let lines = lines_of(&log, &["--channel", "reference", "--threshold", "0.5"]);
        assert_eq!(lines[0]["event"], "reset", "{lines:?}");
        assert_eq!(lines[0]["reason"], "loss");
        assert_eq!(frame(&lines[0]["at_frame"]), START);
        assert_eq!(frame(&lines[0]["resume_frame"]), START + lost);
        assert_eq!(lines[1]["event"], "warmup");
        assert_eq!(lines[1]["chunks"], 5);
        assert_eq!(
            frame(&lines[1]["first_chunk_end_frame"]),
            START + lost + CHUNK
        );
        assert_eq!(events(&lines, "reset").len(), 1);
        assert_eq!(events(&lines, "warmup").len(), 1);
        assert_eq!(
            frame(&events(&lines, "score")[0]["end_frame"]),
            START + lost + 6 * CHUNK
        );
    }

    #[test]
    fn a_loss_inside_the_warmup_prints_the_warmup_so_far_before_the_reset() {
        let cut = 3 * CHUNK as usize + 100;
        let at = START + cut as u64;
        let (_dir, log) = write_log(&[
            Item::Audio {
                first_frame: START,
                from: 0,
                frames: cut,
            },
            Item::Loss {
                at_frame: at,
                frames: None,
            },
            Item::Audio {
                first_frame: at,
                from: cut,
                frames: reference().len() - cut,
            },
        ]);
        let lines = lines_of(&log, &["--channel", "reference", "--threshold", "0.5"]);
        assert_eq!(lines[0]["event"], "warmup", "{lines:?}");
        assert_eq!(lines[0]["chunks"], 3);
        assert_eq!(frame(&lines[0]["first_chunk_end_frame"]), START + CHUNK);
        assert_eq!(frame(&lines[0]["last_chunk_end_frame"]), START + 3 * CHUNK);
        assert_eq!(lines[1]["event"], "reset");
        assert_eq!(lines[2]["event"], "warmup");
        assert_eq!(frame(&lines[2]["last_chunk_end_frame"]), at + 5 * CHUNK);
        assert_resets(&lines, at, at);
    }

    /// The second file of a series of two holds `reference()` from `cut` on,
    /// from `START + cut`, after the first file's `cut` frames; it names the
    /// first, and it has no end. It is scored alone, from its own first
    /// audio, as a stream that starts there.
    #[test]
    fn a_later_file_of_a_series_is_scored_alone_from_its_first_audio() {
        let reference = reference();
        let cut = 12 * CHUNK as usize;
        let resume = START + cut as u64;
        let dir = tempfile::tempdir().unwrap();
        let first = "0000000001-0123456789abcdef0123456789abcdef-0000000000.flog";
        let later = dir
            .path()
            .join("0000000001-0123456789abcdef0123456789abcdef-0000000001.flog");
        let rec = recording(16_000, SampleFormat::S16Le);
        let mut w = rec
            .open(
                LogFile(File::create_new(dir.path().join(first)).unwrap()),
                1_000_000,
                HostMicros(5_000_000),
            )
            .unwrap();
        let blocks =
            |w: &mut frame_log::capture_stream::FrameWriter<LogFile>, from: usize, to: usize| {
                for (i, run) in reference[from..to].chunks(PERIOD).enumerate() {
                    let pcm = run
                        .iter()
                        .flat_map(|s| s.to_le_bytes().into_iter().chain([0, 0]))
                        .collect();
                    w.block(Block {
                        mono_us: 1_020_000,
                        wall_us: HostMicros(5_020_000),
                        first_frame: START + (from + i * PERIOD) as u64,
                        backlog_frames: 0,
                        pcm,
                        front_end_dropped: None,
                    })
                    .unwrap();
                }
            };
        blocks(&mut w, 0, cut);
        rec.roll(
            &mut w,
            LogFile(File::create_new(&later).unwrap()),
            1_000_000,
            HostMicros(5_000_000),
            HostMicros(5_030_000),
            first,
        )
        .map_err(|(e, _)| e)
        .unwrap();
        blocks(&mut w, cut, reference.len());
        drop(w);

        let lines = lines_of(&later, &["--channel", "reference", "--threshold", "0.5"]);
        assert!(events(&lines, "reset").is_empty(), "{lines:?}");
        assert_eq!(lines[0]["event"], "warmup");
        assert_eq!(lines[0]["chunks"], 5);
        assert_eq!(frame(&lines[0]["first_chunk_end_frame"]), resume + CHUNK);
        let scores = events(&lines, "score");
        assert_eq!(
            scores.len() as u64,
            (reference.len() - cut) as u64 / CHUNK - 5
        );
        for (i, s) in scores.iter().enumerate() {
            assert_eq!(frame(&s["end_frame"]), resume + (i as u64 + 6) * CHUNK);
        }
        let summary = lines.last().unwrap();
        assert_eq!(summary["chunks_scored"], scores.len());
        assert_eq!(summary["tail"], "unterminated");
    }

    #[test]
    fn a_recording_shorter_than_the_warmup_scores_nothing() {
        let (_dir, log) = write_log(&[Item::Audio {
            first_frame: START,
            from: 0,
            frames: 3_000,
        }]);
        let lines = lines_of(&log, &["--channel", "reference", "--threshold", "0.5"]);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert_eq!(lines[0]["event"], "warmup");
        assert_eq!(lines[0]["chunks"], 2);
        let summary = &lines[1];
        assert_eq!(summary["chunks_scored"], 0);
        assert_eq!(summary["max_score"], Value::Null);
        assert_eq!(summary["max_score_end_frame"], Value::Null);
    }

    /// `--head` selects the head that scores: `alexa`'s file scores the same
    /// chunks as `hey_jarvis`' on the phrase, with other scores, and does not
    /// fire.
    #[test]
    fn the_head_file_selects_its_head() {
        let (_dir, log) = whole();
        let run = |name: &str| {
            let head = oww_test_data::head_path(name);
            let ran = wake_score(&[
                &"--log",
                &log,
                &"--channel",
                &"reference",
                &"--head",
                &head,
                &"--threshold",
                &"0.5",
            ]);
            assert_eq!(ran.code, 0, "{}", ran.err);
            let lines: Vec<Value> = ran
                .out
                .lines()
                .map(|l| serde_json::from_str(l).unwrap())
                .collect();
            lines
        };
        let jarvis = run("hey_jarvis");
        let alexa = run("alexa");
        let ends = |lines: &[Value]| -> Vec<Value> {
            events(lines, "score")
                .iter()
                .map(|l| l["end_frame"].clone())
                .collect()
        };
        assert_eq!(ends(&jarvis), ends(&alexa));
        assert_eq!(events(&jarvis, "fire").len(), 1);
        assert!(events(&alexa, "fire").is_empty());
        assert_ne!(
            events(&jarvis, "summary")[0]["max_score"],
            events(&alexa, "summary")[0]["max_score"]
        );
    }

    #[test]
    fn a_torn_log_still_exits_0() {
        let (_dir, log) = whole();
        let bytes = fs::read(&log).unwrap();
        fs::write(&log, &bytes[..bytes.len() - 3]).unwrap();
        let lines = lines_of(&log, &["--channel", "reference", "--threshold", "0.5"]);
        assert_eq!(lines.last().unwrap()["tail"], "torn");
        assert_eq!(events(&lines, "fire").len(), 1);
    }

    /// Refused with exit 1, nothing on stdout; the reason on stderr.
    fn refused(log: &Path, channel: &str) -> String {
        refused_with_head(log, channel, &oww_test_data::head_path("hey_jarvis"))
    }

    /// As `refused`, scoring with the head in `head`.
    fn refused_with_head(log: &Path, channel: &str, head: &Path) -> String {
        let ran = wake_score(&[
            &"--log",
            &log,
            &"--channel",
            &channel,
            &"--head",
            &head,
            &"--threshold",
            &"0.5",
        ]);
        assert_eq!(ran.code, 1, "{}", ran.err);
        assert!(ran.out.is_empty(), "{}", ran.out);
        assert!(ran.err.starts_with("wake_score: "), "{}", ran.err);
        ran.err
    }

    #[test]
    fn a_channel_the_recording_does_not_have_is_refused() {
        let (_dir, log) = whole();
        let err = refused(&log, "beam0");
        assert_eq!(
            err,
            "wake_score: the recording has no channel \"beam0\"; it has reference, mic0\n"
        );
    }

    /// A head whose file does not exist, or that is not of the shape
    /// scored, is exit 1 with nothing on stdout, the reason naming the path;
    /// the recording is not opened, so one that does not exist says nothing.
    #[test]
    fn a_head_that_cannot_be_read_or_is_refused_exits_1_naming_its_path() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("absent.framelog");
        let missing = dir.path().join("missing.onnx");
        let err = refused_with_head(&log, "reference", &missing);
        assert!(
            err.starts_with(&format!("wake_score: {}: ", missing.display())),
            "{err}"
        );

        let wrong = dir.path().join("identity.onnx");
        fs::write(&wrong, oww_test_graphs::IDENTITY_OVER_A_WINDOW).unwrap();
        let err = refused_with_head(&log, "reference", &wrong);
        assert!(
            err.starts_with(&format!("wake_score: {}: ", wrong.display())),
            "{err}"
        );
        assert!(err.contains("1536 values"), "{err}");
        assert!(!err.contains("absent.framelog"), "{err}");
    }

    /// One period of silence in a recording at `rate_hz` in `format`.
    fn other_format(rate_hz: u32, format: SampleFormat) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("capture.framelog");
        let rec = recording(rate_hz, format);
        let bytes = rec.granted.frame_bytes() * rec.granted.period_frames as usize;
        let mut w = rec
            .open(
                LogFile(File::create_new(&path).unwrap()),
                1_000_000,
                HostMicros(5_000_000),
            )
            .unwrap();
        w.block(Block {
            mono_us: 1_020_000,
            wall_us: HostMicros(5_020_000),
            first_frame: 0,
            backlog_frames: 0,
            pcm: vec![0; bytes],
            front_end_dropped: None,
        })
        .unwrap();
        (dir, path)
    }

    #[test]
    fn a_recording_at_another_rate_is_refused() {
        let (_dir, log) = other_format(48_000, SampleFormat::S16Le);
        assert_eq!(
            refused(&log, "mic0"),
            "wake_score: the recording is at 48000 Hz, and the scorer takes 16000\n"
        );
    }

    #[test]
    fn a_recording_in_32_bit_samples_is_refused() {
        let (_dir, log) = other_format(16_000, SampleFormat::S32Le);
        assert_eq!(
            refused(&log, "mic0"),
            "wake_score: the recording's samples are 32-bit s32_le, and the scorer takes 16-bit\n"
        );
    }

    /// A log of a header and `frames`.
    fn hand_made(frames: &[WideFrame]) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hand.framelog");
        let mut bytes = Vec::new();
        frame_log::write_header(
            &mut bytes,
            &LogMeta {
                build_id: "b".to_owned(),
                created_epoch_us: HostMicros(0),
                conn_seq: 0,
                rolled_from: None,
                capture: None,
            },
        )
        .unwrap();
        for frame in frames {
            let mut encoded = vec![0; 256];
            let n = encode_wide(frame, &mut encoded).unwrap();
            frame_log::write_record(&mut bytes, HostMicros(0), &encoded[..n]).unwrap();
        }
        fs::write(&path, bytes).unwrap();
        (dir, path)
    }

    /// A 16 kHz, 16-bit, one-channel hello of `version` from `source`.
    fn hello(version: u8, source: ChannelSource) -> WideFrame {
        WideFrame::Hello(Hello {
            version,
            pod_id: "bench".try_into().unwrap(),
            sample_rate_hz: 16_000,
            bits_per_sample: 16,
            channels: 1,
            codec: Codec::S16Le,
            channel_source: source,
        })
    }

    fn segment_start() -> WideFrame {
        WideFrame::SegmentStart(SegmentStart {
            segment_id: 0,
            base_sample_index: 0,
            base_device_ts_us: 0,
            preroll_samples: 0,
        })
    }

    #[test]
    fn a_recording_whose_channels_are_not_named_is_refused() {
        let (_dir, log) = hand_made(&[hello(AUDIO_PROTOCOL_VERSION, ChannelSource::AsrBeam)]);
        assert_eq!(
            refused(&log, "mic0"),
            "wake_score: the recording carries no channel names\n"
        );
    }

    #[test]
    fn a_log_with_no_hello_is_refused() {
        let (_dir, log) = hand_made(&[segment_start()]);
        assert_eq!(
            refused(&log, "mic0"),
            "wake_score: the log has no hello: the log is corrupt at byte 58 \
             (first frame is not a hello)\n"
        );
    }

    #[test]
    fn a_hello_the_walker_refuses_is_refused_with_its_reason() {
        let version = AUDIO_PROTOCOL_VERSION + 1;
        let (_dir, log) = hand_made(&[hello(version, ChannelSource::Described)]);
        assert_eq!(
            refused(&log, "mic0"),
            "wake_score: the log has no hello: the log is corrupt at byte 58 \
             (hello version 5 outside 3..=4)\n"
        );
    }

    #[test]
    fn a_log_that_ends_before_its_channels_are_named_is_refused() {
        let described = || hello(AUDIO_PROTOCOL_VERSION, ChannelSource::Described);
        let (_dir, log) = hand_made(&[described()]);
        assert_eq!(
            refused(&log, "mic0"),
            "wake_score: the log ends before its channels are named: the log is unterminated \
             at byte 84 (end of file on a record boundary with no end frame)\n"
        );
        let (_dir, log) = hand_made(&[described(), segment_start()]);
        assert_eq!(
            refused(&log, "mic0"),
            "wake_score: the log ends before its channels are named: the log is corrupt at \
             byte 84 (described channels with no describe after the hello)\n"
        );
    }

    #[test]
    fn a_recording_whose_header_states_no_timebase_is_refused() {
        let (_dir, log) = hand_made(&[
            hello(AUDIO_PROTOCOL_VERSION, ChannelSource::Described),
            WideFrame::Capture(CaptureFrame::Describe {
                schema: CAPTURE_SCHEMA_VERSION,
                channel_names: vec!["mic0".to_owned()],
                period_frames: 320,
                mono_us: 0,
            }),
        ]);
        assert_eq!(
            refused(&log, "mic0"),
            "wake_score: the recording states no stream key, clock or epoch\n"
        );
    }

    /// A recording written as a capture writes one: by the recorder, into a
    /// directory, under an epoch minted as a capture mints one.
    #[test]
    fn a_recording_from_the_recorder_is_scored_under_its_recorded_address() {
        let dir = tempfile::tempdir().unwrap();
        let epoch = capture_recorder::epoch_id();
        let mut rec = recording(16_000, SampleFormat::S16Le);
        rec.timebase.epoch = Epoch::new(epoch, 1_794_000_000_000_000);
        let ticks = Arc::new(AtomicU64::new(0));
        let pair = {
            let ticks = Arc::clone(&ticks);
            move || {
                let t = ticks.fetch_add(20_000, Ordering::SeqCst);
                ClockPair {
                    mono_us: 1_000_000 + t,
                    wall_us: 1_794_000_000_000_000 + t,
                }
            }
        };
        let series = capture_recorder::open_series(
            capture_recorder::RecordDir::open(dir.path()).unwrap(),
            Limits::new(MIN_FILE_BYTES, 2 * MIN_FILE_BYTES).unwrap(),
            rec,
            pair.clone(),
            &mut |e| panic!("{e:?}"),
        )
        .unwrap();
        let path = dir.path().join(series.first_file());
        let mut recorder =
            capture_recorder::Recorder::start(series, pair(), Duration::from_secs(5)).unwrap();
        let roles = [
            ChannelRole::PlaybackReference,
            ChannelRole::Microphone { index: 0 },
        ];
        let spec = StreamSpec::new(16_000, SampleFormat::S16Le, &roles).unwrap();
        let pcm = vec![0; PERIOD * spec.frame_bytes()];
        let mut none = |g: &capture_recorder::BacklogGap| panic!("{g:?}");
        let blocks = 8 * CHUNK / PERIOD as u64;
        for i in 0..blocks {
            let block = InputBlock::new(spec, i * PERIOD as u64, &pcm).unwrap();
            assert_eq!(
                recorder.block(&block, 0, pair(), None, &mut none),
                capture_recorder::Offered::Queued
            );
        }
        let end = capture_recorder::StreamEnd {
            reason: StreamEndReason::Stopped,
            at_frame: blocks * PERIOD as u64,
            at: pair(),
            detail: "told to stop".to_owned(),
        };
        let (ended, _) = recorder.finish(Some(end), &mut none);
        assert_eq!(ended, capture_recorder::RecordEnd::Ended);

        let reader = frame_log_file::open(&path).unwrap();
        let timebase = reader
            .meta()
            .capture
            .as_ref()
            .unwrap()
            .timebase
            .clone()
            .unwrap();
        assert_eq!(timebase.stream_key, STREAM_KEY);
        assert_eq!(timebase.clock_id, CLOCK_ID);
        assert_eq!(timebase.epoch.id_bits(), Some(epoch));
        assert_eq!(timebase.host_boot_id, BOOT_ID);
        let mut walk = frame_log::walk(reader);
        let Some(Ok(Step::Hello { hello, .. })) = walk.next() else {
            panic!("no hello")
        };
        assert_eq!(hello.sample_rate_hz, 16_000);

        let lines = all_lines_of(&path, &["--channel", "mic0", "--threshold", "0.5"]);
        let stream = &lines[0];
        assert_eq!(stream["stream_key"], STREAM_KEY);
        assert_eq!(stream["clock_id"], CLOCK_ID);
        assert_eq!(stream["nominal_rate_hz"], 16_000);
        assert_eq!(stream["epoch_id"], format!("{epoch:016x}"));
        assert_eq!(stream["host_boot_id"], BOOT_ID);
        assert_eq!(stream["channel"], "mic0");
        assert_eq!(lines.last().unwrap()["chunks_scored"], 3);
    }

    #[test]
    fn a_path_that_is_no_log_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.framelog");
        assert!(refused(&missing, "mic0").starts_with("wake_score: opening "));
        let garbage = dir.path().join("garbage.framelog");
        fs::write(&garbage, b"not a frame log").unwrap();
        assert!(refused(&garbage, "mic0").starts_with("wake_score: opening "));
    }

    /// The lines with their wall-clock stamps taken out.
    fn unstamped(mut lines: Vec<Value>) -> Vec<Value> {
        for l in &mut lines {
            l.as_object_mut().unwrap().remove("ts_ms");
        }
        lines
    }

    #[test]
    fn a_gain_that_clips_counts_the_samples_it_clipped() {
        let (_dir, log) = whole();
        let base = ["--channel", "reference", "--threshold", "0.5"];
        let lines = lines_of(&log, &[&base[..], &["--gain-db", "20"]].concat());
        // 20 dB is a factor of exactly 10.
        let want = wake_phrase()
            .iter()
            .filter(|&&s| !(-32_768..=32_767).contains(&(i32::from(s) * 10)))
            .count();
        assert!(want > 0);
        assert_eq!(lines.last().unwrap()["samples_clipped"], want);

        let absent = unstamped(lines_of(&log, &base));
        let zero = unstamped(lines_of(&log, &[&base[..], &["--gain-db", "0"]].concat()));
        assert_eq!(absent.last().unwrap()["samples_clipped"], 0);
        assert_eq!(absent, zero);
    }

    #[test]
    fn a_command_line_it_does_not_understand_exits_2() {
        for line in [
            "",
            "--log a --channel mic0 --head h",
            "--log a --channel mic0 --threshold 0.5",
            "--log a --channel mic0 --word hey_jarvis --threshold 0.5",
            "--log a --log b --channel mic0 --head h --threshold 0.5",
            "--log a --channel mic0 --head h --threshold 0.5 --verbose",
            "--log a --channel mic0 --head h --threshold 1.5",
            "--log a --channel mic0 --head h --threshold half",
            "--log a --channel mic0 --head h --threshold 0.5 --gain-db inf",
            "--log a --channel mic0 --head h --threshold 0.5 --gain-db 7000",
            "--log a --channel mic0 --head h --threshold 0.5 --gain-db -7000",
        ] {
            let words: Vec<String> = line.split_whitespace().map(str::to_owned).collect();
            let args: Vec<&dyn AsRef<std::ffi::OsStr>> = words
                .iter()
                .map(|w| w as &dyn AsRef<std::ffi::OsStr>)
                .collect();
            let ran = wake_score(&args);
            assert_eq!(ran.code, 2, "{line}");
            assert!(ran.out.is_empty(), "{line}");
            assert!(ran.err.starts_with("wake_score: "), "{line}: {}", ran.err);
            assert!(
                ran.err.ends_with(&format!("\n{}\n", cli::USAGE)),
                "{line}: {}",
                ran.err
            );
        }
    }

    /// The scored chunks' ends and scores, and the samples clipped: of
    /// `wake_score` over `mic0` of `files`, and of the replay scoring
    /// microphone 0 of the same recording, both at `gain_db`.
    fn both_scores(files: &[(String, Vec<u8>)], gain_db: &str) -> [(Vec<(Value, Value)>, u64); 2] {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join(&files[0].0);
        fs::write(&log, &files[0].1).unwrap();
        let lines = all_lines_of(
            &log,
            &[
                "--channel",
                "mic0",
                "--threshold",
                "0.5",
                "--gain-db",
                gain_db,
            ],
        );
        let scored: Vec<(Value, Value)> = events(&lines, "score")
            .into_iter()
            .map(|l| (l["end_frame"].clone(), l["score"].clone()))
            .collect();
        let clipped = frame(&events(&lines, "summary")[0]["samples_clipped"]);

        let front = aec_beams_front_end::FrontArgs {
            pipeline: aec_beams_front_end::PipelineArgs {
                cancelled_stream_key: 8,
                beams_stream_key: 9,
                canceller_partitions: 1,
                canceller_drift: 0.99,
                array_mics: 2,
                array_spacing_frames: 1.0,
                beam_angles_deg: vec![90.0],
                retain_frames: 40_000,
                reference_block_frames: 256,
                reference_floor: 0.0,
            },
            lines: aec_beams_front_end::LinesArgs {
                lines: front_end_lines::Detail::Summary,
                lines_out: "unused".to_owned(),
            },
        };
        let wake = wake_scoring_front_end::WakeArgs {
            words: vec![wake_scoring_front_end::WordArgs {
                name: "hey_jarvis".to_owned(),
                model: "hey_jarvis_v0.1.onnx".to_owned(),
                threshold: 0.5,
                meaning: wake_scoring_front_end::MeaningArg::Address("assistant".to_owned()),
                level_floor_db: None,
                phrase: "hey jarvis".to_owned(),
            }],
            gain_db: gain_db.parse().unwrap(),
            mic: 0,
        };
        let models = oww_test_data::models_of(&["hey_jarvis"]);
        let written = recorded_series::Shared::default();
        let front_lines = event_lines::Lines::new("front", written.clone());
        let mut out = event_lines::Lines::new("out", Vec::new());
        let ended = aec_beams_front_end::replay::replay_with(
            recorded_series::walk_of(files),
            &mut out,
            None,
            |recorded| {
                wake_scoring_front_end::build(
                    &front,
                    &wake_scoring_front_end::WakeConfig {
                        scoring: wake.clone(),
                        deciding: None,
                        listening: None,
                    },
                    models.into(),
                    recorded.captured,
                    recorded.clock,
                    recorded.spec,
                    None,
                )
                .map(|built| built.start(recorded.epoch, front_lines))
            },
        );
        match ended {
            aec_beams_front_end::replay::ReplayEnd::Ended(ended) => {
                assert!(ended.not_whole().is_empty(), "{:?}", ended.not_whole());
            }
            other => panic!("the replay did not run: {other:?}"),
        }
        let replayed = written.lines();
        let of_mic = |event: &str| -> Vec<&Value> {
            events(&replayed, event)
                .into_iter()
                .filter(|l| l["stream_key"] == recorded_series::STREAM_KEY)
                .collect()
        };
        let replay_scored: Vec<(Value, Value)> = of_mic("wake_score")
            .into_iter()
            .filter(|l| !l["score"].is_null())
            .map(|l| {
                assert_eq!(l["channel"], 0);
                (l["end_frame"].clone(), l["score"].clone())
            })
            .collect();
        let replay_clipped = of_mic("wake_clipped")
            .into_iter()
            .map(|l| frame(&l["samples"]))
            .sum();
        [(scored, clipped), (replay_scored, replay_clipped)]
    }

    #[test]
    fn the_replay_scores_a_microphone_as_wake_score_scores_its_channel() {
        use recorded_series::{BLOCK, Capture, ROLES};
        // The phrase on mic0 between silences, nothing on the reference or
        // mic1; no loss of any kind.
        let mut pcm = vec![0; LEAD];
        pcm.extend(wake_phrase());
        pcm.resize(
            (pcm.len() + TAIL).div_ceil(BLOCK as usize) * BLOCK as usize,
            0,
        );
        let mut c = Capture::new(&ROLES);
        const FRAMES: usize = BLOCK as usize;
        for block in pcm.as_chunks::<FRAMES>().0 {
            let frames: Vec<i16> = block.iter().flat_map(|&s| [0, s, 0]).collect();
            c.given(&frames);
        }
        let files = c.end();
        assert_eq!(files.len(), 1);

        for gain_db in ["0", "20"] {
            let [(scored, clipped), (replayed, replay_clipped)] = both_scores(&files, gain_db);
            assert!(scored.len() > 10, "{gain_db} dB: {} scores", scored.len());
            assert_eq!(replayed, scored, "{gain_db} dB");
            assert_eq!(replay_clipped, clipped, "{gain_db} dB");
            if gain_db == "20" {
                assert!(clipped > 0, "20 dB clips the phrase");
            } else {
                assert_eq!(clipped, 0);
            }
        }
    }
}
