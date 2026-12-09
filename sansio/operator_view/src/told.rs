//! The told lines: a sentence for each, from named fields.

use serde_json::Value;

use crate::health::Health;
use crate::read::{Ev, Miss, elem, opt_elem};

/// The sentence of a told line, or `None` where the name has no sentence
/// and is shown plain. A field the sentence reads that is absent or of
/// another type is a [`Miss`]. `h` is the health after the line was read
/// into it, for the rates lengths are shown at.
pub(crate) fn sentence(ev: &Ev, h: &Health) -> Result<Option<String>, Miss> {
    let rate = h.rate_hz;
    let said = match ev.name.as_str() {
        "playback_mixer_set" => mixer_set(ev)?,
        "routing_read" => routing_read(ev)?,
        "routing_written" => written("routing written", ev)?,
        "routing_restored" => written("routing put back", ev)?,
        "routing_refused" => format!(
            "routing refused: {}: {}",
            ev.str("reason")?,
            ev.str("detail")?
        ),
        "routing_restore_failed" => format!("routing NOT put back: {}", ev.str("detail")?),
        "capture_started" => capture_started(ev)?,
        "capture_gap" => format!(
            "gap: {} at frame {}, {}",
            ev.str("cause")?,
            ev.u64("at_frame")?,
            opt_len(ev.opt_u64("frames")?, rate)
        ),
        "capture_late" => format!(
            "late: {} behind at frame {}",
            len(ev.u64("backlog_frames")?, rate),
            ev.u64("at_frame")?
        ),
        "capture_stopped" => format!(
            "capture stopped: {} delivered, {} gaps",
            len(ev.u64("frames")?, rate),
            ev.u64("gaps")?
        ),
        "capture_failed" => format!(
            "capture FAILED: {}: {}",
            ev.str("reason")?,
            ev.str("detail")?
        ),
        "front_end_discontinuity" => format!(
            "front end discontinuity: {} at frame {}, {}",
            ev.str("cause")?,
            ev.u64("at_frame")?,
            opt_len(ev.opt_u64("frames")?, rate)
        ),
        "front_end_failed" => format!(
            "front end FAILED at frame {}: {}",
            ev.u64("at_frame")?,
            ev.str("detail")?
        ),
        "front_end_dropped" => format!(
            "front end DROPPED {} between frames {} and {}: {} blocks with the queue full, {} \
             catching up",
            len(ev.u64("frames")?, rate),
            ev.u64("since_frame")?,
            ev.u64("at_frame")?,
            ev.u64("blocks_queue_full")?,
            ev.u64("blocks_catching_up")?
        ),
        "front_end_stopped" => front_end_stopped(ev)?,
        "wake_claim" => format!("claim {}", word_on(ev)?),
        "wake_crossing" => format!("single-mic crossing {}", word_on(ev)?),
        "wake_request" => format!(
            "request {} {}, {} claims",
            word_on(ev)?,
            meaning(ev)?,
            ev.u64("claims")?
        ),
        "wake_dropped" => wake_dropped(ev)?,
        "wake_grant" => format!("granted {} {}", ev.str("word")?, meaning(ev)?),
        "wake_refusal" => format!(
            "refused {} {}: {}",
            ev.str("word")?,
            meaning(ev)?,
            ev.str("reason")?
        ),
        "wake_clipped" => clipped("wake input", ev)?,
        "speech_clipped" => clipped("listening", ev)?,
        "listen_opened" => {
            let restored = ev.opt_u64("restored_start_frame")?.is_some();
            format!(
                "listening on channel {} for {}, opened by {}{}",
                ev.u64("channel")?,
                ev.str("route")?,
                ev.str("opening")?,
                if restored {
                    ", restored where it was"
                } else {
                    ""
                }
            )
        }
        "listen_closed" => format!("listening closed: {}", ev.str("reason")?),
        "listen_unopened" => "no listening window opened".to_owned(),
        "utterance" => {
            let over = match ev.opt_bool("over_playback")? {
                Some(true) => ", over playback",
                Some(false) => "",
                None => ", over playback unknown",
            };
            format!(
                "utterance {}, ended {}{over}",
                span_len(ev, rate)?,
                ev.str("end")?
            )
        }
        "transcribe_asked" => format!("transcription asked of {}", span_len(ev, rate)?),
        "transcript_forgone" => "transcription forgone: speech resumed".to_owned(),
        "transcript_stale" => "transcript of a forgone request dropped".to_owned(),
        "transcript_in_hand" => "transcript in hand: held until the utterance ends".to_owned(),
        "transcript_dropped" => "transcript dropped: speech resumed".to_owned(),
        "turn_input" => return turn_input(ev),
        "transcript_gate" => transcript_gate(ev)?,
        "turn_started" => format!(
            "turn {} started for {} by {}, utterance {}",
            ev.str("turn")?,
            ev.str("turn_route")?,
            ev.str("provenance")?,
            span_len(ev, rate)?
        ),
        "turn_dispatch" => {
            let interrupted = ev.opt_object("body.interrupted")?.is_some();
            format!(
                "to {}: {}{}",
                ev.str("route")?,
                quoted(ev.str("body.text")?),
                if interrupted {
                    " (after an interruption)"
                } else {
                    ""
                }
            )
        }
        "turn_command" => format!("command {}", ev.str("word")?),
        "turn_say" => turn_say(ev)?,
        "turn_gain" => format!(
            "{} gain {:.1} dB, auto {}",
            owner(ev)?,
            ev.f64("applied_db")?,
            ev.str("auto")?
        ),
        "turn_level" => turn_level(ev, rate)?,
        "turn_answered" => turn_answered(ev)?,
        "turn_ended" => {
            let by = match ev.opt_str("superseded_by")? {
                Some(t) => format!(", superseded by {t}"),
                None => String::new(),
            };
            format!(
                "turn {} ended: asked {}, played {}{by}",
                ev.str("turn")?,
                ev.u64("asked")?,
                ev.u64("played")?
            )
        }
        "turn_cut" => format!("turn {} cut", ev.str("turn")?),
        "turn_interrupted" => format!("turn {} interrupted", ev.str("turn")?),
        "turn_interruption" => format!(
            "interruption to {}: heard {} of {} ms",
            ev.str("route")?,
            ev.u64("body.interrupted.heard_ms")?,
            ev.u64("body.interrupted.total_ms")?
        ),
        "turn_reply_dropped" => format!(
            "reply from {} dropped: {}: {}",
            ev.str("route")?,
            ev.str("reason")?,
            quoted(ev.str("speech")?)
        ),
        "turn_volume_set" => format!(
            "volume set: asked {}; held {:.1} dB after",
            given(ev.object("asked")?),
            ev.f64("state.held_db")?
        ),
        "turn_volume_refused" => format!(
            "volume refused: asked {}: {}",
            given(ev.object("asked")?),
            ev.str("why")?
        ),
        "turn_volume_stale" => format!(
            "volume stale: asked {}: a later message set it",
            given(ev.object("asked")?)
        ),
        "barge_cut" => format!("barge: {} cut {}", barge_by(ev)?, owner(ev)?),
        "barge_spared" => format!(
            "barge: {} spared {}: {}",
            barge_by(ev)?,
            owner(ev)?,
            ev.str("reason")?
        ),
        "barge_mark_set" => format!("barge mark: {} speech {}", owner(ev)?, ev.str("speech")?),
        "barge_mark_refused" => format!(
            "barge mark refused: {} asked {}: {}",
            owner(ev)?,
            ev.str("asked")?,
            ev.str("why")?
        ),
        "brenn_reply" => reply("reply", ev)?,
        "brenn_announcement" => reply("announcement", ev)?,
        "brenn_utterance_sent" => format!(
            "utterance of {} sent to {}",
            ev.str("turn")?,
            ev.str("route")?
        ),
        "brenn_delivery_dropped" => format!(
            "delivery on {} dropped: {}",
            ev.str("channel")?,
            ev.str("reason")?
        ),
        "brenn_delivery_refused" => format!(
            "{} on {} refused: {}, {} ms old, lifetime {} ms: {}",
            ev.str("kind")?,
            ev.str("channel")?,
            ev.str("reason")?,
            ev.u64("age_ms")?,
            ev.u64("lifetime_ms")?,
            quoted(ev.str("speech")?)
        ),
        "brenn_missed" => missed(ev)?,
        "brenn_utterance_publish_failed" => publish_failed("utterance", "route", true, ev)?,
        "brenn_wake_publish_failed" => publish_failed("wake", "route", false, ev)?,
        "brenn_interruption_publish_failed" => publish_failed("interruption", "route", false, ev)?,
        "brenn_command_publish_failed" => publish_failed("command", "word", true, ev)?,
        "brenn_contract_publish_failed" => publish_failed("contract", "route", false, ev)?,
        "brenn_contract_published" => format!("contract published to {}", ev.str("route")?),
        "brenn_dropped_publish_failed" => publish_failed("dropped report", "route", false, ev)?,
        "brenn_missed_publish_failed" => publish_failed("missed report", "route", false, ev)?,
        "brenn_restarted_publish_failed" => publish_failed("restarted report", "route", false, ev)?,
        "brenn_restarted_published" => format!(
            "restarted report published to {} on {}",
            ev.str("route")?,
            ev.str("channel")?
        ),
        "brenn_attached" => format!(
            "attached, session {}, alerts {}",
            ev.str("session")?,
            if ev.bool("alert_granted")? {
                "granted"
            } else {
                "not granted"
            }
        ),
        "brenn_detached" => format!("detached: {}", ev.str("detail")?),
        "brenn_ended" => bus_ended(ev)?,
        "brenn_subscribed" => {
            let gap = match ev.opt_str("gap")? {
                Some(g) => format!(", gap {g}"),
                None => String::new(),
            };
            format!(
                "{} listening on {}, {} replayed{gap}",
                ev.str("route")?,
                ev.str("channel")?,
                ev.u64("replay_count")?
            )
        }
        "brenn_channel_unavailable" | "brenn_unknown_channel" => channel_not_held(ev)?,
        "speech_synthesised" => speech_synthesised(ev)?,
        "speech_not_synthesised" => format!(
            "NOT made {}: {}: {}",
            quoted(ev.str("text")?),
            ev.str("kind")?,
            ev.str("detail")?
        ),
        "playback_started" => format!(
            "play {} started: {}, {}",
            ev.u64("play")?,
            source(ev)?,
            len(ev.u64("frames")?, Some(ev.u64("granted.rate_hz")?))
        ),
        "playback_ended" => format!(
            "play {} ended {}, {}, {} underruns",
            ev.u64("play")?,
            ev.str("reason")?,
            len(ev.u64("frames")?, h.play_rate_hz),
            ev.u64("underruns")?
        ),
        "playback_underrun" => format!(
            "play {} underran, {} so far",
            ev.u64("play")?,
            ev.u64("underruns")?
        ),
        "playback_evicted" => format!(
            "play {} evicted unplayed: {}",
            ev.u64("play")?,
            ev.str("reason")?
        ),
        "playback_rejected" => format!("{} rejected: {}", source(ev)?, ev.str("reason")?),
        "playback_dropped" => format!("{} dropped unoffered: {}", source(ev)?, ev.str("reason")?),
        "playback_cut_refused" => format!("cut refused: {}", ev.str("reason")?),
        "playback_failed" => format!(
            "playback FAILED: {}: {}",
            ev.str("reason")?,
            ev.str("detail")?
        ),
        "announcement_taken" => format!(
            "announcement {} taken from {}: {}",
            ev.u64("announcement")?,
            ev.str("route")?,
            quoted(ev.str("speech")?)
        ),
        "announcement_dropped" => format!(
            "announcement from {} dropped: {}: {}",
            ev.str("route")?,
            ev.str("reason")?,
            quoted(ev.str("speech")?)
        ),
        "announcement_expired" => format!(
            "announcement {} from {} expired unsaid: {}",
            ev.u64("announcement")?,
            ev.str("route")?,
            quoted(ev.str("speech")?)
        ),
        "announcement_began" => format!("announcement {} began", ev.u64("announcement")?),
        "announcement_say" => format!(
            "announcement {} says {}",
            ev.u64("announcement")?,
            quoted(ev.str("text")?)
        ),
        "announcement_level" => announcement_level(ev)?,
        "announcement_cut" => format!("announcement {} cut", ev.u64("announcement")?),
        "announcement_interrupted" => format!(
            "announcement {} interrupted by {}",
            ev.u64("announcement")?,
            ev.str("by")?
        ),
        "announcement_ended" => format!(
            "announcement {} ended {}",
            ev.u64("announcement")?,
            ev.str("how")?
        ),
        "announcement_listen" => format!(
            "announcement {} listens for {} on channel {}",
            ev.u64("announcement")?,
            ev.str("route")?,
            ev.u64("channel")?
        ),
        "announcement_forgone" => format!(
            "announcement {} does not listen: {}",
            ev.u64("announcement")?,
            ev.str("why")?
        ),
        "turn_record_started" => format!(
            "record {} started, epoch {}, detail {}, {} Hz",
            ev.str("record_id")?,
            ev.str("epoch_id")?,
            ev.str("detail")?,
            ev.u64("nominal_rate_hz")?
        ),
        "turn_pipeline_started" => pipeline_started(ev)?,
        "turn_record_pruned" => file_bytes("turn record file", "deleted", ev)?,
        "capture_pruned" => file_bytes("recording file", "deleted", ev)?,
        "turn_checkpoint_written" => file_bytes("checkpoint", "written", ev)?,
        "turn_checkpoint_pruned" => file_bytes("checkpoint", "deleted", ev)?,
        "turn_checkpoint_failed" => format!(
            "checkpoint {} FAILED: {}",
            ev.str("file")?,
            ev.str("detail")?
        ),
        "alert_handed_off" => format!("{} handed off", alert(ev)?),
        "alert_not_handed_off" => {
            let may = if ev.bool("may_still_page")? {
                ", may still page"
            } else {
                ""
            };
            format!(
                "{} NOT handed off: {}: {}{may}",
                alert(ev)?,
                ev.str("reason")?,
                ev.str("detail")?
            )
        }
        "alert_not_raised" => format!("{} not raised: {}", alert(ev)?, ev.str("reason")?),
        "assistant_stopping" => format!("stopping: {}", ev.str("reason")?),
        "assistant_not_started" => format!(
            "NOT STARTED: {}: {}, exit status {}",
            ev.str("reason")?,
            ev.str("detail")?,
            ev.u64("status")?
        ),
        "assistant_panicked" => format!(
            "thread {} PANICKED at {}: {}",
            ev.opt_str("thread")?.map_or("(unnamed)".to_owned(), quoted),
            ev.opt_str("location")?.unwrap_or("an unknown place"),
            ev.opt_str("message")?
                .unwrap_or("(the message is not text)")
        ),
        _ => return Ok(None),
    };
    Ok(Some(said))
}

/// A text, whole, in quotation marks.
fn quoted(text: &str) -> String {
    format!("\"{text}\"")
}

/// A length of `frames` at `rate`, in seconds; in frames, marked `fr`,
/// where no rate is known.
fn len(frames: u64, rate: Option<u64>) -> String {
    match rate {
        Some(rate) if rate > 0 => format!("{:.2} s", frames as f64 / rate as f64),
        _ => format!("{frames} fr"),
    }
}

/// [`len`], or `unmeasured` for a length the writer could not measure.
fn opt_len(frames: Option<u64>, rate: Option<u64>) -> String {
    frames.map_or_else(|| "unmeasured".to_owned(), |f| len(f, rate))
}

/// The length of the line's address span.
fn span_len(ev: &Ev, rate: Option<u64>) -> Result<String, Miss> {
    let start = ev.u64("start_frame")?;
    let end = ev.u64("end_frame")?;
    Ok(len(end.saturating_sub(start), rate))
}

/// `turn_level`: the utterance's length, its speech's level, the room's and
/// how many readings before the speech were set aside and why.
fn turn_level(ev: &Ev, rate: Option<u64>) -> Result<String, Miss> {
    let speech = match ev.opt_f64("speech_dbfs")? {
        Some(dbfs) => format!("speech {dbfs:.1} dBFS"),
        None => "speech unmeasured".to_owned(),
    };
    Ok(format!(
        "level of {}: {speech}, {}; of {} readings before, {} playing, {} addressed, {} dead",
        span_len(ev, rate)?,
        room_heard(ev)?,
        ev.u64("held")?,
        ev.u64("playing")?,
        ev.u64("addressed")?,
        ev.u64("dead")?
    ))
}

/// `announcement_level`: the room's level when the announcement came up,
/// and how many readings it was read from were set aside and why.
fn announcement_level(ev: &Ev) -> Result<String, Miss> {
    Ok(format!(
        "level for announcement {}: {}; of {} readings, {} playing, {} addressed, {} dead",
        ev.u64("announcement")?,
        room_heard(ev)?,
        ev.u64("held")?,
        ev.u64("playing")?,
        ev.u64("addressed")?,
        ev.u64("dead")?
    ))
}

/// A level line's `ambient`: its level, readings, age and whether carried,
/// or `room never heard`.
fn room_heard(ev: &Ev) -> Result<String, Miss> {
    Ok(match ev.opt_object("ambient")? {
        Some(_) => format!(
            "room {:.1} dBFS over {} readings, {} ms old{}",
            ev.f64("ambient.dbfs")?,
            ev.u64("ambient.blocks")?,
            ev.u64("ambient.age_ms")?,
            if ev.bool("ambient.carried")? {
                ", carried"
            } else {
                ""
            }
        ),
        None => "room never heard".to_owned(),
    })
}

/// `turn <token>` or `announcement <n>`, whichever the line names.
fn owner(ev: &Ev) -> Result<String, Miss> {
    if let Some(turn) = ev.opt_str("turn")? {
        return Ok(format!("turn {turn}"));
    }
    Ok(format!("announcement {}", ev.u64("announcement")?))
}

/// What a Barge line was said by: `speech` for a run of speech's, and the
/// granted word for a grant's, which a line with no `by` is.
fn barge_by(ev: &Ev) -> Result<String, Miss> {
    match ev.opt_str("by")? {
        Some("speech") => Ok("speech".to_owned()),
        _ => Ok(ev.str("word")?.to_owned()),
    }
}

fn word_on(ev: &Ev) -> Result<String, Miss> {
    Ok(format!(
        "{} on channel {}, score {:.2}",
        ev.str("word")?,
        ev.u64("channel")?,
        ev.f64("score")?
    ))
}

/// `(command)` or `(address → <route>)`.
fn meaning(ev: &Ev) -> Result<String, Miss> {
    let meaning = ev.str("meaning")?;
    Ok(match ev.opt_str("route")? {
        Some(route) => format!("({meaning} → {route})"),
        None => format!("({meaning})"),
    })
}

fn wake_dropped(ev: &Ev) -> Result<String, Miss> {
    let floor = match ev.opt_f64("level_floor")? {
        Some(f) => format!(" (floor {f:.2})"),
        None => String::new(),
    };
    Ok(format!(
        "dropped {}: {}{floor}",
        word_on(ev)?,
        ev.str("reason")?
    ))
}

fn clipped(what: &str, ev: &Ev) -> Result<String, Miss> {
    Ok(format!(
        "{what} clipped on channel {}: {} samples",
        ev.u64("channel")?,
        ev.u64("samples")?
    ))
}

fn mixer_set(ev: &Ev) -> Result<String, Miss> {
    let mut out = format!("mixer {} set:", ev.str("name")?);
    for element in ev.array("elements")? {
        let index = elem(element, "index", "elements.index", Value::as_u64)?;
        let set = elem(element, "set", "elements.set", object)?;
        out.push_str(&format!(" element {index}"));
        if let Some(volume) = opt_elem(set, "volume", "elements.set.volume", Some)? {
            let values = elem(volume, "values", "elements.set.volume.values", array)?;
            out.push_str(&format!(" volume {values}"));
        }
        if let Some(switch) = opt_elem(set, "switch", "elements.set.switch", array)? {
            out.push_str(&format!(" switch {switch}"));
        }
    }
    Ok(out)
}

/// The value where it is an object, for [`elem`].
fn object(v: &Value) -> Option<&Value> {
    v.is_object().then_some(v)
}

/// The value where it is an array, for [`elem`].
fn array(v: &Value) -> Option<&Value> {
    v.is_array().then_some(v)
}

fn routing_read(ev: &Ev) -> Result<String, Miss> {
    let decided = ev.array("decided")?.len();
    let unchecked = ev.array("unchecked_channels")?;
    let unchecked = if unchecked.is_empty() {
        String::new()
    } else {
        format!(", unchecked {}", Value::from(unchecked.clone()))
    };
    Ok(format!(
        "routing read from {}: {decided} channels decided{unchecked}",
        ev.str("node")?
    ))
}

fn written(what: &str, ev: &Ev) -> Result<String, Miss> {
    Ok(match ev.opt_str("write_error")? {
        Some(e) => format!("{what}, but the write said: {e}"),
        None => what.to_owned(),
    })
}

fn capture_started(ev: &Ev) -> Result<String, Miss> {
    let roles: Vec<&str> = ev
        .array("roles")?
        .iter()
        .map(|r| r.as_str().ok_or_else(|| Miss("roles".to_owned())))
        .collect::<Result<_, _>>()?;
    let recording = match (ev.opt_str("dir")?, ev.opt_str("file")?) {
        (Some(dir), Some(file)) => format!("recording in {dir}, first file {file}"),
        _ => "not recording".to_owned(),
    };
    Ok(format!(
        "capture started on {}: {} Hz {} × {}, roles {}; {recording}",
        ev.str("device")?,
        ev.u64("granted.rate_hz")?,
        ev.str("granted.format")?,
        ev.u64("granted.channels")?,
        roles.join(", ")
    ))
}

fn front_end_stopped(ev: &Ev) -> Result<String, Miss> {
    let detail = match ev.opt_str("detail")? {
        Some(d) => format!(": {d}"),
        None => String::new(),
    };
    Ok(format!(
        "front end ended {}: of {} blocks, {} dropped with the queue full and {} catching \
         up, {} frames{detail}",
        ev.str("end")?,
        ev.u64("blocks_offered")?,
        ev.u64("blocks_dropped_queue_full")?,
        ev.u64("blocks_dropped_catching_up")?,
        ev.u64("frames_dropped")?
    ))
}

/// `turn_input` of the kinds told; `None` for the others. A `published`
/// input is asked for only where its rule shows it: an accepted publish of
/// a wake, an interruption or a command.
fn turn_input(ev: &Ev) -> Result<Option<String>, Miss> {
    Ok(Some(match ev.str("input.kind")? {
        "transcript" => transcript(ev)?,
        "voice" => voice(ev)?,
        "published" => published(ev)?,
        _ => return Ok(None),
    }))
}

fn transcript(ev: &Ev) -> Result<String, Miss> {
    match ev.str("input.heard.result")? {
        "heard" => {
            let text = ev.str("input.heard.text")?;
            let confidence = match ev.opt_object("input.heard.confidence")? {
                Some(_) => {
                    let mut figures = Vec::new();
                    if let Some(p) = ev.opt_f64("input.heard.confidence.no_speech_prob")? {
                        figures.push(format!("no_speech_prob {p:.2}"));
                    }
                    if let Some(p) = ev.opt_f64("input.heard.confidence.avg_logprob")? {
                        figures.push(format!("avg_logprob {p:.2}"));
                    }
                    if figures.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", figures.join(", "))
                    }
                }
                None => String::new(),
            };
            Ok(format!("heard {}{confidence}", quoted(text)))
        }
        "failed" => Ok(format!(
            "transcription failed: {}: {}",
            ev.str("input.heard.failure_kind")?,
            ev.str("input.heard.detail")?
        )),
        _ => Err(Miss("input.heard.result".to_owned())),
    }
}

/// What became of something an owner asked to be said.
fn voice(ev: &Ev) -> Result<String, Miss> {
    let who = if let Some(turn) = ev.opt_str("input.turn")? {
        format!("turn {turn}")
    } else {
        format!("announcement {}", ev.u64("input.announcement")?)
    };
    let what = match ev.get("input.voice") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Object(_)) => format!(
            "started saying {}, {:.2} s",
            ev.u64("input.voice.started.said")?,
            ev.u64("input.voice.started.length_us")? as f64 / 1e6
        ),
        _ => return Err(Miss("input.voice".to_owned())),
    };
    Ok(format!("{who}: {what}"))
}

/// An accepted publish of a wake, an interruption or a command.
fn published(ev: &Ev) -> Result<String, Miss> {
    let purpose = ev.str("input.purpose.purpose")?;
    let to = match purpose {
        "command" => format!(" {}", ev.str("input.purpose.word")?),
        _ => format!(" to {}", ev.str("input.purpose.route")?),
    };
    Ok(format!("{purpose} published{to}"))
}

fn transcript_gate(ev: &Ev) -> Result<String, Miss> {
    let mut out = format!("gate: {}", ev.str("verdict")?);
    if let Some(reason) = ev.opt_str("reason")? {
        out.push_str(&format!(", {reason}"));
    }
    if let Some(failure) = ev.opt_str("failure")? {
        out.push_str(&format!(" ({failure})"));
    }
    Ok(out)
}

fn turn_say(ev: &Ev) -> Result<String, Miss> {
    let what = match ev.str("what")? {
        "text" => quoted(ev.str("text")?),
        "notice" => format!("notice {}", ev.str("notice")?),
        _ => return Err(Miss("what".to_owned())),
    };
    let interruptible = if ev.bool("interruptible")? {
        ", interruptible"
    } else {
        ""
    };
    Ok(format!(
        "turn {} says {what}{interruptible}",
        ev.str("turn")?
    ))
}

fn turn_answered(ev: &Ev) -> Result<String, Miss> {
    let waited = match ev.opt_u64("waited_ns")? {
        Some(ns) => format!(" after {:.2} s", ns as f64 / 1e9),
        None => String::new(),
    };
    Ok(format!(
        "turn {} answered {}{waited}",
        ev.str("turn")?,
        ev.str("answer")?
    ))
}

/// The fields of an object that are given, `k=v` in key order; `nothing`
/// where none is.
fn given(fields: &serde_json::Map<String, Value>) -> String {
    let given: Vec<String> = fields
        .iter()
        .filter(|(_, v)| !v.is_null())
        .map(|(k, v)| format!("{k}={v}"))
        .collect();
    if given.is_empty() {
        "nothing".to_owned()
    } else {
        given.join(" ")
    }
}

/// A reply or an announcement read: route, the speech whole, the marks by
/// name.
fn reply(what: &str, ev: &Ev) -> Result<String, Miss> {
    let marks: Vec<&str> = ev
        .array("marks")?
        .iter()
        .map(|m| elem(m, "mark", "marks.mark", Value::as_str))
        .collect::<Result<_, _>>()?;
    let marks = if marks.is_empty() {
        String::new()
    } else {
        format!(" [{}]", marks.join(", "))
    };
    Ok(format!(
        "{what} on {}: {}{marks}",
        ev.str("route")?,
        quoted(ev.str("speech")?)
    ))
}

fn publish_failed(what: &str, key: &str, landed: bool, ev: &Ev) -> Result<String, Miss> {
    let may = if landed && ev.bool("may_have_landed")? {
        ", may have landed"
    } else {
        ""
    };
    Ok(format!(
        "{what} publish FAILED for {} on {}{may}: {}",
        ev.str(key)?,
        ev.str("channel")?,
        ev.str("detail")?
    ))
}

/// `brenn_missed`: for `overflow`, the server's count of messages lost; for a
/// span's cause, that messages may be missing.
fn missed(ev: &Ev) -> Result<String, Miss> {
    let kind = ev.str("kind")?;
    let channel = ev.str("channel")?;
    let cause = ev.str("cause")?;
    Ok(match ev.opt_u64("lost")? {
        Some(lost) => format!("{lost} {kind} messages lost on {channel}: {cause}"),
        None => format!("{kind} messages on {channel} may be missing: {cause}"),
    })
}

fn bus_ended(ev: &Ev) -> Result<String, Miss> {
    let cause = ev.str("cause")?;
    let figure = match cause {
        "credential_rejected" => format!(", status {}", ev.u64("status")?),
        "futile" => format!(", {} attachments", ev.u64("attachments")?),
        "incompatible" | "protocol" | "fault" => format!(": {}", ev.str("detail")?),
        _ => String::new(),
    };
    Ok(format!("ENDED for good: {cause}{figure}"))
}

fn channel_not_held(ev: &Ev) -> Result<String, Miss> {
    let channel = ev.str("channel")?;
    let what = if ev.name == "brenn_unknown_channel" {
        "unknown channel"
    } else {
        "unavailable"
    };
    let mut out = match ev.opt_str("route")? {
        Some(route) => format!("{route}: {channel} {what}"),
        None => format!("{channel}: {what}"),
    };
    if let Some(ms) = ev.opt_u64("retry_in_ms")? {
        out.push_str(&format!(", retry in {ms} ms"));
    }
    if let Some(detail) = ev.opt_str("detail")? {
        out.push_str(&format!(": {detail}"));
    }
    Ok(out)
}

fn speech_synthesised(ev: &Ev) -> Result<String, Miss> {
    let clipped = ev.u64("clipped_samples")?;
    let clipped = if clipped > 0 {
        format!(", {clipped} samples clipped")
    } else {
        String::new()
    };
    Ok(format!(
        "made {}, {}, in {} ms, gain {:.1} dB{clipped}",
        quoted(ev.str("text")?),
        len(ev.u64("frames")?, Some(ev.u64("rate_hz")?)),
        ev.u64("elapsed_us")? / 1000,
        ev.f64("gain_db")?
    ))
}

/// A play's source: the text or the file's path.
fn source(ev: &Ev) -> Result<String, Miss> {
    match ev.str("source")? {
        "speech" => Ok(quoted(ev.str("text")?)),
        "file" => Ok(format!("file {}", ev.str("path")?)),
        _ => Err(Miss("source".to_owned())),
    }
}

fn pipeline_started(ev: &Ev) -> Result<String, Miss> {
    let words: Vec<String> = ev
        .array("words")?
        .iter()
        .map(|w| {
            Ok(format!(
                "{} ({})",
                elem(w, "name", "words.name", Value::as_str)?,
                elem(w, "meaning", "words.meaning", Value::as_str)?
            ))
        })
        .collect::<Result<_, Miss>>()?;
    let routes: Vec<&str> = ev
        .array("routes")?
        .iter()
        .map(|r| elem(r, "name", "routes.name", Value::as_str))
        .collect::<Result<_, _>>()?;
    Ok(format!(
        "pipeline for pod {} in {}: words {}; routes {}; own playback {}",
        ev.str("pod")?,
        ev.str("room")?,
        words.join(", "),
        routes.join(", "),
        ev.str("own_playback")?
    ))
}

fn file_bytes(what: &str, done: &str, ev: &Ev) -> Result<String, Miss> {
    Ok(format!(
        "{what} {} {done}, {} bytes",
        ev.str("file")?,
        ev.u64("bytes")?
    ))
}

fn alert(ev: &Ev) -> Result<String, Miss> {
    let earlier = ev.u64("earlier")?;
    let earlier = if earlier > 0 {
        format!(" ({earlier} earlier)")
    } else {
        String::new()
    };
    Ok(format!(
        "{} {} alert {}{earlier}",
        ev.str("severity")?,
        ev.str("kind")?,
        quoted(ev.str("title")?)
    ))
}
