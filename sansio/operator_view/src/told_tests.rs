use serde_json::{Value, json};

use super::*;

/// 2025-12-05 12:34:56.789 UTC.
const T: u64 = 1_764_938_096_789;
const RID: &str = "00112233445566778899aabbccddeeff";

fn ev(event: &str, fields: Value) -> String {
    let mut line = json!({"ts_ms": T, "event": event});
    for (k, v) in fields.as_object().expect("fields are an object") {
        line[k] = v.clone();
    }
    line.to_string()
}

/// The family and the text of the one event line `line` shows, and
/// whatever `view` lines followed it.
fn told(view: &mut View, line: &str) -> (String, String, Vec<String>) {
    let mut out = String::new();
    view.line(line, Shown::Yes, &mut out);
    let mut shown = None;
    let mut notes = Vec::new();
    for l in out.lines() {
        if l.starts_with("-- ") || l.starts_with("health: ") {
            continue;
        }
        let (family, text) = l[TIME_WIDTH + 1..].split_at(rules::FAMILY_WIDTH);
        let text = text.strip_prefix(' ').expect("a space after the family");
        if family.trim_end() == "view" {
            notes.push(text.to_owned());
        } else {
            assert!(shown.is_none(), "two event lines shown: {out}");
            shown = Some((family.trim_end().to_owned(), text.to_owned()));
        }
    }
    let (family, text) = shown.unwrap_or_else(|| panic!("nothing shown: {out}"));
    (family, text, notes)
}

/// A view that has read a `turn_record_started` at 16 kHz.
fn at_16k() -> View {
    let mut view = View::new();
    let mut out = String::new();
    view.line(
        &ev(
            "turn_record_started",
            json!({"record_id": RID, "nominal_rate_hz": 16000,
                   "epoch_id": "0123456789abcdef", "detail": "decisions"}),
        ),
        Shown::HealthOnly,
        &mut out,
    );
    view
}

fn address(start: u64, end: u64) -> Value {
    json!({"stream_key": 1, "epoch_id": "0123456789abcdef", "start_frame": start, "end_frame": end})
}

fn with(mut base: Value, more: Value) -> Value {
    for (k, v) in more.as_object().expect("an object") {
        base[k] = v.clone();
    }
    base
}

fn utterance_fields() -> Value {
    with(
        address(16000, 40000),
        json!({"channel": 2, "direction": {"kind": "fixed_beam", "angle_rad": 0.5},
               "route": "kitchen", "opening": "grant", "claim_stream_key": 1,
               "claim_start_frame": 15000, "claim_end_frame": 16000, "wake_end_frame": 16000,
               "end": "speech", "over_playback": false}),
    )
}

fn claim() -> Value {
    with(
        address(0, 1280),
        json!({"channel": 3, "word": "hey_brenn", "score": 0.873, "level": -30.5,
               "direction": {"kind": "fixed_beam", "angle_rad": 0.5}, "wake_end_frame": 1280}),
    )
}

fn reply_fields() -> Value {
    json!({"speech": "It is four o'clock.", "answers": "t-1",
           "marks": [{"at": 0, "mark": "reply", "to": "t-1"}, {"at": 5, "mark": "listen"}]})
}

/// The chip's twelve routing bytes, each `b`.
fn op_all(b: u8) -> Value {
    Value::from(vec![b; 12])
}

fn granted() -> Value {
    json!({"rate_hz": 48000, "format": "s16_le", "channels": 2,
           "period_frames": 480, "buffer_frames": 1920})
}

/// Every told event of the stdout and the record, as its writer writes it,
/// and the family and text the view shows of it.
#[test]
fn every_told_event_says_its_sentence() {
    let cases: Vec<(&str, Value, &str, &str)> = vec![
        (
            "playback_mixer_set",
            json!({"name": "XVF3800", "elements": [
                {"index": 0, "found": {"volume": {"min": 0, "max": 100, "values": [10, 10]}, "switch": null},
                 "set": {"volume": {"min": 0, "max": 100, "values": [80, 80]}, "switch": [true, true]}}],
                "mono_us": 1, "wall_us": 2}),
            "card",
            "mixer XVF3800 set: element 0 volume [80,80] switch [true,true]",
        ),
        (
            "routing_read",
            json!({"node": "/dev/x", "op_all": op_all(0), "packing": [0, 0],
                   "decided": [{"channel": 0, "slot": "a", "category": 1, "source": 2, "role": "ref"}],
                   "unchecked_channels": [4, 5]}),
            "card",
            "routing read from /dev/x: 1 channels decided, unchecked [4,5]",
        ),
        (
            "routing_written",
            json!({"before": op_all(0), "op_all": op_all(1), "write_error": null}),
            "card",
            "routing written",
        ),
        (
            "routing_restored",
            json!({"op_all": op_all(0), "write_error": "short write"}),
            "card",
            "routing put back, but the write said: short write",
        ),
        (
            "routing_refused",
            json!({"reason": "not_routable", "detail": "no such chip"}),
            "card",
            "routing refused: not_routable: no such chip",
        ),
        (
            "routing_restore_failed",
            json!({"before": op_all(0), "holds": null, "detail": "gone"}),
            "card",
            "routing NOT put back: gone",
        ),
        (
            "capture_started",
            json!({"record_id": RID, "dir": "rec", "file": "0000000001-x-0000000000.flog",
                   "budget_bytes": 1, "file_bytes": 1, "found_files": 0, "found_bytes": 0,
                   "card": null, "device": "hw:1",
                   "asked": {"rate_hz": 16000, "format": "s16_le", "channels": 6},
                   "granted": {"rate_hz": 16000, "format": "s16_le", "channels": 6,
                               "period_frames": 256, "buffer_frames": 1024},
                   "roles": ["ref", "mic0"], "frame": 0, "mono_us": 1, "wall_us": 2}),
            "capture",
            "capture started on hw:1: 16000 Hz s16_le × 6, roles ref, mic0; recording in rec, first file 0000000001-x-0000000000.flog",
        ),
        (
            "capture_gap",
            json!({"record_id": RID, "cause": "overrun", "at_frame": 32000, "frames": 8000,
                   "detail": "x", "mono_us": 1, "wall_us": 2}),
            "capture",
            "gap: overrun at frame 32000, 0.50 s",
        ),
        (
            "capture_gap",
            json!({"record_id": RID, "cause": "suspend", "at_frame": 7, "frames": null,
                   "detail": "x", "mono_us": 1, "wall_us": 2}),
            "capture",
            "gap: suspend at frame 7, unmeasured",
        ),
        (
            "capture_late",
            json!({"record_id": RID, "at_frame": 16000, "backlog_frames": 512, "mono_us": 1, "wall_us": 2}),
            "capture",
            "late: 0.03 s behind at frame 16000",
        ),
        (
            "capture_stopped",
            json!({"record_id": RID, "frames": 160000, "gaps": 2, "mono_us": 1, "wall_us": 2}),
            "capture",
            "capture stopped: 10.00 s delivered, 2 gaps",
        ),
        (
            "capture_failed",
            json!({"record_id": RID, "reason": "stream_died", "detail": "EIO", "at_frame": null,
                   "mono_us": 1, "wall_us": 2}),
            "capture",
            "capture FAILED: stream_died: EIO",
        ),
        (
            "front_end_discontinuity",
            json!({"stream_key": 1, "epoch_id": "0123456789abcdef", "at_frame": 48000,
                   "frames": 1600, "cause": "dropped_queue_full",
                   "cancelled_flushed": [0, 0], "beams_flushed": [0, 0]}),
            "capture",
            "front end discontinuity: dropped_queue_full at frame 48000, 0.10 s",
        ),
        (
            "front_end_dropped",
            json!({"since_frame": 160000, "at_frame": 320000, "blocks_queue_full": 3,
                   "blocks_catching_up": 5, "frames": 8000}),
            "capture",
            "front end DROPPED 0.50 s between frames 160000 and 320000: 3 blocks with the \
             queue full, 5 catching up",
        ),
        (
            "front_end_failed",
            json!({"at_frame": 0, "detail": "thread would not start"}),
            "capture",
            "front end FAILED at frame 0: thread would not start",
        ),
        (
            "front_end_stopped",
            json!({"blocks_offered": 100, "blocks_dropped_queue_full": 1,
                   "blocks_dropped_catching_up": 2, "frames_dropped": 768,
                   "end": "stalled", "detail": null}),
            "capture",
            "front end ended stalled: of 100 blocks, 1 dropped with the queue full and 2 \
             catching up, 768 frames",
        ),
        (
            "wake_claim",
            claim(),
            "wake",
            "claim hey_brenn on channel 3, score 0.87",
        ),
        (
            "wake_crossing",
            with(
                address(0, 1280),
                json!({"channel": 0, "word": "hey_brenn", "score": 0.6, "wake_end_frame": 1280}),
            ),
            "wake",
            "single-mic crossing hey_brenn on channel 0, score 0.60",
        ),
        (
            "wake_request",
            with(
                claim(),
                json!({"meaning": "address", "route": "kitchen", "claims": 2}),
            ),
            "wake",
            "request hey_brenn on channel 3, score 0.87 (address → kitchen), 2 claims",
        ),
        (
            "wake_dropped",
            with(claim(), json!({"reason": "level", "level_floor": -40.0})),
            "wake",
            "dropped hey_brenn on channel 3, score 0.87: level (floor -40.00)",
        ),
        (
            "wake_dropped",
            with(claim(), json!({"reason": "own_playback"})),
            "wake",
            "dropped hey_brenn on channel 3, score 0.87: own_playback",
        ),
        (
            "wake_grant",
            with(
                with(json!({"source": 0}), claim()),
                json!({"meaning": "command", "claims": 1}),
            ),
            "wake",
            "granted hey_brenn (command)",
        ),
        (
            "wake_refusal",
            with(
                with(json!({"source": 9}), claim()),
                json!({"meaning": "address", "route": "r", "claims": 1, "reason": "unknown_source"}),
            ),
            "wake",
            "refused hey_brenn (address → r): unknown_source",
        ),
        (
            "wake_clipped",
            with(address(0, 1280), json!({"channel": 3, "samples": 12})),
            "wake",
            "wake input clipped on channel 3: 12 samples",
        ),
        (
            "speech_clipped",
            with(address(0, 1280), json!({"channel": 2, "samples": 4})),
            "wake",
            "listening clipped on channel 2: 4 samples",
        ),
        (
            "listen_opened",
            with(
                address(16000, 16000),
                json!({"channel": 2, "direction": {"kind": "fixed_beam", "angle_rad": 0.5},
                       "route": "kitchen", "opening": "listen",
                       "restored_start_frame": 1, "restored_end_frame": 2}),
            ),
            "listen",
            "listening on channel 2 for kitchen, opened by listen, restored where it was",
        ),
        (
            "listen_closed",
            with(address(0, 1), json!({"reason": "heard"})),
            "listen",
            "listening closed: heard",
        ),
        (
            "listen_unopened",
            with(address(0, 1), json!({"deadline_frame": 9})),
            "listen",
            "no listening window opened",
        ),
        (
            "utterance",
            with(utterance_fields(), json!({"over_playback": true})),
            "listen",
            "utterance 1.50 s, ended speech, over playback",
        ),
        (
            "transcribe_asked",
            with(utterance_fields(), json!({"gain": 1.0, "rate_hz": 16000})),
            "listen",
            "transcription asked of 1.50 s",
        ),
        (
            "transcript_forgone",
            address(0, 1),
            "listen",
            "transcription forgone: speech resumed",
        ),
        (
            "transcript_stale",
            address(0, 1),
            "listen",
            "transcript of a forgone request dropped",
        ),
        (
            "transcript_in_hand",
            utterance_fields(),
            "listen",
            "transcript in hand: held until the utterance ends",
        ),
        (
            "transcript_dropped",
            address(0, 1),
            "listen",
            "transcript dropped: speech resumed",
        ),
        (
            "turn_input",
            json!({"stream_key": 1, "epoch_id": "0123456789abcdef", "at_frame": 9, "now_ns": 1,
                   "input": with(address(0, 1), json!({"kind": "transcript", "heard": {
                       "result": "heard", "text": "what time is it",
                       "confidence": {"avg_logprob": -0.25, "no_speech_prob": 0.012,
                                      "compression_ratio": 1.0, "segments": 1}}}))}),
            "listen",
            "heard \"what time is it\" (no_speech_prob 0.01, avg_logprob -0.25)",
        ),
        (
            "turn_input",
            json!({"stream_key": 1, "epoch_id": "0123456789abcdef", "at_frame": 9, "now_ns": 1,
                   "input": with(address(0, 1), json!({"kind": "transcript", "heard": {
                       "result": "failed", "failure_kind": "timed_out", "detail": "10 s"}}))}),
            "listen",
            "transcription failed: timed_out: 10 s",
        ),
        (
            "transcript_gate",
            with(
                address(0, 1),
                json!({"provenance": "wake", "verdict": "decline", "reason": "failed",
                       "failure": "refused"}),
            ),
            "listen",
            "gate: decline, failed (refused)",
        ),
        (
            "turn_started",
            with(
                json!({"turn": "t-1", "turn_route": "kitchen", "provenance": "wake"}),
                utterance_fields(),
            ),
            "turn",
            "turn t-1 started for kitchen by wake, utterance 1.50 s",
        ),
        (
            "turn_dispatch",
            json!({"route": "kitchen", "body": {"type": "utterance", "utterance": "t-2",
                   "pod": "p", "room": "r", "text": "and now?",
                   "interrupted": {"utterance": "t-1", "heard_ms": 800, "total_ms": 2000,
                                   "heard_text": null}}}),
            "turn",
            "to kitchen: \"and now?\" (after an interruption)",
        ),
        (
            "turn_level",
            with(
                address(16000, 40000),
                json!({"speech_dbfs": -31.25, "source": "raw_mic",
                       "ambient": {"dbfs": -62.5, "blocks": 100, "age_ms": 300, "carried": false},
                       "held": 120, "playing": 12, "addressed": 5, "dead": 3}),
            ),
            "turn",
            "level of 1.50 s: speech -31.2 dBFS, room -62.5 dBFS over 100 readings, 300 ms old; \
             of 120 readings before, 12 playing, 5 addressed, 3 dead",
        ),
        (
            "turn_level",
            with(
                address(16000, 40000),
                json!({"speech_dbfs": null, "source": "raw_mic", "ambient": null,
                       "held": 4, "playing": 0, "addressed": 0, "dead": 4}),
            ),
            "turn",
            "level of 1.50 s: speech unmeasured, room never heard; of 4 readings before, \
             0 playing, 0 addressed, 4 dead",
        ),
        (
            "turn_level",
            with(
                address(16000, 40000),
                json!({"speech_dbfs": -40.0, "source": "raw_mic",
                       "ambient": {"dbfs": -70.0, "blocks": 30, "age_ms": 61000, "carried": true},
                       "held": 600, "playing": 600, "addressed": 0, "dead": 0}),
            ),
            "turn",
            "level of 1.50 s: speech -40.0 dBFS, room -70.0 dBFS over 30 readings, 61000 ms old, \
             carried; of 600 readings before, 600 playing, 0 addressed, 0 dead",
        ),
        (
            "turn_command",
            json!({"word": "stop", "body": {"type": "command", "pod": "p", "room": "r", "word": "stop"}}),
            "turn",
            "command stop",
        ),
        (
            "turn_say",
            json!({"turn": "t-1", "said": 0, "what": "text", "text": "Four.",
                   "interruptible": true, "db": null}),
            "turn",
            "turn t-1 says \"Four.\", interruptible",
        ),
        (
            "turn_say",
            json!({"turn": "t-1", "said": 1, "what": "notice", "notice": "unanswered",
                   "interruptible": false, "db": -6.0}),
            "turn",
            "turn t-1 says notice unanswered",
        ),
        (
            "turn_gain",
            json!({"announcement": 3, "said": 0, "held_db": 0.0, "auto_db": 2.0, "auto": "applied",
                   "ambient_weight": 0.5, "override_db": null, "applied_db": 2.04}),
            "turn",
            "announcement 3 gain 2.0 dB, auto applied",
        ),
        (
            "turn_input",
            json!({"stream_key": null, "epoch_id": null, "at_frame": null, "now_ns": 1,
                   "input": {"kind": "voice", "turn": "t-1",
                             "voice": {"started": {"said": 0, "length_us": 1_250_000}}}}),
            "turn",
            "turn t-1: started saying 0, 1.25 s",
        ),
        (
            "turn_input",
            json!({"stream_key": null, "epoch_id": null, "at_frame": null, "now_ns": 1,
                   "input": {"kind": "voice", "announcement": 2, "voice": "played"}}),
            "turn",
            "announcement 2: played",
        ),
        (
            "turn_answered",
            json!({"turn": "t-1", "answer": "unanswered", "waited_ns": 8_000_000_000u64}),
            "turn",
            "turn t-1 answered unanswered after 8.00 s",
        ),
        (
            "turn_ended",
            json!({"turn": "t-1", "superseded_by": "t-2", "asked": 2, "played": 1}),
            "turn",
            "turn t-1 ended: asked 2, played 1, superseded by t-2",
        ),
        ("turn_cut", json!({"turn": "t-1"}), "turn", "turn t-1 cut"),
        (
            "turn_interrupted",
            json!({"turn": "t-1"}),
            "turn",
            "turn t-1 interrupted",
        ),
        (
            "turn_interruption",
            json!({"route": "kitchen", "body": {"type": "interruption", "pod": "p", "room": "r",
                   "interrupted": {"utterance": "t-1", "heard_ms": 800, "total_ms": 2000,
                                   "heard_text": null}}}),
            "turn",
            "interruption to kitchen: heard 800 of 2000 ms",
        ),
        (
            "turn_reply_dropped",
            with(
                json!({"route": "kitchen", "reason": "no_turn"}),
                reply_fields(),
            ),
            "turn",
            "reply from kitchen dropped: no_turn: \"It is four o'clock.\"",
        ),
        (
            "turn_volume_set",
            json!({"asked": {"db": -6.0, "hold_db": null, "auto": true, "k_ambient": null,
                             "ambient_ref_dbfs": null, "auto_min_db": null, "auto_max_db": null},
                   "state": {"held_db": -6.0, "auto": true, "level_source": "raw_mic",
                             "k_ambient": 0.5, "ambient_ref_dbfs": -50.0, "auto_min_db": -10.0,
                             "auto_max_db": 10.0, "min_db": -30.0, "max_db": 6.0}}),
            "turn",
            "volume set: asked auto=true db=-6.0; held -6.0 dB after",
        ),
        (
            "turn_volume_refused",
            json!({"asked": {"db": null, "hold_db": null, "auto": null, "k_ambient": null,
                             "ambient_ref_dbfs": null, "auto_min_db": 5.0, "auto_max_db": 1.0},
                   "why": "min_above_max"}),
            "turn",
            "volume refused: asked auto_max_db=1.0 auto_min_db=5.0: min_above_max",
        ),
        (
            "turn_volume_stale",
            json!({"asked": {"db": null, "hold_db": -9.0, "auto": null, "k_ambient": null,
                             "ambient_ref_dbfs": null, "auto_min_db": null, "auto_max_db": null},
                   "stamp_unix_ms": 1_765_150_865_123_i64}),
            "turn",
            "volume stale: asked hold_db=-9.0: a later message set it",
        ),
        (
            "barge_cut",
            with(
                json!({"turn": "t-1", "word": "hey_brenn", "source": 0}),
                address(0, 1),
            ),
            "turn",
            "barge: hey_brenn cut turn t-1",
        ),
        (
            "barge_spared",
            with(
                json!({"announcement": 4, "word": "stop", "source": 0, "reason": "says_word"}),
                address(0, 1),
            ),
            "turn",
            "barge: stop spared announcement 4: says_word",
        ),
        (
            "barge_cut",
            with(
                json!({"turn": "t-1", "by": "wake", "word": "hey_brenn", "source": 0}),
                address(0, 1),
            ),
            "turn",
            "barge: hey_brenn cut turn t-1",
        ),
        (
            "barge_cut",
            with(
                json!({"turn": "t-1", "by": "speech", "channel": 1, "route": "kitchen"}),
                address(0, 1),
            ),
            "turn",
            "barge: speech cut turn t-1",
        ),
        (
            "barge_spared",
            with(
                json!({"turn": "t-1", "by": "speech", "channel": 1, "route": "kitchen",
                       "reason": "nobody"}),
                address(0, 1),
            ),
            "turn",
            "barge: speech spared turn t-1: nobody",
        ),
        (
            "barge_mark_set",
            json!({"turn": "t-1", "speech": "cut"}),
            "turn",
            "barge mark: turn t-1 speech cut",
        ),
        (
            "barge_mark_refused",
            json!({"turn": "t-1", "asked": "cut", "why": "deaf"}),
            "turn",
            "barge mark refused: turn t-1 asked cut: deaf",
        ),
        (
            "brenn_reply",
            with(
                json!({"route": "kitchen", "channel": "c", "message_id": "m", "seq": 4, "dropped": 0}),
                reply_fields(),
            ),
            "brain",
            "reply on kitchen: \"It is four o'clock.\" [reply, listen]",
        ),
        (
            "brenn_announcement",
            with(
                json!({"route": "hall", "channel": "c", "message_id": "m", "seq": 4, "dropped": 0}),
                json!({"speech": "Dinner.", "answers": null, "marks": []}),
            ),
            "brain",
            "announcement on hall: \"Dinner.\"",
        ),
        (
            "brenn_utterance_sent",
            json!({"route": "kitchen", "turn": "t-1"}),
            "brain",
            "utterance of t-1 sent to kitchen",
        ),
        (
            "brenn_delivery_dropped",
            json!({"channel": "c", "message_id": "m", "seq": 1, "dropped": 0, "reason": "seen"}),
            "brain",
            "delivery on c dropped: seen",
        ),
        (
            "brenn_delivery_refused",
            with(
                json!({"route": "hall", "channel": "c", "kind": "announcement",
                       "message_id": "m", "published_unix_ms": T, "seq": 1, "dropped": 0,
                       "reason": "expired", "age_ms": 41_250, "lifetime_ms": 30_000}),
                json!({"speech": "Dinner.", "answers": null, "marks": []}),
            ),
            "brain",
            "announcement on c refused: expired, 41250 ms old, lifetime 30000 ms: \"Dinner.\"",
        ),
        (
            "brenn_missed",
            json!({"route": "hall", "channel": "c", "kind": "announcement",
                   "cause": "beyond_retained", "after_unix_ms": T, "before_unix_ms": null}),
            "brain",
            "announcement messages on c may be missing: beyond_retained",
        ),
        (
            "brenn_missed",
            json!({"route": "hall", "channel": "c", "kind": "reply", "cause": "overflow",
                   "after_unix_ms": null, "before_unix_ms": T, "lost": 5}),
            "brain",
            "5 reply messages lost on c: overflow",
        ),
        (
            "brenn_dropped_publish_failed",
            json!({"route": "kitchen", "channel": "u", "detail": "x"}),
            "brain",
            "dropped report publish FAILED for kitchen on u: x",
        ),
        (
            "brenn_missed_publish_failed",
            json!({"route": "kitchen", "channel": "u", "detail": "x"}),
            "brain",
            "missed report publish FAILED for kitchen on u: x",
        ),
        (
            "brenn_restarted_publish_failed",
            json!({"route": "kitchen", "channel": "u", "detail": "x"}),
            "brain",
            "restarted report publish FAILED for kitchen on u: x",
        ),
        (
            "brenn_restarted_published",
            json!({"route": "kitchen", "channel": "u"}),
            "brain",
            "restarted report published to kitchen on u",
        ),
        (
            "brenn_utterance_publish_failed",
            json!({"route": "kitchen", "channel": "c", "turn": "t-1", "may_have_landed": true,
                   "detail": "lost"}),
            "brain",
            "utterance publish FAILED for kitchen on c, may have landed: lost",
        ),
        (
            "brenn_wake_publish_failed",
            json!({"route": "kitchen", "channel": "w", "detail": "not attached"}),
            "brain",
            "wake publish FAILED for kitchen on w: not attached",
        ),
        (
            "brenn_interruption_publish_failed",
            json!({"route": "kitchen", "channel": "i", "detail": "x"}),
            "brain",
            "interruption publish FAILED for kitchen on i: x",
        ),
        (
            "brenn_command_publish_failed",
            json!({"word": "stop", "channel": "cmd", "may_have_landed": false, "detail": "x"}),
            "brain",
            "command publish FAILED for stop on cmd: x",
        ),
        (
            "brenn_contract_publish_failed",
            json!({"route": "kitchen", "channel": "k", "detail": "x"}),
            "brain",
            "contract publish FAILED for kitchen on k: x",
        ),
        (
            "brenn_contract_published",
            json!({"route": "kitchen", "channel": "k"}),
            "brain",
            "contract published to kitchen",
        ),
        (
            "turn_input",
            json!({"stream_key": null, "epoch_id": null, "at_frame": null, "now_ns": 1,
                   "input": {"kind": "published", "purpose": {"purpose": "command", "word": "stop"},
                             "outcome": {"result": "accepted"}}}),
            "brain",
            "command published stop",
        ),
        (
            "turn_input",
            json!({"stream_key": null, "epoch_id": null, "at_frame": null, "now_ns": 1,
                   "input": {"kind": "published", "purpose": {"purpose": "wake", "route": "kitchen"},
                             "outcome": {"result": "accepted"}}}),
            "brain",
            "wake published to kitchen",
        ),
        (
            "brenn_attached",
            json!({"session": "s1", "protocol": 1, "max_body_bytes": 65536, "alert_granted": true}),
            "bus",
            "attached, session s1, alerts granted",
        ),
        (
            "brenn_detached",
            json!({"detail": "reset"}),
            "bus",
            "detached: reset",
        ),
        (
            "brenn_ended",
            json!({"cause": "credential_rejected", "status": 401}),
            "bus",
            "ENDED for good: credential_rejected, status 401",
        ),
        (
            "brenn_ended",
            json!({"cause": "futile", "attachments": 5}),
            "bus",
            "ENDED for good: futile, 5 attachments",
        ),
        (
            "brenn_subscribed",
            json!({"route": "kitchen", "channel": "replies", "replay_count": 2, "gap": "epoch_changed"}),
            "bus",
            "kitchen listening on replies, 2 replayed, gap epoch_changed",
        ),
        (
            "brenn_channel_unavailable",
            json!({"route": "kitchen", "channel": "replies", "retry_in_ms": 5000, "detail": "held"}),
            "bus",
            "kitchen: replies unavailable, retry in 5000 ms: held",
        ),
        (
            "brenn_unknown_channel",
            json!({"channel": "zz", "retry_in_ms": null}),
            "bus",
            "zz: unknown channel",
        ),
        (
            "speech_synthesised",
            json!({"text": "Four.", "url": "u", "model": "m", "voice": "v", "rate_hz": 24000,
                   "channels": 1, "frames": 36000, "elapsed_us": 412_345, "gain_db": -3.0,
                   "clipped_samples": 7, "mono_us": 1, "wall_us": 2}),
            "speech",
            "made \"Four.\", 1.50 s, in 412 ms, gain -3.0 dB, 7 samples clipped",
        ),
        (
            "speech_not_synthesised",
            json!({"text": "Four.", "url": "u", "model": "m", "voice": "v", "kind": "refused",
                   "detail": "500", "elapsed_us": 1, "mono_us": 1, "wall_us": 2}),
            "speech",
            "NOT made \"Four.\": refused: 500",
        ),
        (
            "playback_started",
            json!({"play": 1, "source": "speech", "text": "Four.", "device": "hw:1",
                   "granted": granted(), "frames": 72000, "at_frame": 0, "mono_us": 1, "wall_us": 2}),
            "play",
            "play 1 started: \"Four.\", 1.50 s",
        ),
        (
            "playback_underrun",
            json!({"play": 1, "frames_taken": 100, "underruns": 2, "at_frame": 0,
                   "mono_us": 1, "wall_us": 2}),
            "play",
            "play 1 underran, 2 so far",
        ),
        (
            "playback_ended",
            json!({"play": 1, "reason": "played", "frames": 96000, "underruns": 0, "at_frame": 0,
                   "mono_us": 1, "wall_us": 2}),
            "play",
            "play 1 ended played, 2.00 s, 0 underruns",
        ),
        (
            "playback_evicted",
            json!({"play": 2, "source": "file", "path": "a.wav", "file_channels": 1,
                   "reason": "cut", "frames": 0, "at_frame": 0, "mono_us": 1, "wall_us": 2}),
            "play",
            "play 2 evicted unplayed: cut",
        ),
        (
            "playback_rejected",
            json!({"source": "file", "path": "a.wav", "file_channels": 1, "reason": "queue_full",
                   "at_frame": 0, "mono_us": 1, "wall_us": 2}),
            "play",
            "file a.wav rejected: queue_full",
        ),
        (
            "playback_dropped",
            json!({"source": "speech", "text": "Hi.", "reason": "cut", "at_frame": 0,
                   "mono_us": 1, "wall_us": 2}),
            "play",
            "\"Hi.\" dropped unoffered: cut",
        ),
        (
            "playback_cut_refused",
            json!({"reason": "not_interruptible", "at_frame": 0, "mono_us": 1, "wall_us": 2}),
            "play",
            "cut refused: not_interruptible",
        ),
        (
            "playback_failed",
            json!({"reason": "stream_died", "detail": "EIO", "play": 1, "frames": 10,
                   "at_frame": 0, "mono_us": 1, "wall_us": 2}),
            "play",
            "playback FAILED: stream_died: EIO",
        ),
        (
            "announcement_taken",
            with(json!({"announcement": 1, "route": "hall"}), reply_fields()),
            "announce",
            "announcement 1 taken from hall: \"It is four o'clock.\"",
        ),
        (
            "announcement_dropped",
            with(
                json!({"route": "hall", "message_id": "m", "reason": "backlogged"}),
                reply_fields(),
            ),
            "announce",
            "announcement from hall dropped: backlogged: \"It is four o'clock.\"",
        ),
        (
            "announcement_expired",
            with(
                json!({"announcement": 2, "route": "hall", "message_id": "m"}),
                reply_fields(),
            ),
            "announce",
            "announcement 2 from hall expired unsaid: \"It is four o'clock.\"",
        ),
        (
            "announcement_began",
            json!({"announcement": 1}),
            "announce",
            "announcement 1 began",
        ),
        (
            "announcement_say",
            json!({"announcement": 1, "text": "Dinner.", "db": null}),
            "announce",
            "announcement 1 says \"Dinner.\"",
        ),
        (
            "announcement_level",
            json!({"announcement": 1, "source": "raw_mic",
                   "ambient": {"dbfs": -48.5, "blocks": 64, "age_ms": 1200, "carried": false},
                   "held": 90, "playing": 20, "addressed": 6, "dead": 0}),
            "announce",
            "level for announcement 1: room -48.5 dBFS over 64 readings, 1200 ms old; \
             of 90 readings, 20 playing, 6 addressed, 0 dead",
        ),
        (
            "announcement_level",
            json!({"announcement": 2, "source": "raw_mic", "ambient": null,
                   "held": 3, "playing": 0, "addressed": 0, "dead": 3}),
            "announce",
            "level for announcement 2: room never heard; of 3 readings, 0 playing, \
             0 addressed, 3 dead",
        ),
        (
            "announcement_level",
            json!({"announcement": 3, "source": "raw_mic",
                   "ambient": {"dbfs": -70.0, "blocks": 30, "age_ms": 61000, "carried": true},
                   "held": 0, "playing": 0, "addressed": 0, "dead": 0}),
            "announce",
            "level for announcement 3: room -70.0 dBFS over 30 readings, 61000 ms old, \
             carried; of 0 readings, 0 playing, 0 addressed, 0 dead",
        ),
        (
            "announcement_cut",
            json!({"announcement": 1}),
            "announce",
            "announcement 1 cut",
        ),
        (
            "announcement_interrupted",
            json!({"announcement": 1, "by": "wake"}),
            "announce",
            "announcement 1 interrupted by wake",
        ),
        (
            "announcement_ended",
            json!({"announcement": 1, "how": "cut"}),
            "announce",
            "announcement 1 ended cut",
        ),
        (
            "announcement_listen",
            json!({"announcement": 1, "route": "hall", "stream_key": 2, "channel": 3,
                   "direction": {"kind": "fixed_beam", "angle_rad": 0.5}, "after": null}),
            "announce",
            "announcement 1 listens for hall on channel 3",
        ),
        (
            "announcement_forgone",
            json!({"announcement": 1, "why": "nowhere"}),
            "announce",
            "announcement 1 does not listen: nowhere",
        ),
        (
            "turn_record_started",
            json!({"record_id": RID, "stream_key": 1, "clock_id": 1, "nominal_rate_hz": 16000,
                   "epoch_id": "0123456789abcdef", "epoch_first_seen_wall_us": 1,
                   "host_boot_id": "b", "now_clock": "CLOCK_MONOTONIC", "now_origin_mono_us": 1,
                   "turn_tag": "t", "earlier_epochs": 0, "detail": "everything"}),
            "record",
            "record 00112233445566778899aabbccddeeff started, epoch 0123456789abcdef, detail everything, 16000 Hz",
        ),
        (
            "turn_pipeline_started",
            json!({"stream_key": 1, "nominal_rate_hz": 16000, "pod": "pod1", "room": "kitchen",
                   "words": [{"name": "hey_brenn", "threshold": 0.5, "meaning": "address",
                              "route": "kitchen", "channel": null, "level_floor_db": null,
                              "phrase": "hey brenn"},
                             {"name": "stop", "threshold": 0.5, "meaning": "command",
                              "route": null, "channel": null, "level_floor_db": null,
                              "phrase": "stop"}],
                   "routes": [{"name": "kitchen", "utterances": "u", "replies": "r"}],
                   "own_playback": "mute", "volume_db": 0.0}),
            "record",
            "pipeline for pod pod1 in kitchen: words hey_brenn (address), stop (command); routes kitchen; own playback mute",
        ),
        (
            "turn_record_pruned",
            json!({"file": "a.turn.jsonl", "bytes": 4096}),
            "record",
            "turn record file a.turn.jsonl deleted, 4096 bytes",
        ),
        (
            "capture_pruned",
            json!({"record_id": RID, "file": "a.flog", "bytes": 10, "mono_us": 1, "wall_us": 2}),
            "record",
            "recording file a.flog deleted, 10 bytes",
        ),
        (
            "turn_checkpoint_written",
            json!({"file": "c.state", "bytes": 512}),
            "record",
            "checkpoint c.state written, 512 bytes",
        ),
        (
            "turn_checkpoint_pruned",
            json!({"file": "b.state", "bytes": 500}),
            "record",
            "checkpoint b.state deleted, 500 bytes",
        ),
        (
            "turn_checkpoint_failed",
            json!({"file": "d.state", "detail": "too large"}),
            "record",
            "checkpoint d.state FAILED: too large",
        ),
        (
            "alert_handed_off",
            json!({"kind": "transcriber", "severity": "warning", "title": "No transcripts",
                   "body": "b", "earlier": 2, "delivery": "unconfirmed"}),
            "alert",
            "warning transcriber alert \"No transcripts\" (2 earlier) handed off",
        ),
        (
            "alert_not_handed_off",
            json!({"kind": "bus", "severity": "critical", "title": "Bus gone", "body": "b",
                   "earlier": 0, "reason": "timed_out", "detail": "5 s", "may_still_page": true}),
            "alert",
            "critical bus alert \"Bus gone\" NOT handed off: timed_out: 5 s, may still page",
        ),
        (
            "alert_not_raised",
            json!({"kind": "front_end", "severity": "warning", "title": "the front end dropped audio",
                   "body": "b", "earlier": 4, "reason": "once_per_run"}),
            "alert",
            "warning front_end alert \"the front end dropped audio\" (4 earlier) not raised: once_per_run",
        ),
        (
            "assistant_stopping",
            json!({"reason": "bus_ended"}),
            "stop",
            "stopping: bus_ended",
        ),
        (
            "assistant_stopping",
            json!({"reason": "thread_panicked"}),
            "stop",
            "stopping: thread_panicked",
        ),
        (
            "assistant_not_started",
            json!({"reason": "bus", "detail": "attaching to ws://x: refused", "status": 1}),
            "stop",
            "NOT STARTED: bus: attaching to ws://x: refused, exit status 1",
        ),
        (
            "assistant_panicked",
            json!({"thread": "capture", "location": "src/run.rs:3:5", "message": "boom"}),
            "stop",
            "thread \"capture\" PANICKED at src/run.rs:3:5: boom",
        ),
        (
            "assistant_panicked",
            json!({"thread": null, "location": null, "message": null}),
            "stop",
            "thread (unnamed) PANICKED at an unknown place: (the message is not text)",
        ),
    ];
    let mut view = at_16k();
    for (event, fields, family, text) in cases {
        let (got_family, got_text, notes) = told(&mut view, &ev(event, fields));
        assert_eq!(
            (got_family.as_str(), got_text.as_str()),
            (family, text),
            "{event}"
        );
        assert!(
            notes.iter().all(|n| !n.contains("as expected")),
            "{event}: {notes:?}"
        );
    }
    assert_eq!(view.state(Item::View), State::Ok);
}

#[test]
fn lengths_are_in_frames_until_a_rate_is_seen() {
    let gap = ev(
        "capture_gap",
        json!({"record_id": RID, "cause": "overrun", "at_frame": 0, "frames": 8000,
               "detail": "x", "mono_us": 1, "wall_us": 2}),
    );
    let mut view = View::new();
    assert_eq!(told(&mut view, &gap).1, "gap: overrun at frame 0, 8000 fr");
    let started = ev(
        "turn_pipeline_started",
        json!({"nominal_rate_hz": 8000, "pod": "p", "room": "r", "words": [], "routes": [],
               "own_playback": "wake"}),
    );
    told(&mut view, &started);
    assert_eq!(told(&mut view, &gap).1, "gap: overrun at frame 0, 1.00 s");
    // The first rate named holds: a later line naming another does not move it.
    let mut out = String::new();
    view.line(
        &ev(
            "turn_record_started",
            json!({"record_id": RID, "nominal_rate_hz": 16000, "epoch_id": "e", "detail": "decisions"}),
        ),
        Shown::HealthOnly,
        &mut out,
    );
    assert_eq!(told(&mut view, &gap).1, "gap: overrun at frame 0, 1.00 s");
}

#[test]
fn a_play_is_measured_at_its_device_rate() {
    let ended = ev(
        "playback_ended",
        json!({"play": 1, "reason": "cut", "frames": 24000, "underruns": 1, "at_frame": 0,
               "mono_us": 1, "wall_us": 2}),
    );
    // Before any play started, frames: the capture's rate is not the device's.
    let mut view = at_16k();
    assert_eq!(
        told(&mut view, &ended).1,
        "play 1 ended cut, 24000 fr, 1 underruns"
    );
    let started = ev(
        "playback_started",
        json!({"play": 1, "source": "file", "path": "a.wav", "file_channels": 1,
               "device": "hw:1", "granted": granted(), "frames": 48000, "at_frame": 0,
               "mono_us": 1, "wall_us": 2}),
    );
    assert_eq!(
        told(&mut view, &started).1,
        "play 1 started: file a.wav, 1.00 s"
    );
    assert_eq!(
        told(&mut view, &ended).1,
        "play 1 ended cut, 0.50 s, 1 underruns"
    );
}

#[test]
fn a_told_line_its_sentence_cannot_read_is_plain_flagged_and_moves_nothing() {
    let mut view = at_16k();
    // `granted.rate_hz` is read by the health; `source` only by the sentence.
    let started = ev(
        "playback_started",
        json!({"play": 1, "text": "Hi.", "granted": granted(),
               "frames": 48000, "at_frame": 0, "mono_us": 1, "wall_us": 2}),
    );
    let (family, text, notes) = told(&mut view, &started);
    assert_eq!(family, "play");
    assert!(text.starts_with("playback_started "), "{text}");
    assert!(text.contains("text=\"Hi.\""), "{text}");
    assert_eq!(notes, ["playback_started: no source as expected"]);
    assert_eq!(view.state(Item::Playback), State::Unseen);
    assert_eq!(view.state(Item::View), State::Trouble);
    let mut block = String::new();
    view.health(&mut block);
    assert!(block.contains("could not read 1"), "{block}");
}

#[test]
fn a_sentence_text_with_control_characters_is_escaped() {
    let mut view = at_16k();
    let reply = ev(
        "brenn_reply",
        json!({"route": "r", "channel": "c", "message_id": "m", "seq": 1, "dropped": 0,
               "speech": "up\u{1b}[2Aagain", "answers": null, "marks": []}),
    );
    assert_eq!(
        told(&mut view, &reply).1,
        "reply on r: \"up\\u001b[2Aagain\""
    );
}

#[test]
fn turn_input_kinds_not_told_stay_quiet_or_plain() {
    let mut view = at_16k();
    let mut out = String::new();
    let failed_publish = ev(
        "turn_input",
        json!({"stream_key": null, "epoch_id": null, "at_frame": null, "now_ns": 1,
               "input": {"kind": "published", "purpose": {"purpose": "wake", "route": "k"},
                         "outcome": {"result": "failed", "failure": {"failure": "timed_out"}}}}),
    );
    view.line(&failed_publish, Shown::Yes, &mut out);
    assert_eq!(out, "");
    let new_kind = ev(
        "turn_input",
        json!({"now_ns": 1, "input": {"kind": "sensor", "x": 1}}),
    );
    let (family, text, _) = told(&mut view, &new_kind);
    assert_eq!(family, "turn");
    assert!(text.starts_with("turn_input "), "{text}");
}
