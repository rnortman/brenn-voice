//! What each event name is: its family, its class, and what it moves in the
//! health.

use serde_json::Value;

use crate::health::{Channel, Health};
use crate::read::{Ev, Miss, elem, opt_elem};

/// The family a shown line is written under, padded to [`FAMILY_WIDTH`].
pub(crate) const FAMILY_WIDTH: usize = 8;

/// What a line's rule makes of it.
pub(crate) enum Outcome {
    /// Shown under its family: told where it has a sentence, else plain.
    Shown,
    /// Read into the health and not shown.
    Quiet,
}

// TODO(quality-event-name-knowledge-split-across-five-tables): a name's
// family, class and the item it marks seen are kept in `QUIET`,
// `turn_but_not_turns`, `family` and `apply`'s prefix tests, and `turn_input`
// is dispatched by kind in `family`, `turn_input` and `told::turn_input`.

/// The names read into the health and never shown.
const QUIET: [&str; 26] = [
    "front_end_observation",
    "front_end_reference",
    "wake_score",
    "speech_probability",
    "capture_level",
    "capture_rolled",
    "turn_checkpoint",
    "turn_horizon",
    "turn_segment",
    "turn_listen",
    "turn_nudge",
    "turn_reply_over",
    "turn_unplaced",
    "turn_utterance_unread",
    "speech_onset",
    "listen_held",
    "utterance_withdrawn",
    "utterance_settled",
    "wake_reset",
    "subscribe_asked",
    "publish_asked",
    "cut_asked",
    "transcript_ask",
    "transcript_ready",
    "transcript_unanswered",
    "transcribe_forgo_asked",
];

/// The names of the record's and the process's own lines whose names start
/// `turn_` and that are not the turns' lines.
fn turn_but_not_turns(name: &str) -> bool {
    matches!(
        name,
        "turn_record_started"
            | "turn_pipeline_started"
            | "turn_record_pruned"
            | "turn_checkpoint"
            | "turn_checkpoint_written"
            | "turn_checkpoint_pruned"
            | "turn_checkpoint_failed"
            | "turn_input"
    )
}

/// The family of an event line; empty for a name no family claims.
pub(crate) fn family(ev: &Ev) -> &'static str {
    let name = ev.name.as_str();
    if name == "turn_input" {
        return match ev.get("input.kind").and_then(|v| v.as_str()) {
            Some("transcript") => "listen",
            Some("published") => "brain",
            _ => "turn",
        };
    }
    if matches!(
        name,
        "turn_record_started"
            | "turn_pipeline_started"
            | "turn_record_pruned"
            | "capture_pruned"
            | "turn_checkpoint"
    ) || name.starts_with("turn_checkpoint_")
    {
        return "record";
    }
    if matches!(
        name,
        "brenn_attached"
            | "brenn_detached"
            | "brenn_ended"
            | "brenn_subscribed"
            | "brenn_channel_unavailable"
            | "brenn_unknown_channel"
    ) {
        return "bus";
    }
    let by_prefix: [(&str, &'static str); 21] = [
        ("capture_", "capture"),
        ("front_end_", "capture"),
        ("routing_", "card"),
        ("playback_mixer_set", "card"),
        ("wake_", "wake"),
        ("speech_clipped", "wake"),
        ("listen_", "listen"),
        ("utterance", "listen"),
        ("transcri", "listen"),
        ("speech_onset", "listen"),
        ("speech_probability", "listen"),
        ("turn_", "turn"),
        ("barge_", "turn"),
        ("cut_asked", "turn"),
        ("brenn_", "brain"),
        ("subscribe_asked", "brain"),
        ("publish_asked", "brain"),
        ("speech_", "speech"),
        ("playback_", "play"),
        ("announcement_", "announce"),
        ("alert_", "alert"),
    ];
    if name.starts_with("assistant_") {
        return "stop";
    }
    by_prefix
        .iter()
        .find(|(prefix, _)| name.starts_with(prefix))
        .map_or("", |(_, family)| family)
}

/// Whether a line of this name is read into the health and never shown,
/// whatever its fields.
pub(crate) fn is_quiet(name: &str) -> bool {
    QUIET.contains(&name)
}

/// Reads one line into the health. A field the rule reads that is absent
/// or of another type is a [`Miss`], and the health is then left as it
/// was: every rule reads all its fields before it changes anything. A
/// start-over's text is pushed to `said`.
pub(crate) fn apply(h: &mut Health, ev: &Ev, said: &mut Vec<String>) -> Result<Outcome, Miss> {
    let outcome = rule(h, ev, said)?;
    let name = ev.name.as_str();
    if name.starts_with("wake_") {
        h.wakes.seen = true;
    }
    if name.starts_with("playback_") {
        h.playback.seen = true;
    }
    if name.starts_with("announcement_") {
        h.announcements.seen = true;
    }
    if name.starts_with("turn_") && !turn_but_not_turns(name) {
        h.turns.seen = true;
    }
    Ok(outcome)
}

/// The line's own rule: its fields read first, then the health moved.
fn rule(h: &mut Health, ev: &Ev, said: &mut Vec<String>) -> Result<Outcome, Miss> {
    let name = ev.name.as_str();
    match name {
        "turn_record_started" => {
            let id = ev.str("record_id")?;
            let rate = ev.u64("nominal_rate_hz")?;
            said.extend(h.adopt(id));
            h.rate_hz.get_or_insert(rate);
            h.run.seen = true;
        }
        "turn_pipeline_started" => {
            let pod = ev.str("pod")?.to_owned();
            let room = ev.str("room")?.to_owned();
            let rate = ev.u64("nominal_rate_hz")?;
            h.rate_hz.get_or_insert(rate);
            h.run.seen = true;
            h.run.pod = Some(pod);
            h.run.room = Some(room);
        }
        "capture_started" => {
            let id = ev.opt_str("record_id")?;
            let rate = ev.u64("granted.rate_hz")?;
            said.extend(match id {
                Some(id) => h.adopt(id),
                None => h.capture_without_id(),
            });
            h.rate_hz.get_or_insert(rate);
            h.capture_started = true;
            h.run.seen = true;
            h.capture.seen = true;
        }
        "capture_level" => {
            let frames = ev.u64("frames")?;
            let mut levels = Vec::new();
            for channel in ev.array("channels")? {
                let role = elem(channel, "role", "channels.role", Value::as_str)?;
                let rms = opt_elem(channel, "rms_dbfs", "channels.rms_dbfs", Value::as_f64)?;
                levels.push((role.to_owned(), rms));
            }
            h.capture.seen = true;
            h.capture.frames = Some(frames);
            h.capture.level_ts = Some(ev.ts_ms);
            h.capture.levels = levels;
            return Ok(Outcome::Quiet);
        }
        "capture_gap" => {
            let cause = ev.str("cause")?.to_owned();
            h.capture.seen = true;
            h.capture.gaps += 1;
            h.capture.last_gap_cause = Some(cause);
        }
        "capture_late" => {
            h.capture.seen = true;
            h.capture.late += 1;
        }
        "capture_stopped" => {
            let frames = ev.u64("frames")?;
            h.capture.seen = true;
            h.capture.stopped = true;
            h.capture.frames = Some(frames);
            h.stop.seen = true;
            if !h.stop.trouble {
                h.stop.reason = Some("capture stopped".to_owned());
            }
        }
        "capture_failed" => {
            let reason = ev.str("reason")?;
            h.capture.seen = true;
            h.capture.failed = true;
            stop_in_trouble(h, format!("capture failed: {reason}"));
        }
        "front_end_discontinuity" => h.capture.discontinuities += 1,
        "front_end_failed" => {
            h.capture.seen = true;
            h.capture.failed = true;
        }
        "front_end_dropped" => {
            let queue_full = ev.u64("blocks_queue_full")?;
            let catching_up = ev.u64("blocks_catching_up")?;
            h.capture.seen = true;
            h.capture.blocks_dropped_queue_full += queue_full;
            h.capture.blocks_dropped_catching_up += catching_up;
        }
        "front_end_stopped" => {
            let end = ev.str("end")?;
            let queue_full = ev.u64("blocks_dropped_queue_full")?;
            let catching_up = ev.u64("blocks_dropped_catching_up")?;
            h.capture.seen = true;
            h.capture.blocks_dropped_queue_full = queue_full;
            h.capture.blocks_dropped_catching_up = catching_up;
            if end != "stopped" {
                h.capture.failed = true;
            }
        }
        "brenn_attached" => {
            let granted = ev.bool("alert_granted")?;
            h.bus.seen = true;
            h.bus.attached = true;
            h.bus.since_ts = ev.ts_ms;
            h.bus.alert_granted = Some(granted);
        }
        "brenn_detached" => {
            h.bus.seen = true;
            h.bus.attached = false;
            h.bus.since_ts = ev.ts_ms;
            h.bus.losses += 1;
        }
        "brenn_ended" => {
            let cause = ev.str("cause")?.to_owned();
            h.bus.seen = true;
            h.bus.attached = false;
            h.bus.since_ts = ev.ts_ms;
            h.bus.ended = Some(cause);
        }
        "brenn_subscribed" | "brenn_channel_unavailable" | "brenn_unknown_channel" => {
            let channel = ev.str("channel")?.to_owned();
            let state = match name {
                "brenn_subscribed" => Channel::Listening,
                "brenn_channel_unavailable" => Channel::Unavailable,
                _ => Channel::Unknown,
            };
            h.channels.insert(channel, state);
        }
        "wake_claim" => h.wakes.claims += 1,
        "wake_request" => h.wakes.requests += 1,
        "wake_grant" => h.wakes.grants += 1,
        "wake_refusal" => h.wakes.refusals += 1,
        "wake_dropped" => {
            let reason = ev.str("reason")?;
            h.wakes.drops.add(reason);
        }
        "transcribe_asked" => {
            h.transcription.seen = true;
            h.transcription.asked += 1;
        }
        "transcript_forgone" => {
            h.transcription.seen = true;
            h.transcription.forgone += 1;
        }
        "transcript_gate" => {
            let verdict = ev.str("verdict")?;
            if verdict == "decline" {
                let reason = ev.str("reason")?;
                h.transcription.declined.add(reason);
            }
            h.transcription.seen = true;
        }
        "turn_input" => return turn_input(h, ev),
        "turn_started" => {
            let turn = ev.str("turn")?.to_owned();
            h.turns.started += 1;
            h.turns.open = Some(turn);
        }
        "turn_answered" => {
            let answer = ev.str("answer")?;
            h.turns.answered.add(answer);
        }
        "turn_ended" => {
            let turn = ev.str("turn")?;
            if h.turns.open.as_deref() == Some(turn) {
                h.turns.open = None;
            }
        }
        "turn_reply_dropped" => h.turns.replies_dropped += 1,
        "turn_command" => {
            h.brain.seen = true;
            h.brain.commands += 1;
        }
        "brenn_utterance_sent" => {
            h.brain.seen = true;
            h.brain.sent += 1;
            h.brain.last_utterance_failed = false;
        }
        "brenn_utterance_publish_failed" => {
            h.brain.seen = true;
            h.brain.failed.add("utterance");
            h.brain.last_utterance_failed = true;
        }
        "brenn_wake_publish_failed"
        | "brenn_interruption_publish_failed"
        | "brenn_command_publish_failed"
        | "brenn_contract_publish_failed"
        | "brenn_dropped_publish_failed"
        | "brenn_missed_publish_failed"
        | "brenn_restarted_publish_failed" => {
            let kind = name
                .trim_start_matches("brenn_")
                .trim_end_matches("_publish_failed");
            h.brain.seen = true;
            h.brain.failed.add(kind);
        }
        "brenn_reply" => {
            h.brain.seen = true;
            h.brain.replies += 1;
        }
        "brenn_announcement" => {
            h.brain.seen = true;
            h.brain.announcements += 1;
        }
        "brenn_delivery_dropped" | "brenn_delivery_refused" => {
            let reason = ev.str("reason")?;
            h.brain.seen = true;
            h.brain.dropped.add(reason);
        }
        "brenn_contract_published" | "brenn_restarted_published" => h.brain.seen = true,
        "speech_synthesised" => {
            let clipped = ev.u64("clipped_samples")?;
            h.synthesis.seen = true;
            h.synthesis.made += 1;
            h.synthesis.clipped += clipped;
            h.synthesis.last_failed = false;
        }
        "speech_not_synthesised" => {
            let kind = ev.str("kind")?;
            h.synthesis.seen = true;
            h.synthesis.failed.add(kind);
            h.synthesis.last_failed = true;
        }
        "playback_started" => {
            let rate = ev.u64("granted.rate_hz")?;
            h.playback.started += 1;
            h.play_rate_hz = Some(rate);
        }
        "playback_ended" => {
            let reason = ev.str("reason")?;
            h.playback.ended.add(reason);
        }
        "playback_underrun" => h.playback.underruns += 1,
        "playback_rejected" => h.playback.rejected += 1,
        "playback_evicted" => h.playback.evicted += 1,
        "playback_failed" => {
            let reason = ev.str("reason")?.to_owned();
            h.playback.failed = Some(reason);
        }
        "announcement_taken" => h.announcements.taken += 1,
        "announcement_dropped" => h.announcements.dropped += 1,
        "announcement_ended" => {
            let how = ev.str("how")?;
            h.announcements.ended.add(how);
        }
        "turn_record_pruned" => {
            h.record.seen = true;
            h.record.turn_pruned += 1;
        }
        "capture_pruned" => {
            h.record.seen = true;
            h.record.capture_pruned += 1;
        }
        "capture_rolled" => {
            h.record.seen = true;
            return Ok(Outcome::Quiet);
        }
        "turn_checkpoint" => {
            h.record.in_record += 1;
            return Ok(Outcome::Quiet);
        }
        "turn_checkpoint_written" => {
            let file = ev.str("file")?.to_owned();
            h.record.seen = true;
            h.record.written += 1;
            h.record.last_file = Some(file);
            h.record.last_failed = false;
        }
        "turn_checkpoint_pruned" => {
            h.record.seen = true;
            h.record.checkpoints_pruned += 1;
        }
        "turn_checkpoint_failed" => {
            h.record.seen = true;
            h.record.failed += 1;
            h.record.last_failed = true;
        }
        "alert_handed_off" | "alert_not_handed_off" => {
            let severity = ev.str("severity")?.to_owned();
            let title = ev.str("title")?.to_owned();
            let failed = name == "alert_not_handed_off";
            h.alerts.seen = true;
            if failed {
                h.alerts.not_handed += 1;
            } else {
                h.alerts.handed += 1;
            }
            h.alerts.last = Some((severity, title));
            h.alerts.last_failed = failed;
        }
        "alert_not_raised" => {
            h.alerts.seen = true;
            h.alerts.not_raised += 1;
        }
        "assistant_stopping" => {
            let reason = ev.str("reason")?;
            stop_in_trouble(h, format!("stopping: {reason}"));
        }
        "routing_restore_failed" => {
            stop_in_trouble(h, "routing not restored".to_owned());
        }
        "assistant_not_started" => {
            let reason = ev.str("reason")?;
            let status = ev.u64("status")?;
            if status == 0 {
                h.stop.seen = true;
                if !h.stop.trouble {
                    h.stop.reason = Some(format!("not started: {reason}"));
                }
            } else {
                stop_in_trouble(h, format!("not started: {reason}"));
            }
        }
        "assistant_panicked" => {
            let thread = ev.opt_str("thread")?.unwrap_or("an unnamed thread");
            stop_in_trouble(h, format!("panicked: {thread}"));
        }
        _ => {}
    }
    Ok(if is_quiet(name) {
        Outcome::Quiet
    } else {
        Outcome::Shown
    })
}

fn stop_in_trouble(h: &mut Health, reason: String) {
    h.stop.seen = true;
    h.stop.trouble = true;
    h.stop.reason = Some(reason);
}

/// `turn_input`, by its input's kind.
fn turn_input(h: &mut Health, ev: &Ev) -> Result<Outcome, Miss> {
    match ev.str("input.kind")? {
        "transcript" => {
            match ev.str("input.heard.result")? {
                "heard" => {
                    h.transcription.heard += 1;
                    h.transcription.last_failed = false;
                }
                "failed" => {
                    let kind = ev.str("input.heard.failure_kind")?;
                    h.transcription.failed.add(kind);
                    h.transcription.last_failed = true;
                }
                _ => return Err(Miss("input.heard.result".to_owned())),
            }
            h.transcription.seen = true;
            Ok(Outcome::Shown)
        }
        "voice" => {
            h.turns.seen = true;
            Ok(Outcome::Shown)
        }
        "published" => {
            let purpose = ev.str("input.purpose.purpose")?;
            let result = ev.str("input.outcome.result")?;
            if result == "accepted" && matches!(purpose, "wake" | "interruption" | "command") {
                h.brain.seen = true;
                Ok(Outcome::Shown)
            } else {
                Ok(Outcome::Quiet)
            }
        }
        "time" | "bus_event" | "bus_ended" | "subscribed" => Ok(Outcome::Quiet),
        _ => Ok(Outcome::Shown),
    }
}
