//! Wire protocol for the audio transport.
//!
//! **Framing:** `u16` LE length prefix followed by a postcard-encoded `StreamFrame`
//! payload.  A frame with a length field exceeding `MAX_FRAME_BYTES` is a protocol
//! error; the receiver should log and drop the connection.
//!
//! **Bidirectional use.** The same framing and `StreamFrame` type are used in both
//! directions on the TCP connection.  The device→server direction carries the full
//! set of variants (`Hello`, `SegmentStart`, `Audio`, `Telemetry`, `SegmentEnd`,
//! `Status`).
//! The server→device direction carries a leading `Hello` followed by `Audio` frames:
//! the server MUST send a `Hello` as its **first** inbound frame so the device can
//! validate the playback format (sample rate / bit depth / channels / codec) before
//! interpreting any `Audio` payload.  Both directions therefore follow the "first frame
//! must be `Hello`" rule; each side's `Hello` validates the direction it heads.  A
//! server that streams `Audio` without a leading inbound `Hello` is a legacy /
//! non-conforming peer: the device assumes its fixed 16 kHz / 16-bit / mono S16_LE
//! format and warns that the handshake was missing.
//!
//! **Version:** the device requires the host's `Hello::version` to equal
//! `AUDIO_PROTOCOL_VERSION`; the host reads any uplink from `AUDIO_PROTOCOL_MIN_READABLE`
//! to `AUDIO_PROTOCOL_VERSION`.  Anything else is a fatal protocol error.  What the
//! version covers, and when it is bumped, is on [`AUDIO_PROTOCOL_VERSION`].
//!
//! **Capture extension:** frame tag 64 ([`STREAM_FRAME_TAG_CAPTURE`]) is not part of the
//! connection schema.  It carries a capture stream's own frames, encoded and decoded by
//! the `wide` module; no connection peer sends it, and [`decode_frame`] refuses it as an
//! unknown tag.
//!
//! **Clocks:** every sample index is the producer's count on its capture clock, in one
//! epoch of the producer, and every `device_ts_us` is the producer's monotonic clock in
//! one boot of it. No frame names the clock, the epoch or the boot: a frame log's header
//! does. Mapping one to the other, `offset = (ts − base) × rate / 1 000 000`, assumes the
//! sample clock runs at its nominal rate, `Hello::sample_rate_hz`, against that monotonic
//! clock over a segment.

use heapless::{String as HString, Vec as HVec};
use serde::{Deserialize, Serialize};

/// Wire protocol version embedded in `Hello`: the version of the **connection schema**,
/// the frames and field values the two peers of a device–host connection may send each
/// other.  It is bumped when either peer starts sending something the other end of an
/// existing deployment cannot decode; the device's exact-match check and the host's
/// range check guard it.
///
/// Frame tags 0 to 63 belong to the connection schema.  Tag 64 is the capture
/// extension, versioned by its own `CAPTURE_SCHEMA_VERSION` together with the enum
/// values only a capture stream uses (`Codec::S32Le`, `ChannelSource::Described`,
/// `EndReason::SourceLoss`, `EndReason::StreamEnd`).  The day a connection peer sends
/// one of those values, or a tag-64 frame, to the other peer, that is a
/// connection-schema change and bumps this version.
///
/// v2: `Hello` gained an explicit `codec: Codec` field so the PCM encoding is a
/// negotiated part of the handshake rather than an implicit S16_LE convention.
/// v3: appended `StreamFrame::EndOfAudio` (tag 5) and `StreamFrame::FlushPlayback`
/// (tag 6) — the explicit end-of-audio marker and the flush/stop control frame for
/// the device-side mute policy and barge-in.  A v2 peer would die on the first
/// unknown tag mid-stream, so the version is now checked fatally on *both* ends.
/// v4: appended `StreamFrame::Status` (tag 7), the device's once-a-second status frame.
pub const AUDIO_PROTOCOL_VERSION: u8 = 4;

/// The oldest uplink a receiver still reads. A v3 uplink is a v4 uplink that never
/// sends `Status`, so frame logs recorded under v3 stay readable. The device still
/// requires an exact match on the host's `Hello`.
pub const AUDIO_PROTOCOL_MIN_READABLE: u8 = 3;

/// Maximum postcard payload size (bytes) of a frame on a device–host connection,
/// excluding the 2-byte length prefix, and the size of the ESP pod's frame buffers.
/// A received frame length field exceeding this is a protocol violation on the
/// connection.  It is not a limit of the frame-log format.
pub const MAX_FRAME_BYTES: usize = 4096;

/// PCM samples per `AudioFrame`, per channel: frames of the producer's capture clock,
/// 20 ms at a nominal 16 kHz.
pub const AUDIO_SAMPLES_PER_FRAME: usize = 320;

/// Maximum raw PCM payload in bytes: 320 samples × 2 bytes × 2 channels.
/// Mono frames use half this capacity.
pub const MAX_AUDIO_PAYLOAD: usize = 1280;

/// Top-level discriminated union carried by every length-prefixed wire frame.
///
/// The first frame on a fresh connection MUST be `Hello`; any other order is a
/// protocol violation.
///
/// `AudioFrame` contains 1280 bytes of raw PCM, making it the dominant variant.
/// Boxing it would move the data to the heap mid-protocol, which is undesirable
/// on the embedded side; the size imbalance is intentional.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Serialize, Deserialize, PartialEq)]
pub enum StreamFrame {
    /// Connection handshake — device → receiver, exactly once per connection.
    Hello(Hello),
    /// Begins a new utterance segment.
    SegmentStart(SegmentStart),
    /// One 20 ms chunk of PCM audio belonging to an open segment.
    Audio(AudioFrame),
    /// XVF3800 telemetry reading, interleaved within an open segment.
    Telemetry(Telemetry),
    /// Closes a segment normally (VAD release) or on overrun.
    SegmentEnd(SegmentEnd),
    /// Server → device: the current audio stream has ended naturally.  The device
    /// plays out whatever is still banked, then mutes.  Empty body today; struct-typed so fields can be appended later
    /// without re-tagging.
    EndOfAudio(EndOfAudio),
    /// Server → device: discard everything banked and go silent immediately
    /// (flush/stop, for barge-in).  Empty body today; struct-typed so fields can
    /// be appended later without re-tagging.
    FlushPlayback(FlushPlayback),
    /// Device → receiver, about once a second for as long as the connection is up,
    /// inside a segment or not. See [`Status`].
    Status(Status),
}

/// The most bytes a hello's `pod_id` holds.
pub const POD_ID_MAX_BYTES: usize = 32;

/// Connection handshake.  Sent once immediately after TCP connect.
///
/// It names no stream key, clock identity or epoch of the producer's capture clock.
// TODO(received-stream-adapter-and-epoch-on-the-wire): what a connection sends once.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Hello {
    /// Must equal `AUDIO_PROTOCOL_VERSION`.  Receiver rejects mismatches.
    pub version: u8,
    /// DHCP hostname, e.g. `"pod-aabbcc"`.
    pub pod_id: HString<POD_ID_MAX_BYTES>,
    /// I2S sample rate in Hz, e.g. 16 000: the nominal rate of the stream's clock,
    /// what the device was asked for and granted and not a measurement against any
    /// other clock. The one place a record states it.
    pub sample_rate_hz: u32,
    /// Bits per sample, e.g. 16 (S16_LE).
    pub bits_per_sample: u8,
    /// Number of interleaved PCM channels in `AudioFrame::pcm`.
    pub channels: u8,
    /// PCM sample encoding in `AudioFrame::pcm`.  Negotiated explicitly rather than
    /// assumed: today `S16Le` is the only supported value, but carrying it on the
    /// handshake lets a receiver reject an unsupported codec instead of misinterpreting
    /// the bytes.
    pub codec: Codec,
    /// What the channels carry, in interleave order.
    pub channel_source: ChannelSource,
}

/// PCM sample encoding carried in `AudioFrame::pcm`.
///
/// C-like enum with explicit, **golden-byte-pinned** discriminants — postcard encodes a
/// fieldless enum as a varint of the variant's positional index, so the discriminant
/// order is wire-visible.  Do not reorder or renumber existing variants; append new
/// codecs at the end.
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum Codec {
    /// Signed 16-bit little-endian PCM.  The only encoding a connection carries.
    /// Discriminant 0x00 — **do not reorder or rename** (golden-byte pinned).
    S16Le,
    /// Signed 32-bit little-endian PCM.  Capture extension only.  Discriminant 0x01.
    S32Le,
}

impl Codec {
    /// The codec's name, as serde writes it: `s16_le` or `s32_le`.
    pub fn name(self) -> &'static str {
        match self {
            Codec::S16Le => "s16_le",
            Codec::S32Le => "s32_le",
        }
    }
}

/// What a stream's channels carry, in interleave order.
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum ChannelSource {
    /// ASR beam (directional, noise-suppression off, preferred for STT).
    /// Discriminant 0x00 — **do not reorder or rename** (golden-byte pinned).
    AsrBeam,
    /// Conference beam (omni, AGC-compressed).
    /// Discriminant 0x01 — **do not reorder or rename** (golden-byte pinned).
    ConferenceBeam,
    /// Both channels interleaved: left, right, left, right, …
    /// Discriminant 0x02 — **do not reorder or rename** (golden-byte pinned).
    Stereo,
    /// Auto-select communication beam (noise-suppressed), on the left slot —
    /// the XVF3800 default left output (`AUDIO_MGR_OP_L = (8,0)`).
    /// Discriminant 0x03.
    CommunicationBeam,
    /// Two interleaved channels: left is the auto-select communication beam
    /// (`AUDIO_MGR_OP_L = (8,0)`), right is amplified raw microphone 0
    /// (`AUDIO_MGR_OP_R = (3,0)`). Discriminant 0x04.
    StereoBeamRawMic,
    /// The channels are named, one name per channel in interleave order, by the
    /// capture `Describe` frame that follows the hello.  Capture extension only.
    /// Discriminant 0x05.
    Described,
}

/// Begins an utterance segment.
#[derive(Debug, Serialize, Deserialize, PartialEq)]
pub struct SegmentStart {
    /// Monotonically increasing per-boot segment counter.
    pub segment_id: u32,
    /// Absolute sample index of this segment's first sample. Includes pre-roll
    /// samples.
    ///
    /// The sample index counts samples per channel delivered by the capture
    /// source since the stream's start. A sample has one index for the life of
    /// the stream and no two samples share one. Inside a segment the index never
    /// goes backwards.
    ///
    /// - Audio the source delivered and the stream does not carry shows as a
    ///   forward jump of exactly its length. Inside a segment the jump is a
    ///   measured loss. Between two segments it is audio not sent: the gate was
    ///   closed, or the producer lost it and says so in a frame (the earlier
    ///   segment's `Overrun` end, or a capture `Loss` frame).
    /// - Audio the source never delivered is an unmeasured loss: the index does
    ///   not advance, because nothing counted the samples.
    /// - A segment may begin before the previous one ended: when a gate reopens
    ///   within the pre-roll length, the new base lies inside the previous
    ///   segment, and the samples sent again carry the indices and values they
    ///   had. A producer with no pre-roll never does this.
    pub base_sample_index: u64,
    /// Device monotonic µs at the moment `base_sample_index` was captured.
    /// Clock-mapping anchor: telemetry timestamps resolve to sample offsets via
    /// `offset = (ts_us − base_device_ts_us) × sample_rate / 1_000_000`, which
    /// assumes the sample clock runs at its nominal rate against the device's
    /// monotonic clock over the segment.
    pub base_device_ts_us: u64,
    /// Number of leading samples in this segment that predate VAD onset (pre-roll):
    /// a count of frames of the producer's capture clock.
    pub preroll_samples: u32,
}

/// One 20 ms chunk of raw PCM audio.
#[derive(Debug, Serialize, Deserialize, PartialEq)]
pub struct AudioFrame {
    /// Must match the enclosing segment's `segment_id`.
    pub segment_id: u32,
    /// Absolute sample index of `pcm[0]`, in the producer's capture clock and epoch.
    pub first_sample_index: u64,
    /// Device monotonic µs when this frame's first sample was captured, in one boot
    /// of the device.
    pub device_ts_us: u64,
    /// Raw PCM bytes.  S16_LE, little-endian.  Interleaved channels if `channels > 1`.
    /// Capacity `MAX_AUDIO_PAYLOAD` = 1280 bytes (320 samples × 2 ch × 2 B).
    pub pcm: HVec<u8, MAX_AUDIO_PAYLOAD>,
}

const _: () = assert!(
    AUDIO_SAMPLES_PER_FRAME * 2 * 2 <= MAX_AUDIO_PAYLOAD,
    "a full stereo frame must fit MAX_AUDIO_PAYLOAD"
);

/// One XVF3800 telemetry reading, in-band within a segment.
#[derive(Debug, Serialize, Deserialize, PartialEq)]
pub struct Telemetry {
    /// Device monotonic µs when the control read completed, in one boot of the device.
    pub device_ts_us: u64,
    /// The specific register values read.
    pub kind: TelemetryKind,
}

/// Discriminated telemetry payload.
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum TelemetryKind {
    /// AEC_AZIMUTH_VALUES (resid 33, cmd 75): four beam azimuths in radians.
    ///
    /// `[0]` and `[1]` are the focused (slow) beams, `[2]` is free-running, and
    /// `[3]` is the auto-select: a copy of whichever of the other three the chip
    /// picks.
    ///
    /// An azimuth `α ∈ [0, π]` is the angle between the source direction and the
    /// array axis. It defines a cone about that axis, with broadside at `π/2`;
    /// front/back and up/down are folded together, and elevation is never
    /// reported. NaN is valid on indices 0, 1 and 3 when nothing is tracked.
    ///
    /// Polled at 10 Hz on the device, and sent only while a device-VAD segment
    /// is open. A reading is placed on the capture clock only through its
    /// `Telemetry::device_ts_us` and the segment's clock-mapping anchor.
    Azimuths { values: [f32; 4] },
    /// AEC_SPENERGY_VALUES (resid 33, cmd 80): four beam speech-energy readings.
    SpEnergy { values: [f32; 4] },
}

/// Closes an utterance segment.
#[derive(Debug, Serialize, Deserialize, PartialEq)]
pub struct SegmentEnd {
    /// Must match the opened segment's `segment_id`.
    pub segment_id: u32,
    /// Device monotonic µs at close, in one boot of the device.
    pub device_ts_us: u64,
    /// Total `AudioFrame`s sent in this segment.
    pub frames_sent: u32,
    /// Total PCM samples sent per channel; receiver cross-checks against .wav length.
    /// A count of frames of the producer's capture clock.
    pub samples_sent: u64,
    /// Why the segment ended.
    pub reason: EndReason,
}

/// Why a segment was closed.
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum EndReason {
    /// VAD hangover expired — normal end of utterance.
    VadRelease,
    /// Ring buffer write-head lapped the read cursor — audio lost, stream truncated.
    /// A loss whose length the next segment's base shows.
    Overrun,
    /// Segment ended by an internal firmware fault (e.g. telemetry channel
    /// disconnect), not by audio conditions.
    ///
    /// Appended last: postcard encodes enum tags positionally, so new variants go
    /// at the end and existing tags never move.
    InternalError,
    /// The capture source lost audio of unknown length here; the sample index does not
    /// advance across the loss.  A break of the capture clock: the epoch does not change,
    /// and across it the index no longer measures elapsed time.  Capture extension only.
    SourceLoss,
    /// The producer ended its stream while the segment was open; why is in the
    /// stream's capture `End` frame.  Capture extension only.
    StreamEnd,
}

/// Body of [`StreamFrame::EndOfAudio`] — the server's explicit end-of-audio marker.
///
/// Empty today: postcard encodes a fieldless struct as **zero bytes**, so an
/// `EndOfAudio` frame's postcard payload is just the one-byte enum tag (5).  Kept a
/// named struct rather than a unit variant so future fields (e.g. a stream id) can be
/// appended without changing the `StreamFrame` tag layout.
#[derive(Debug, Serialize, Deserialize, PartialEq)]
pub struct EndOfAudio {}

/// Body of [`StreamFrame::FlushPlayback`] — the server's flush/stop control frame.
///
/// Empty today (see [`EndOfAudio`] for the zero-byte / named-struct rationale).
#[derive(Debug, Serialize, Deserialize, PartialEq)]
pub struct FlushPlayback {}

/// Samples per level block: frames of the producer's capture clock, 100 ms at a nominal
/// 16 kHz.
pub const LEVEL_BLOCK_SAMPLES: u32 = 1_600;

/// Level blocks the device holds and can re-send: 30 s at a nominal 16 kHz.
pub const LEVEL_HISTORY_BLOCKS: usize = 300;

/// Device µs between status frames, on the device's monotonic clock.
pub const STATUS_PERIOD_US: u64 = 1_000_000;

/// [`LevelBlock::flags`] bit: audio was handed to the device's speaker output during
/// the block, or within the device's hold before it. What a receiver may conclude is on
/// [`LevelBlock::playing`].
pub const LEVEL_FLAG_PLAYING: u8 = 1 << 0;

/// Body of [`StreamFrame::Status`]: the device's position, its room level history and
/// its health, sent whether or not a segment is open.
///
/// A receiver may conclude from a `Status` that the device was alive and capturing at
/// `device_ts_us`. Every counter is cumulative since boot, so a lost frame loses no
/// count, and a total lower than an earlier frame's means the device rebooted.
///
/// Indices and block numbers are in the producer's capture clock and epoch. "Since boot"
/// is one epoch: a total lower than an earlier one is a new epoch seen. Durations in
/// milliseconds are at a nominal 16 kHz.
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone)]
pub struct Status {
    /// Device monotonic µs when the frame was built, in one boot of the device.
    pub device_ts_us: u64,
    /// The capture ring's write head when the frame was built: the absolute index of
    /// the next sample to be captured, in the `SegmentStart.base_sample_index` domain.
    pub capture_head: u64,
    /// Device monotonic µs at which sample `capture_head - 1` was captured.
    pub capture_head_ts_us: u64,
    /// Finished level blocks the receiver has not yet been sent on this connection
    /// (the whole held history on the first frame after `Hello`).
    pub levels: LevelRun,
    /// Cumulative event counts since boot.
    pub counters: PodCounters,
    /// Point-in-time readings.
    pub gauges: PodGauges,
    /// How far behind `capture_head` a segment opened now would begin: the pre-roll
    /// it would carry. A segment whose onset the gate reads after this frame was
    /// built has a `base_sample_index` no earlier than `capture_head -
    /// segment_reach`. An onset the gate had already read when this frame was built,
    /// and the streamer had not yet taken, begins its segment earlier than that by
    /// the samples captured in between: one idle wake in the ordinary case, with no
    /// bound stated here. A receiver may treat `capture_head - segment_reach` as the
    /// position before which no later segment begins, and may end on it something
    /// that waits for earlier audio, knowing it ends that much early at worst.
    pub segment_reach: u32,
}

/// Consecutive level blocks. Block `n` covers samples
/// `[n * LEVEL_BLOCK_SAMPLES, (n + 1) * LEVEL_BLOCK_SAMPLES)` of the producer's capture
/// clock, in its epoch.
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Default)]
pub struct LevelRun {
    /// Block index of `blocks[0]`.
    pub first_block: u64,
    /// Blocks `first_block`, `first_block + 1`, … in order.
    pub blocks: HVec<LevelBlock, LEVEL_HISTORY_BLOCKS>,
}

/// One 100 ms reading of the device's level channel: the raw microphone where `Hello`
/// declares [`ChannelSource::StereoBeamRawMic`], the streamed channel otherwise.
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq, Clone, Copy)]
pub struct LevelBlock {
    /// Mean-square level of the block as −2·dBFS rounded, clamped to 0..=200
    /// (0 dBFS … −100 dBFS in 0.5 dB steps).
    pub half_db: u8,
    /// [`LEVEL_FLAG_PLAYING`] and future bits; see [`LevelBlock::playing`].
    pub flags: u8,
}

impl LevelBlock {
    /// The block's level in dBFS.
    pub fn dbfs(self) -> f32 {
        -(self.half_db as f32) / 2.0
    }

    /// Whether the block carries [`LEVEL_FLAG_PLAYING`]: audio was handed to the device's
    /// speaker output during the block, or within the device's hold before it. The hold
    /// is each device's own, a fixed time of at most 200 ms after the last hand-over: 200 ms
    /// on the ESP pod, none on Reachy. With nothing handed to the output the flag clears
    /// within the hold, however the stream ended and whether or not it ended at all.
    ///
    /// What a receiver may conclude:
    ///
    /// - A flagged block may contain the device's own output.
    /// - An unflagged block had no audio handed to the speaker output during it. It may
    ///   still contain the end of what was handed over before it, for the output's
    ///   buffering depth: the flag marks the hand-over, not the sound.
    /// - On a device with no hold the flag may clear up to one capture period before the
    ///   last hand-over ended, and further, up to that device's capture buffering, when
    ///   its capture is running late; there the first unflagged blocks may also overlap
    ///   the hand-over's end.
    /// - A receiver that needs blocks free of the device's output applies its own tail
    ///   after the last flagged block; that tail is what covers both of the above.
    /// - Neither state says anything about the DAC or the amplifier.
    ///
    /// The block is a span of the producer's capture clock; the hand-over it marks is
    /// on the device's playback clock and is placed on the capture clock only to within
    /// the block and the hold.
    pub fn playing(self) -> bool {
        self.flags & LEVEL_FLAG_PLAYING != 0
    }
}

/// Cumulative counts since boot, each wrapping at `u32::MAX`.
///
/// "Since boot" is one epoch of the producer's capture clock: a total lower than an
/// earlier one is a new epoch seen. `capture_deficit_frames` counts frames of that
/// clock; `capture_xruns` counts its breaks. `playback_underruns` and
/// `playback_discards` are of the device's playback, a clock of its own, and count no
/// frame of the capture clock.
///
/// A count one device has no source for is `None` from that device: "this device does
/// not measure it" never reads as "it measured none".
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq, Clone, Copy, Default)]
pub struct PodCounters {
    /// Capture frames the I2S clock produced and the reader did not get.
    pub capture_deficit_frames: Option<u32>,
    /// Capture overruns the driver reported and the reader recovered from; each one is
    /// a hole of unknown length in the captured audio, a break of the capture clock.
    pub capture_xruns: Option<u32>,
    /// Times playback ran dry mid-stream.
    pub playback_underruns: u32,
    /// Output writes that failed and were survived.
    pub playback_write_failures: Option<u32>,
    /// Times the inbound playback ring was full and the sender was held back.
    pub playback_full_stalls: u32,
    /// Inbound audio chunks dropped.
    pub playback_discards: Option<u32>,
    /// Gate openings the streamer took as the start of a segment. One that did not
    /// become a segment was lost before its `SegmentStart` reached the host (no
    /// connection, or the link would not take the frame): `onsets − segments_opened`
    /// counts those utterances.
    pub onsets: u32,
    /// Segments the streamer opened.
    pub segments_opened: u32,
    /// Segments the streamer lost before their `SegmentEnd` (socket lost, fault).
    pub segments_dropped: u32,
    /// Segments ended because the capture ring lapped the read cursor.
    pub ring_overruns: u32,
    /// Gate → streamer messages dropped because the channel was full.
    pub gate_msg_drops: u32,
    /// Connections established.
    pub connects: u32,
    /// Connection attempts that failed.
    pub connect_failures: u32,
    /// Status frames not sent because the link would not take them.
    pub status_skipped: u32,
    /// Failed allocations.
    pub alloc_failures: Option<u32>,
}

/// Readings taken when the frame was built. `None` is "not available on this device or
/// not readable just now", never zero.
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Copy, Default)]
pub struct PodGauges {
    /// Free heap bytes.
    pub heap_free: Option<u32>,
    /// Lowest free heap bytes since boot.
    pub heap_min: Option<u32>,
    /// Largest free heap block in bytes.
    pub heap_largest: Option<u32>,
    /// Wi-Fi RSSI in dBm.
    pub rssi_dbm: Option<i8>,
    /// Whether the speech gate was open.
    pub gate_open: bool,
    /// The largest gate input seen since the previous status frame; `None` when no
    /// gate read succeeded in that time.
    pub gate_energy: Option<f32>,
    /// The least stack, in bytes, the thread sending this frame has had free since it
    /// started. `None`: this pod does not measure it.
    pub stack_free_min: Option<u32>,
}

// ── Framing codec ─────────────────────────────────────────────────────────────

/// Encode a `StreamFrame` into `buf` as a `u16` LE length prefix followed by the
/// postcard payload.  Returns the number of bytes written (2 + payload length).
///
/// Returns `Err(EncodeError)` if the postcard payload would exceed `MAX_FRAME_BYTES`
/// or if `buf` is too small.
pub fn encode_frame(frame: &StreamFrame, buf: &mut [u8]) -> Result<usize, EncodeError> {
    if buf.len() < 2 {
        return Err(EncodeError::BufferTooSmall);
    }
    let payload_bytes =
        postcard::to_slice(frame, &mut buf[2..]).map_err(|_| EncodeError::PostcardError)?;
    let payload_len = payload_bytes.len();
    if payload_len > MAX_FRAME_BYTES {
        return Err(EncodeError::PayloadTooLarge);
    }
    let len_u16 = payload_len as u16;
    buf[0] = (len_u16 & 0xFF) as u8;
    buf[1] = (len_u16 >> 8) as u8;
    Ok(2 + payload_len)
}

/// Decode a `StreamFrame` from a raw byte slice that starts with the `u16` LE length
/// prefix, followed by the postcard payload.
///
/// The slice must be exactly `2 + length` bytes (i.e. the full framed message).
/// Returns `Err(DecodeError)` on truncation, oversize length, or postcard failure.
pub fn decode_frame(buf: &[u8]) -> Result<StreamFrame, DecodeError> {
    let payload = strip_prefix(buf)?;
    postcard::from_bytes(payload).map_err(|_| DecodeError::PostcardError)
}

/// Validate the `u16` LE length prefix and return the framed postcard payload slice.
///
/// The framing rule (prefix width, endianness, oversize limit) that [`decode_frame`]
/// applies before decoding the payload.  Returns `Truncated` if `buf` is shorter
/// than the declared length, `OversizeFrame` if the prefix exceeds `MAX_FRAME_BYTES`.
fn strip_prefix(buf: &[u8]) -> Result<&[u8], DecodeError> {
    if buf.len() < 2 {
        return Err(DecodeError::Truncated);
    }
    let payload_len = u16::from_le_bytes([buf[0], buf[1]]) as usize;
    if payload_len > MAX_FRAME_BYTES {
        return Err(DecodeError::OversizeFrame { len: payload_len });
    }
    buf.get(2..2 + payload_len).ok_or(DecodeError::Truncated)
}

/// The capture extension's one frame.  Not a connection tag: every connection tag is
/// below 64.
pub const STREAM_FRAME_TAG_CAPTURE: u32 = 64;

/// Errors returned by `encode_frame` and the `wide` module's `encode_wide`.
#[derive(Debug, PartialEq)]
pub enum EncodeError {
    /// Output buffer is smaller than 2 bytes.
    BufferTooSmall,
    /// Postcard payload would exceed the codec's limit: `MAX_FRAME_BYTES`, or
    /// `MAX_WIDE_FRAME_BYTES` for a wide frame.
    PayloadTooLarge,
    /// Postcard serialization failed (typically a capacity overflow in a heapless container).
    PostcardError,
}

/// Errors returned by `decode_frame` and the `wide` module's `decode_wide`.  An
/// `Audio` frame whose PCM run exceeds `MAX_AUDIO_PAYLOAD` is a `PostcardError` from
/// `decode_frame`, refused by the `HVec` capacity bound.
#[derive(Debug, PartialEq)]
pub enum DecodeError {
    /// Input buffer is shorter than the declared length.
    Truncated,
    /// Length prefix exceeds the codec's limit: `MAX_FRAME_BYTES`, or
    /// `MAX_WIDE_FRAME_BYTES` for a wide frame.
    OversizeFrame { len: usize },
    /// Postcard deserialization failed.
    PostcardError,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Discriminant order of [`StreamFrame`]: postcard encodes the enum tag as the
    /// variant's positional index, so these match the declaration order of
    /// `StreamFrame`.
    const STREAM_FRAME_TAG_HELLO: u32 = 0;
    const STREAM_FRAME_TAG_SEGMENT_START: u32 = 1;
    const STREAM_FRAME_TAG_AUDIO: u32 = 2;
    const STREAM_FRAME_TAG_TELEMETRY: u32 = 3;
    const STREAM_FRAME_TAG_SEGMENT_END: u32 = 4;
    const STREAM_FRAME_TAG_END_OF_AUDIO: u32 = 5;
    const STREAM_FRAME_TAG_FLUSH_PLAYBACK: u32 = 6;
    const STREAM_FRAME_TAG_STATUS: u32 = 7;

    fn roundtrip(frame: &StreamFrame) -> StreamFrame {
        let mut buf = [0u8; MAX_FRAME_BYTES + 2];
        let n = encode_frame(frame, &mut buf).expect("encode");
        decode_frame(&buf[..n]).expect("decode")
    }

    #[test]
    fn a_codec_is_named_as_serde_writes_it() {
        for codec in [Codec::S16Le, Codec::S32Le] {
            assert_eq!(
                serde_json::to_value(codec).unwrap(),
                serde_json::Value::from(codec.name())
            );
        }
    }

    #[test]
    fn hello_roundtrip() {
        let frame = StreamFrame::Hello(Hello {
            version: AUDIO_PROTOCOL_VERSION,
            pod_id: HString::try_from("pod-aabbcc").unwrap(),
            sample_rate_hz: 16_000,
            bits_per_sample: 16,
            channels: 1,
            codec: Codec::S16Le,
            channel_source: ChannelSource::AsrBeam,
        });
        assert_eq!(roundtrip(&frame), frame);
    }

    /// Round-trip encode+decode for CommunicationBeam — exercises discriminant 0x03.
    ///
    /// The golden-bytes test only calls encode_frame; this confirms postcard deserialization
    /// of the variant is also correct (so a decode-path bug in the discriminant
    /// would be caught here rather than only on live hardware).
    #[test]
    fn hello_communication_beam_roundtrip() {
        let frame = StreamFrame::Hello(Hello {
            version: AUDIO_PROTOCOL_VERSION,
            pod_id: HString::try_from("pod-aabbcc").unwrap(),
            sample_rate_hz: 16_000,
            bits_per_sample: 16,
            channels: 1,
            codec: Codec::S16Le,
            channel_source: ChannelSource::CommunicationBeam,
        });
        assert_eq!(roundtrip(&frame), frame);
    }

    #[test]
    fn hello_golden_bytes() {
        // Golden bytes for the canonical Hello frame — pin the wire format.
        // If this test fails after a schema change, update the golden bytes AND
        // bump AUDIO_PROTOCOL_VERSION.
        let frame = StreamFrame::Hello(Hello {
            version: 3,
            pod_id: HString::try_from("pod-aabbcc").unwrap(),
            sample_rate_hz: 16_000,
            bits_per_sample: 16,
            channels: 1,
            codec: Codec::S16Le,
            channel_source: ChannelSource::CommunicationBeam,
        });
        let mut buf = [0u8; MAX_FRAME_BYTES + 2];
        let n = encode_frame(&frame, &mut buf).unwrap();
        let payload = &buf[2..n];
        let expected: &[u8] = &[
            0x00, // StreamFrame discriminant 0 = Hello
            0x03, // version = 3
            0x0a, // pod_id length = 10
            b'p', b'o', b'd', b'-', b'a', b'a', b'b', b'b', b'c', b'c', 0x80,
            0x7d, // sample_rate_hz = 16000 varint
            0x10, // bits_per_sample = 16
            0x01, // channels = 1
            0x00, // Codec::S16Le = 0
            0x03, // ChannelSource::CommunicationBeam = 3
        ];
        assert_eq!(
            payload, expected,
            "Hello golden bytes mismatch — bump AUDIO_PROTOCOL_VERSION"
        );
    }

    /// Golden bytes for a stereo `Hello` declaring `StereoBeamRawMic` — pins the
    /// appended discriminant 0x04 and `channels = 2`, and round-trips it.
    #[test]
    fn hello_stereo_beam_raw_mic_golden_bytes() {
        let frame = StreamFrame::Hello(Hello {
            version: 3,
            pod_id: HString::try_from("pod-aabbcc").unwrap(),
            sample_rate_hz: 16_000,
            bits_per_sample: 16,
            channels: 2,
            codec: Codec::S16Le,
            channel_source: ChannelSource::StereoBeamRawMic,
        });
        let mut buf = [0u8; MAX_FRAME_BYTES + 2];
        let n = encode_frame(&frame, &mut buf).unwrap();
        let payload = &buf[2..n];
        let expected: &[u8] = &[
            0x00, // StreamFrame discriminant 0 = Hello
            0x03, // version = 3
            0x0a, // pod_id length = 10
            b'p', b'o', b'd', b'-', b'a', b'a', b'b', b'b', b'c', b'c', 0x80,
            0x7d, // sample_rate_hz = 16000 varint
            0x10, // bits_per_sample = 16
            0x02, // channels = 2
            0x00, // Codec::S16Le = 0
            0x04, // ChannelSource::StereoBeamRawMic = 4
        ];
        assert_eq!(payload, expected);
        assert_eq!(roundtrip(&frame), frame);
    }

    /// A full stereo frame (320 samples × 2 channels × 2 B = 1280 B) fits the payload.
    #[test]
    fn full_stereo_audio_frame_roundtrips() {
        let mut pcm: HVec<u8, MAX_AUDIO_PAYLOAD> = HVec::new();
        for i in 0..AUDIO_SAMPLES_PER_FRAME * 2 * 2 {
            pcm.push(i as u8).unwrap();
        }
        assert_eq!(pcm.len(), MAX_AUDIO_PAYLOAD);
        let frame = StreamFrame::Audio(AudioFrame {
            segment_id: 1,
            first_sample_index: 0,
            device_ts_us: 0,
            pcm,
        });
        assert_eq!(roundtrip(&frame), frame);
    }

    // This test only verifies that
    // postcard round-trips the version byte faithfully.  Rejecting a mismatched version
    // is the consumer's responsibility, not this wire type's.
    #[test]
    fn hello_version_field_survives_roundtrip() {
        let frame = StreamFrame::Hello(Hello {
            version: 99,
            pod_id: HString::try_from("pod-test").unwrap(),
            sample_rate_hz: 16_000,
            bits_per_sample: 16,
            channels: 1,
            codec: Codec::S16Le,
            channel_source: ChannelSource::AsrBeam,
        });
        let mut buf = [0u8; MAX_FRAME_BYTES + 2];
        let n = encode_frame(&frame, &mut buf).unwrap();
        let decoded = decode_frame(&buf[..n]).unwrap();
        if let StreamFrame::Hello(h) = decoded {
            assert_ne!(
                h.version, AUDIO_PROTOCOL_VERSION,
                "version 99 should differ from current"
            );
        } else {
            panic!("expected Hello");
        }
    }

    #[test]
    fn segment_start_roundtrip() {
        let frame = StreamFrame::SegmentStart(SegmentStart {
            segment_id: 1,
            base_sample_index: 48_000,
            base_device_ts_us: 3_000_000,
            preroll_samples: 16_000,
        });
        assert_eq!(roundtrip(&frame), frame);
    }

    #[test]
    fn segment_start_golden_bytes() {
        let frame = StreamFrame::SegmentStart(SegmentStart {
            segment_id: 1,
            base_sample_index: 0,
            base_device_ts_us: 0,
            preroll_samples: 0,
        });
        let mut buf = [0u8; MAX_FRAME_BYTES + 2];
        let n = encode_frame(&frame, &mut buf).unwrap();
        let payload = &buf[2..n];
        // postcard: discriminant 1, then four varint-encoded fields (all small)
        let expected: &[u8] = &[
            0x01, // StreamFrame discriminant 1 = SegmentStart
            0x01, // segment_id = 1
            0x00, // base_sample_index = 0
            0x00, // base_device_ts_us = 0
            0x00, // preroll_samples = 0
        ];
        assert_eq!(payload, expected, "SegmentStart golden bytes mismatch");
    }

    #[test]
    fn audio_frame_roundtrip() {
        let mut pcm: HVec<u8, MAX_AUDIO_PAYLOAD> = HVec::new();
        for i in 0u8..20 {
            pcm.push(i).unwrap();
        }
        let frame = StreamFrame::Audio(AudioFrame {
            segment_id: 2,
            first_sample_index: 320,
            device_ts_us: 20_000,
            pcm,
        });
        assert_eq!(roundtrip(&frame), frame);
    }

    #[test]
    fn max_audio_frame_fits_in_max_frame_bytes() {
        // A full-capacity AudioFrame (1280 bytes PCM) must encode within MAX_FRAME_BYTES.
        let mut pcm: HVec<u8, MAX_AUDIO_PAYLOAD> = HVec::new();
        for i in 0..MAX_AUDIO_PAYLOAD {
            pcm.push((i & 0xFF) as u8).unwrap();
        }
        let frame = StreamFrame::Audio(AudioFrame {
            segment_id: 0,
            first_sample_index: 0,
            device_ts_us: 0,
            pcm,
        });
        let mut buf = [0u8; MAX_FRAME_BYTES + 2];
        let n = encode_frame(&frame, &mut buf).expect("max AudioFrame must fit in MAX_FRAME_BYTES");
        let payload_len = n - 2;
        assert!(
            payload_len <= MAX_FRAME_BYTES,
            "payload {payload_len} exceeds MAX_FRAME_BYTES {MAX_FRAME_BYTES}"
        );
    }

    #[test]
    fn telemetry_azimuths_roundtrip() {
        let frame = StreamFrame::Telemetry(Telemetry {
            device_ts_us: 1_000_000,
            kind: TelemetryKind::Azimuths {
                values: [0.5, f32::NAN, 1.2, f32::NAN],
            },
        });
        let decoded = roundtrip(&frame);
        if let StreamFrame::Telemetry(t) = decoded {
            if let TelemetryKind::Azimuths { values } = t.kind {
                assert!((values[0] - 0.5f32).abs() < 1e-6);
                assert!(values[1].is_nan());
                assert!((values[2] - 1.2f32).abs() < 1e-6);
                assert!(values[3].is_nan());
            } else {
                panic!("expected Azimuths");
            }
        } else {
            panic!("expected Telemetry");
        }
    }

    #[test]
    fn telemetry_spenergy_roundtrip() {
        let frame = StreamFrame::Telemetry(Telemetry {
            device_ts_us: 2_000_000,
            kind: TelemetryKind::SpEnergy {
                values: [100.0, 200.0, 150.0, 50.0],
            },
        });
        assert_eq!(roundtrip(&frame), frame);
    }

    #[test]
    fn segment_end_vad_release_roundtrip() {
        let frame = StreamFrame::SegmentEnd(SegmentEnd {
            segment_id: 1,
            device_ts_us: 5_000_000,
            frames_sent: 250,
            samples_sent: 80_000,
            reason: EndReason::VadRelease,
        });
        assert_eq!(roundtrip(&frame), frame);
    }

    #[test]
    fn segment_end_overrun_roundtrip() {
        let frame = StreamFrame::SegmentEnd(SegmentEnd {
            segment_id: 2,
            device_ts_us: 6_000_000,
            frames_sent: 10,
            samples_sent: 3_200,
            reason: EndReason::Overrun,
        });
        assert_eq!(roundtrip(&frame), frame);
    }

    /// The appended variant round-trips, and its tag sits after `Overrun` — the
    /// positional-tag guarantee that older peers keep decoding the older variants.
    #[test]
    fn segment_end_internal_error_roundtrip() {
        let frame = StreamFrame::SegmentEnd(SegmentEnd {
            segment_id: 3,
            device_ts_us: 7_000_000,
            frames_sent: 5,
            samples_sent: 1_600,
            reason: EndReason::InternalError,
        });
        assert_eq!(roundtrip(&frame), frame);

        let tag = |r: EndReason| {
            let mut buf = [0u8; 64];
            let f = StreamFrame::SegmentEnd(SegmentEnd {
                segment_id: 3,
                device_ts_us: 7_000_000,
                frames_sent: 5,
                samples_sent: 1_600,
                reason: r,
            });
            let n = encode_frame(&f, &mut buf).expect("encode");
            buf[n - 1]
        };
        assert_eq!(tag(EndReason::VadRelease), 0);
        assert_eq!(tag(EndReason::Overrun), 1);
        assert_eq!(tag(EndReason::InternalError), 2);
        assert_eq!(tag(EndReason::SourceLoss), 3);
        assert_eq!(tag(EndReason::StreamEnd), 4);
    }

    /// The capture extension's appended `Codec` and `ChannelSource` values take the next
    /// positional index; the old values keep their bytes.
    #[test]
    fn appended_hello_enum_values_take_next_index() {
        let hello_tail = |codec: Codec, channel_source: ChannelSource| {
            let bytes = frame_bytes(&StreamFrame::Hello(Hello {
                version: AUDIO_PROTOCOL_VERSION,
                pod_id: HString::try_from("p").unwrap(),
                sample_rate_hz: 16_000,
                bits_per_sample: 16,
                channels: 1,
                codec,
                channel_source,
            }));
            [bytes[bytes.len() - 2], bytes[bytes.len() - 1]]
        };
        assert_eq!(hello_tail(Codec::S16Le, ChannelSource::AsrBeam), [0, 0]);
        assert_eq!(hello_tail(Codec::S32Le, ChannelSource::AsrBeam), [1, 0]);
        assert_eq!(
            hello_tail(Codec::S16Le, ChannelSource::StereoBeamRawMic),
            [0, 4]
        );
        assert_eq!(hello_tail(Codec::S16Le, ChannelSource::Described), [0, 5]);
    }

    /// The tag a connection frame encodes with; exhaustive, so a new `StreamFrame`
    /// variant does not compile here until it has a tag.
    fn connection_tag(frame: &StreamFrame) -> u32 {
        match frame {
            StreamFrame::Hello(_) => STREAM_FRAME_TAG_HELLO,
            StreamFrame::SegmentStart(_) => STREAM_FRAME_TAG_SEGMENT_START,
            StreamFrame::Audio(_) => STREAM_FRAME_TAG_AUDIO,
            StreamFrame::Telemetry(_) => STREAM_FRAME_TAG_TELEMETRY,
            StreamFrame::SegmentEnd(_) => STREAM_FRAME_TAG_SEGMENT_END,
            StreamFrame::EndOfAudio(_) => STREAM_FRAME_TAG_END_OF_AUDIO,
            StreamFrame::FlushPlayback(_) => STREAM_FRAME_TAG_FLUSH_PLAYBACK,
            StreamFrame::Status(_) => STREAM_FRAME_TAG_STATUS,
        }
    }

    #[test]
    fn every_connection_tag_is_below_the_capture_tag() {
        let frames = [
            StreamFrame::Hello(Hello {
                version: AUDIO_PROTOCOL_VERSION,
                pod_id: HString::try_from("p").unwrap(),
                sample_rate_hz: 16_000,
                bits_per_sample: 16,
                channels: 1,
                codec: Codec::S16Le,
                channel_source: ChannelSource::AsrBeam,
            }),
            StreamFrame::SegmentStart(SegmentStart {
                segment_id: 0,
                base_sample_index: 0,
                base_device_ts_us: 0,
                preroll_samples: 0,
            }),
            StreamFrame::Audio(AudioFrame {
                segment_id: 0,
                first_sample_index: 0,
                device_ts_us: 0,
                pcm: HVec::new(),
            }),
            StreamFrame::Telemetry(Telemetry {
                device_ts_us: 0,
                kind: TelemetryKind::SpEnergy { values: [0.0; 4] },
            }),
            StreamFrame::SegmentEnd(SegmentEnd {
                segment_id: 0,
                device_ts_us: 0,
                frames_sent: 0,
                samples_sent: 0,
                reason: EndReason::VadRelease,
            }),
            StreamFrame::EndOfAudio(EndOfAudio {}),
            StreamFrame::FlushPlayback(FlushPlayback {}),
            StreamFrame::Status(Status {
                device_ts_us: 0,
                capture_head: 0,
                capture_head_ts_us: 0,
                levels: LevelRun::default(),
                counters: PodCounters::default(),
                gauges: PodGauges::default(),
                segment_reach: 0,
            }),
        ];
        for frame in &frames {
            let tag = connection_tag(frame);
            assert!(tag < STREAM_FRAME_TAG_CAPTURE, "{frame:?} has tag {tag}");
            assert_eq!(u32::from(frame_bytes(frame)[2]), tag);
        }
    }

    /// The connection decoder does not accept the capture extension's tag.
    #[test]
    fn connection_decoders_refuse_the_capture_tag() {
        // Tag 64, then a `Read` body (nested tag 1 and three zero fields).
        let buf = [0x05, 0x00, 0x40, 0x01, 0x00, 0x00, 0x00];
        assert_eq!(decode_frame(&buf), Err(DecodeError::PostcardError));
    }

    #[test]
    fn end_of_audio_roundtrip() {
        let frame = StreamFrame::EndOfAudio(EndOfAudio {});
        assert_eq!(roundtrip(&frame), frame);
    }

    #[test]
    fn flush_playback_roundtrip() {
        let frame = StreamFrame::FlushPlayback(FlushPlayback {});
        assert_eq!(roundtrip(&frame), frame);
    }

    #[test]
    fn end_of_audio_golden_bytes() {
        // An EndOfAudio frame's postcard payload is exactly its one-byte enum tag (5):
        // the body is a fieldless struct, which postcard encodes as zero bytes.
        let frame = StreamFrame::EndOfAudio(EndOfAudio {});
        let mut buf = [0u8; MAX_FRAME_BYTES + 2];
        let n = encode_frame(&frame, &mut buf).unwrap();
        assert_eq!(
            &buf[2..n],
            &[0x05],
            "EndOfAudio payload must be the single tag byte 5 (empty body)"
        );
    }

    #[test]
    fn flush_playback_golden_bytes() {
        // A FlushPlayback frame's postcard payload is exactly its one-byte enum tag (6).
        let frame = StreamFrame::FlushPlayback(FlushPlayback {});
        let mut buf = [0u8; MAX_FRAME_BYTES + 2];
        let n = encode_frame(&frame, &mut buf).unwrap();
        assert_eq!(
            &buf[2..n],
            &[0x06],
            "FlushPlayback payload must be the single tag byte 6 (empty body)"
        );
    }

    /// A status frame carrying `n` blocks from `first_block`, with every optional
    /// counter and gauge `Some` when `first_block` is even and `None` when odd, so the
    /// round-trip cases cover both.
    fn status(first_block: u64, n: usize) -> Status {
        let some = first_block.is_multiple_of(2);
        let opt = |v: u32| if some { Some(v) } else { None };
        let mut blocks = HVec::new();
        for i in 0..n {
            blocks
                .push(LevelBlock {
                    half_db: (i % 201) as u8,
                    flags: if i % 3 == 0 { LEVEL_FLAG_PLAYING } else { 0 },
                })
                .unwrap();
        }
        Status {
            device_ts_us: 123_456_789,
            capture_head: 292_876_480,
            capture_head_ts_us: 123_456_700,
            levels: LevelRun {
                first_block,
                blocks,
            },
            counters: PodCounters {
                capture_deficit_frames: opt(7),
                capture_xruns: opt(1),
                playback_underruns: 3,
                playback_write_failures: opt(u32::MAX),
                playback_full_stalls: 9,
                playback_discards: opt(0),
                onsets: 44,
                segments_opened: 41,
                segments_dropped: 2,
                ring_overruns: 0,
                gate_msg_drops: 5,
                connects: 6,
                connect_failures: 1,
                status_skipped: 4,
                alloc_failures: opt(0),
            },
            gauges: PodGauges {
                heap_free: opt(81_234),
                heap_min: opt(60_000),
                heap_largest: opt(31_744),
                rssi_dbm: if some { Some(-61) } else { None },
                gate_open: some,
                gate_energy: if some { Some(0.41) } else { None },
                stack_free_min: opt(9_216),
            },
            segment_reach: if some { 16_000 } else { 4_321 },
        }
    }

    #[test]
    fn status_roundtrips_at_0_10_and_300_blocks_with_options_some_and_none() {
        for first_block in [182_000u64, 182_001] {
            for n in [0, 10, LEVEL_HISTORY_BLOCKS] {
                let frame = StreamFrame::Status(status(first_block, n));
                assert_eq!(
                    roundtrip(&frame),
                    frame,
                    "first_block {first_block}, {n} blocks"
                );
            }
        }
    }

    #[test]
    fn full_status_frame_fits_max_frame_bytes() {
        // Worst case: every varint at its widest and a full history.
        let mut s = status(u64::MAX, LEVEL_HISTORY_BLOCKS);
        s.device_ts_us = u64::MAX;
        s.capture_head = u64::MAX;
        s.capture_head_ts_us = u64::MAX;
        s.segment_reach = u32::MAX;
        s.counters = PodCounters {
            capture_deficit_frames: Some(u32::MAX),
            capture_xruns: Some(u32::MAX),
            playback_underruns: u32::MAX,
            playback_write_failures: Some(u32::MAX),
            playback_full_stalls: u32::MAX,
            playback_discards: Some(u32::MAX),
            onsets: u32::MAX,
            segments_opened: u32::MAX,
            segments_dropped: u32::MAX,
            ring_overruns: u32::MAX,
            gate_msg_drops: u32::MAX,
            connects: u32::MAX,
            connect_failures: u32::MAX,
            status_skipped: u32::MAX,
            alloc_failures: Some(u32::MAX),
        };
        s.gauges = PodGauges {
            heap_free: Some(u32::MAX),
            heap_min: Some(u32::MAX),
            heap_largest: Some(u32::MAX),
            rssi_dbm: Some(i8::MIN),
            gate_open: true,
            gate_energy: Some(f32::MAX),
            stack_free_min: Some(u32::MAX),
        };
        for b in s.levels.blocks.iter_mut() {
            *b = LevelBlock {
                half_db: 200,
                flags: 0xFF,
            };
        }
        let frame = StreamFrame::Status(s);
        let mut buf = [0u8; MAX_FRAME_BYTES + 2];
        let n = encode_frame(&frame, &mut buf).expect("a full status frame must encode");
        assert!(n - 2 <= MAX_FRAME_BYTES, "payload {} bytes", n - 2);
        assert_eq!(decode_frame(&buf[..n]).unwrap(), frame);
    }

    #[test]
    fn level_block_reads_back_dbfs_and_playing() {
        let b = LevelBlock {
            half_db: 157,
            flags: LEVEL_FLAG_PLAYING,
        };
        assert_eq!(b.dbfs(), -78.5);
        assert!(b.playing());
        assert!(
            !LevelBlock {
                half_db: 0,
                flags: 0
            }
            .playing()
        );
    }

    #[test]
    fn min_readable_version_is_three() {
        assert_eq!(AUDIO_PROTOCOL_VERSION, 4);
        assert_eq!(AUDIO_PROTOCOL_MIN_READABLE, 3);
    }

    #[test]
    fn decode_truncated_length_prefix() {
        assert_eq!(decode_frame(&[]), Err(DecodeError::Truncated));
        assert_eq!(decode_frame(&[0x05]), Err(DecodeError::Truncated));
    }

    #[test]
    fn decode_truncated_payload() {
        // Length says 10 bytes but only 3 payload bytes present.
        let buf = [0x0A, 0x00, 0x01, 0x02, 0x03];
        assert_eq!(decode_frame(&buf), Err(DecodeError::Truncated));
    }

    #[test]
    fn decode_oversize_length_prefix_rejected() {
        // Length field = MAX_FRAME_BYTES + 1 → OversizeFrame.
        let too_big = (MAX_FRAME_BYTES + 1) as u16;
        let buf = [(too_big & 0xFF) as u8, (too_big >> 8) as u8];
        assert_eq!(
            decode_frame(&buf),
            Err(DecodeError::OversizeFrame {
                len: MAX_FRAME_BYTES + 1
            })
        );
    }

    #[test]
    fn decode_garbage_payload_returns_postcard_error() {
        // Valid length, garbage payload bytes → PostcardError.
        let payload = [0xDE, 0xAD, 0xBE, 0xEF];
        let len = payload.len() as u16;
        let mut buf = vec![0u8; 2 + payload.len()];
        buf[0] = (len & 0xFF) as u8;
        buf[1] = (len >> 8) as u8;
        buf[2..].copy_from_slice(&payload);
        assert_eq!(decode_frame(&buf), Err(DecodeError::PostcardError));
    }

    fn frame_bytes(frame: &StreamFrame) -> Vec<u8> {
        let mut buf = [0u8; MAX_FRAME_BYTES + 2];
        let n = encode_frame(frame, &mut buf).expect("encode");
        buf[..n].to_vec()
    }

    #[test]
    fn stream_frame_tag_constants_match_encoded_discriminants() {
        // The STREAM_FRAME_TAG_* constants are the tag byte each variant has on disk
        // and on the wire (postcard encodes the enum tag as a varint of the variant's
        // positional index).  If a variant is inserted/reordered/removed, the derived
        // encoder reassigns discriminants and recorded frames no longer decode as what
        // they were.  This test reads the first postcard byte of each encoded variant
        // and asserts it equals the matching constant, so a reorder fails loudly here.
        // Each constant is < 128, so its varint encoding is exactly one byte == the
        // constant value.
        let cases: [(StreamFrame, u32); 8] = [
            (
                StreamFrame::Hello(Hello {
                    version: AUDIO_PROTOCOL_VERSION,
                    pod_id: HString::try_from("pod-aabbcc").unwrap(),
                    sample_rate_hz: 16_000,
                    bits_per_sample: 16,
                    channels: 1,
                    codec: Codec::S16Le,
                    channel_source: ChannelSource::AsrBeam,
                }),
                STREAM_FRAME_TAG_HELLO,
            ),
            (
                StreamFrame::SegmentStart(SegmentStart {
                    segment_id: 1,
                    base_sample_index: 0,
                    base_device_ts_us: 0,
                    preroll_samples: 0,
                }),
                STREAM_FRAME_TAG_SEGMENT_START,
            ),
            (
                StreamFrame::Audio(AudioFrame {
                    segment_id: 0,
                    first_sample_index: 0,
                    device_ts_us: 0,
                    pcm: HVec::new(),
                }),
                STREAM_FRAME_TAG_AUDIO,
            ),
            (
                StreamFrame::Telemetry(Telemetry {
                    device_ts_us: 0,
                    kind: TelemetryKind::SpEnergy { values: [0.0; 4] },
                }),
                STREAM_FRAME_TAG_TELEMETRY,
            ),
            (
                StreamFrame::SegmentEnd(SegmentEnd {
                    segment_id: 0,
                    device_ts_us: 0,
                    frames_sent: 0,
                    samples_sent: 0,
                    reason: EndReason::VadRelease,
                }),
                STREAM_FRAME_TAG_SEGMENT_END,
            ),
            (
                StreamFrame::EndOfAudio(EndOfAudio {}),
                STREAM_FRAME_TAG_END_OF_AUDIO,
            ),
            (
                StreamFrame::FlushPlayback(FlushPlayback {}),
                STREAM_FRAME_TAG_FLUSH_PLAYBACK,
            ),
            (StreamFrame::Status(status(0, 0)), STREAM_FRAME_TAG_STATUS),
        ];
        for (frame, expected_tag) in cases {
            let bytes = frame_bytes(&frame);
            // bytes[0..2] = u16 LE length prefix; bytes[2] = first postcard byte = tag varint.
            assert!(expected_tag < 128, "constant must fit a one-byte varint");
            assert_eq!(
                bytes[2] as u32, expected_tag,
                "encoded discriminant for {frame:?} must match its STREAM_FRAME_TAG_* constant; \
                 a mismatch means StreamFrame was reordered without updating the constants"
            );
        }
    }

    #[test]
    fn encode_buffer_too_small() {
        let frame = StreamFrame::Hello(Hello {
            version: 1,
            pod_id: HString::try_from("x").unwrap(),
            sample_rate_hz: 16_000,
            bits_per_sample: 16,
            channels: 1,
            codec: Codec::S16Le,
            channel_source: ChannelSource::AsrBeam,
        });
        let mut buf = [0u8; 1]; // too small even for the prefix
        assert_eq!(
            encode_frame(&frame, &mut buf),
            Err(EncodeError::BufferTooSmall)
        );
    }
}
