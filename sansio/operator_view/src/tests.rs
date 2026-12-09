use serde_json::{Value, json};

use super::*;

/// 2025-12-05 12:34:56.789 UTC.
const T: u64 = 1_764_938_096_789;
const RID: &str = "00112233445566778899aabbccddeeff";
const OTHER: &str = "ffeeddccbbaa99887766554433221100";

fn ev(event: &str, fields: Value) -> String {
    let mut line = json!({"ts_ms": T, "event": event});
    for (k, v) in fields.as_object().expect("fields are an object") {
        line[k] = v.clone();
    }
    line.to_string()
}

fn shown(view: &mut View, line: &str) -> String {
    let mut out = String::new();
    view.line(line, Shown::Yes, &mut out);
    out
}

fn capture_started(record_id: Option<&str>) -> String {
    let mut f = json!({
        "dir": "rec", "file": "f.flog", "device": "hw:1",
        "granted": {"rate_hz": 16000, "format": "s16_le", "channels": 6,
                    "period_frames": 256, "buffer_frames": 1024},
        "roles": ["ref", "mic"], "frame": 0, "mono_us": 1, "wall_us": 2,
    });
    if let Some(id) = record_id {
        f["record_id"] = json!(id);
    }
    ev("capture_started", f)
}

fn record_started(record_id: &str) -> String {
    ev(
        "turn_record_started",
        json!({"record_id": record_id, "nominal_rate_hz": 16000, "epoch_id": "0123456789abcdef",
               "detail": "decisions"}),
    )
}

fn attached() -> String {
    ev(
        "brenn_attached",
        json!({"session": "s", "protocol": 1, "max_body_bytes": 9, "alert_granted": true}),
    )
}

fn brenn_reply() -> String {
    ev(
        "brenn_reply",
        json!({"route": "r", "channel": "c", "message_id": "m", "seq": 1, "dropped": 0,
               "speech": "Yes.", "answers": null, "marks": []}),
    )
}

fn not_synthesised() -> String {
    ev(
        "speech_not_synthesised",
        json!({"text": "t", "url": "u", "model": "m", "voice": "v", "kind": "refused",
               "detail": "d", "elapsed_us": 1, "mono_us": 1, "wall_us": 2}),
    )
}

#[test]
fn time_and_day_lines_come_from_the_stamp() {
    let mut view = View::new();
    let out = shown(&mut view, &ev("zz_unknown", json!({})));
    assert_eq!(
        out,
        "-- 2025-12-05 UTC --\n12:34:56.789          zz_unknown\nhealth: view ok\n"
    );
    let out = shown(&mut view, &ev("speech_x", json!({"a": 1})));
    assert_eq!(out, "12:34:56.789 speech   speech_x a=1\n");
    let next_day = json!({"ts_ms": T + 86_400_000, "event": "speech_x"}).to_string();
    assert!(shown(&mut view, &next_day).starts_with("-- 2025-12-06 UTC --\n12:34:56.789 "));
    let back = json!({"ts_ms": T - 1000, "event": "speech_x"}).to_string();
    assert_eq!(
        shown(&mut view, &back),
        "-- 2025-12-05 UTC --\n12:34:55.789 speech   speech_x\n"
    );
}

#[test]
fn dates_across_leap_years_and_eras() {
    assert_eq!(text::date(0), "1970-01-01");
    assert_eq!(text::date(11_016), "2000-02-29");
    assert_eq!(text::date(19_782), "2024-02-29");
    assert_eq!(text::date(19_783), "2024-03-01");
    assert_eq!(text::clock(T), "12:34:56.789");
}

#[test]
fn plain_lines_are_in_key_order_with_the_address_shortened() {
    let mut view = View::new();
    let line = r#"{"zeta":{"b":1,"a":"x"},"event":"wake_new","ts_ms":1764938096789,"end_frame":20,"epoch_id":"0123456789abcdef","alpha":true,"start_frame":10,"stream_key":3}"#;
    let out = shown(&mut view, line);
    assert!(
        out.contains("wake     wake_new @3:10..20 alpha=true zeta={\"a\":\"x\",\"b\":1}\n"),
        "{out}"
    );
    let partial = ev("wake_new", json!({"stream_key": 3, "start_frame": 1}));
    assert!(shown(&mut view, &partial).contains("wake_new start_frame=1 stream_key=3\n"));
}

#[test]
fn a_name_no_family_claims_is_plain_with_no_family() {
    let mut view = View::new();
    let out = shown(
        &mut view,
        &ev("jsonl_encode_error", json!({"target": "x", "detail": "d"})),
    );
    assert!(
        out.contains("          jsonl_encode_error detail=\"d\" target=\"x\"\n"),
        "{out}"
    );
}

#[test]
fn quiet_lines_show_nothing_and_move_their_item() {
    let mut view = View::new();
    let mut out = String::new();
    view.line(&capture_started(Some(RID)), Shown::HealthOnly, &mut out);
    let level = ev(
        "capture_level",
        json!({"record_id": RID, "frames": 160000, "backlog_frames": 0, "gaps": 0,
               "channels": [{"role": "ref", "min": -3, "max": 3, "peak_dbfs": -60.0, "rms_dbfs": -70.25},
                            {"role": "mic", "min": 0, "max": 0, "peak_dbfs": null, "rms_dbfs": null}]}),
    );
    assert_eq!(shown(&mut view, &level), "");
    let mut block = String::new();
    view.health(&mut block);
    assert!(
        block.contains("frames 160000 · level at 12:34:56.789 ref -70.2 dBFS mic -"),
        "{block}"
    );
    for name in [
        "front_end_observation",
        "wake_score",
        "speech_onset",
        "turn_segment",
        "cut_asked",
        "transcript_ask",
        "transcript_ready",
        "transcript_unanswered",
        "transcribe_forgo_asked",
    ] {
        let out = shown(&mut view, &ev(name, json!({})));
        assert!(
            out.lines().all(|l| l.starts_with("health: ")),
            "{name}: {out}"
        );
    }
    assert_eq!(view.state(Item::Wakes), State::Ok);
    assert_eq!(view.state(Item::Turns), State::Ok);
    let time = ev(
        "turn_input",
        json!({"input": {"kind": "time"}, "now_ns": 1}),
    );
    assert_eq!(shown(&mut view, &time), "");
    let refused = ev(
        "turn_input",
        json!({"input": {"kind": "published", "purpose": {"purpose": "utterance"},
                         "outcome": {"result": "accepted"}}}),
    );
    assert_eq!(shown(&mut view, &refused), "");
}

#[test]
fn the_states_line_is_written_on_a_change_only_and_agrees_with_states() {
    let mut view = View::new();
    let out = shown(&mut view, &attached());
    assert!(out.ends_with("health: bus ok · view ok\n"), "{out}");
    let out = shown(&mut view, &brenn_reply());
    assert!(
        out.ends_with("health: bus ok · brain ok · view ok\n"),
        "{out}"
    );
    let out = shown(&mut view, &brenn_reply());
    assert!(!out.contains("health:"), "{out}");
    let mut quiet = String::new();
    view.line(
        &ev("brenn_detached", json!({"detail": "gone"})),
        Shown::HealthOnly,
        &mut quiet,
    );
    assert_eq!(quiet, "");
    assert_eq!(view.state(Item::Bus), State::Trouble);
    let mut block = String::new();
    view.health(&mut block);
    for (item, s) in view.states() {
        let row = block
            .lines()
            .find(|l| l.split_whitespace().next() == Some(item.name()))
            .expect("a row an item");
        assert_eq!(row.split_whitespace().nth(1), Some(s.word()), "{row}");
    }
    assert!(block.starts_with("-- health at 12:34:56.789 UTC, the last line read --\n"));
}

/// Hands `line` and returns the item's state after it.
fn after(view: &mut View, line: String, item: Item) -> State {
    let out = shown(view, &line);
    assert!(!out.contains(" as expected"), "{out}");
    view.state(item)
}

#[test]
fn each_item_goes_into_trouble_and_out() {
    let mut v = View::new();
    let i = Item::Bus;
    assert_eq!(after(&mut v, attached(), i), State::Ok);
    assert_eq!(
        after(&mut v, ev("brenn_detached", json!({"detail": "d"})), i),
        State::Trouble
    );
    assert_eq!(after(&mut v, attached(), i), State::Ok);
    assert_eq!(
        after(&mut v, ev("brenn_ended", json!({"cause": "closed"})), i),
        State::Trouble
    );

    let i = Item::Channels;
    let subscribed = |channel: &str| {
        ev(
            "brenn_subscribed",
            json!({"route": "r", "channel": channel, "replay_count": 0, "gap": null}),
        )
    };
    assert_eq!(after(&mut v, subscribed("a"), i), State::Ok);
    assert_eq!(
        after(
            &mut v,
            ev(
                "brenn_channel_unavailable",
                json!({"route": "r", "channel": "b", "retry_in_ms": 100, "detail": null}),
            ),
            i
        ),
        State::Trouble
    );
    assert_eq!(
        after(
            &mut v,
            ev("brenn_unknown_channel", json!({"channel": "c"})),
            i
        ),
        State::Trouble
    );
    assert_eq!(after(&mut v, subscribed("b"), i), State::Ok);

    let i = Item::Transcription;
    let heard =
        json!({"input": {"kind": "transcript", "heard": {"result": "heard", "text": "hi"}}});
    let failed = json!({"input": {"kind": "transcript", "heard": {"result": "failed", "failure_kind": "timed_out", "detail": "d"}}});
    assert_eq!(after(&mut v, ev("turn_input", failed), i), State::Trouble);
    assert_eq!(after(&mut v, ev("turn_input", heard), i), State::Ok);

    let i = Item::Brain;
    let utterance_failed = json!({"route": "r", "channel": "c", "turn": "t-1",
                                  "may_have_landed": false, "detail": "d"});
    assert_eq!(
        after(
            &mut v,
            ev("brenn_utterance_publish_failed", utterance_failed),
            i
        ),
        State::Trouble
    );
    let wake_failed = json!({"route": "r", "channel": "w", "detail": "d"});
    assert_eq!(
        after(&mut v, ev("brenn_wake_publish_failed", wake_failed), i),
        State::Trouble
    );
    let sent = json!({"route": "r", "turn": "t-1"});
    assert_eq!(
        after(&mut v, ev("brenn_utterance_sent", sent), i),
        State::Ok
    );

    let i = Item::Synthesis;
    assert_eq!(after(&mut v, not_synthesised(), i), State::Trouble);
    let made = json!({"text": "t", "url": "u", "model": "m", "voice": "v", "rate_hz": 24000,
                      "channels": 1, "frames": 2400, "elapsed_us": 1000, "gain_db": 0.0,
                      "clipped_samples": 3, "mono_us": 1, "wall_us": 2});
    assert_eq!(after(&mut v, ev("speech_synthesised", made), i), State::Ok);

    let i = Item::Record;
    assert_eq!(
        after(
            &mut v,
            ev(
                "turn_checkpoint_failed",
                json!({"file": "f", "detail": "d"})
            ),
            i
        ),
        State::Trouble
    );
    assert_eq!(
        after(
            &mut v,
            ev("turn_checkpoint_written", json!({"file": "f", "bytes": 1})),
            i
        ),
        State::Ok
    );

    let i = Item::Alerts;
    let not_handed = json!({"kind": "bus", "severity": "warning", "title": "t", "body": "b",
                            "earlier": 0, "reason": "not_attached", "detail": "d",
                            "may_still_page": false});
    assert_eq!(
        after(&mut v, ev("alert_not_handed_off", not_handed), i),
        State::Trouble
    );
    let handed = json!({"kind": "bus", "severity": "warning", "title": "t", "body": "b",
                        "earlier": 0, "delivery": "unconfirmed"});
    assert_eq!(after(&mut v, ev("alert_handed_off", handed), i), State::Ok);

    let i = Item::Playback;
    let started = json!({"play": 1, "source": "speech", "text": "t", "device": "d",
                         "granted": {"rate_hz": 48000, "format": "s16_le", "channels": 2,
                                     "period_frames": 480, "buffer_frames": 1920},
                         "frames": 4800, "at_frame": 0, "mono_us": 1, "wall_us": 2});
    assert_eq!(after(&mut v, ev("playback_started", started), i), State::Ok);
    assert_eq!(
        after(
            &mut v,
            ev(
                "playback_failed",
                json!({"reason": "stream_died", "detail": "d"})
            ),
            i
        ),
        State::Trouble
    );
    let ended = json!({"play": 1, "reason": "played", "frames": 4800, "underruns": 0,
                       "at_frame": 0, "mono_us": 1, "wall_us": 2});
    assert_eq!(
        after(&mut v, ev("playback_ended", ended), i),
        State::Trouble
    );
}

#[test]
fn the_front_ends_drops_add_up_in_the_capture_item_and_are_not_trouble() {
    let mut v = View::new();
    shown(&mut v, &capture_started(Some(RID)));
    for (since, at, queue_full, catching_up) in [(0, 160_000, 2, 3), (160_000, 320_000, 1, 4)] {
        let dropped = ev(
            "front_end_dropped",
            json!({"since_frame": since, "at_frame": at, "blocks_queue_full": queue_full,
                   "blocks_catching_up": catching_up, "frames": 1600}),
        );
        assert_eq!(after(&mut v, dropped, Item::Capture), State::Ok);
    }
    let mut block = String::new();
    v.health(&mut block);
    assert!(
        block.contains("blocks dropped queue full 3 · blocks dropped catching up 7"),
        "{block}"
    );
}

#[test]
fn an_alert_not_raised_is_counted_and_changes_no_state() {
    let mut v = View::new();
    let i = Item::Alerts;
    let not_raised = || {
        ev(
            "alert_not_raised",
            json!({"kind": "front_end", "severity": "warning", "title": "t", "body": "b",
                   "earlier": 0, "reason": "once_per_run"}),
        )
    };
    let handed = json!({"kind": "front_end", "severity": "warning", "title": "t", "body": "b",
                        "earlier": 0, "delivery": "unconfirmed"});
    assert_eq!(after(&mut v, ev("alert_handed_off", handed), i), State::Ok);
    assert_eq!(after(&mut v, not_raised(), i), State::Ok);
    let not_handed = json!({"kind": "bus", "severity": "warning", "title": "u", "body": "b",
                            "earlier": 0, "reason": "not_attached", "detail": "d",
                            "may_still_page": false});
    assert_eq!(
        after(&mut v, ev("alert_not_handed_off", not_handed), i),
        State::Trouble
    );
    assert_eq!(after(&mut v, not_raised(), i), State::Trouble);
    let mut block = String::new();
    v.health(&mut block);
    assert!(
        block.contains("handed off 1 · not handed off 1 · not raised 2 · last warning \"u\""),
        "{block}"
    );
}

#[test]
fn capture_and_stop_trouble_is_for_good_and_a_clean_stop_is_not_trouble() {
    let mut v = View::new();
    assert_eq!(
        after(&mut v, capture_started(Some(RID)), Item::Capture),
        State::Ok
    );
    let stopped = ev(
        "front_end_stopped",
        json!({"blocks_offered": 9, "blocks_dropped_queue_full": 0,
               "blocks_dropped_catching_up": 0, "frames_dropped": 0,
               "end": "stopped", "detail": null}),
    );
    assert_eq!(after(&mut v, stopped, Item::Capture), State::Ok);
    assert_eq!(
        after(
            &mut v,
            ev("capture_stopped", json!({"frames": 9, "gaps": 0})),
            Item::Stop
        ),
        State::Ok
    );
    let mut told_to_stop = View::new();
    assert_eq!(
        after(
            &mut told_to_stop,
            ev(
                "assistant_not_started",
                json!({"reason": "stopped", "detail": "d", "status": 0}),
            ),
            Item::Stop
        ),
        State::Ok
    );

    for (line, item) in [
        (
            ev(
                "capture_failed",
                json!({"reason": "stream_died", "detail": "d"}),
            ),
            Item::Capture,
        ),
        (
            ev("front_end_failed", json!({"at_frame": 1, "detail": "d"})),
            Item::Capture,
        ),
        (
            ev(
                "front_end_stopped",
                json!({"blocks_offered": 9, "blocks_dropped_queue_full": 1,
                       "blocks_dropped_catching_up": 1, "frames_dropped": 512,
                       "end": "stalled", "detail": null}),
            ),
            Item::Capture,
        ),
        (
            ev("assistant_stopping", json!({"reason": "bus_ended"})),
            Item::Stop,
        ),
        (
            ev("assistant_stopping", json!({"reason": "thread_panicked"})),
            Item::Stop,
        ),
        (
            ev(
                "routing_restore_failed",
                json!({"before": [], "detail": "d"}),
            ),
            Item::Stop,
        ),
        (
            ev("capture_failed", json!({"reason": "open", "detail": "d"})),
            Item::Stop,
        ),
        (
            ev(
                "assistant_not_started",
                json!({"reason": "usage", "detail": "d", "status": 2}),
            ),
            Item::Stop,
        ),
        (
            ev(
                "assistant_panicked",
                json!({"thread": null, "location": null, "message": null}),
            ),
            Item::Stop,
        ),
    ] {
        let mut v = View::new();
        assert_eq!(after(&mut v, line, item), State::Trouble);
        let mut v2 = v;
        let stop = ev("capture_stopped", json!({"frames": 9, "gaps": 0}));
        assert_eq!(after(&mut v2, stop, item), State::Trouble);
    }
}

#[test]
fn the_transcription_row_counts_the_forgone_and_a_stale_failure_is_trouble() {
    let mut v = View::new();
    let mut out = String::new();
    let address = json!({"stream_key": 1, "epoch_id": "0123456789abcdef",
                         "start_frame": 0, "end_frame": 1});
    let failed = json!({"input": {"kind": "transcript", "heard": {"result": "failed",
                        "failure_kind": "timed_out", "detail": "d"}}});
    for line in [
        ev("transcribe_asked", address.clone()),
        ev("transcript_forgone", address.clone()),
        ev("transcribe_forgo_asked", address.clone()),
        ev("transcribe_asked", address.clone()),
        ev("turn_input", failed),
        ev("transcript_stale", address.clone()),
        ev("transcript_unanswered", address),
    ] {
        v.line(&line, Shown::HealthOnly, &mut out);
    }
    assert_eq!(v.state(Item::Transcription), State::Trouble);
    let mut block = String::new();
    v.health(&mut block);
    assert!(
        block.contains("asked 2 · forgone 1 · heard 0 · failed timed_out 1 · declined none"),
        "{block}"
    );
}

#[test]
fn the_record_alone_leaves_capture_and_record_unseen_with_their_counts() {
    let mut v = View::new();
    let mut out = String::new();
    for _ in 0..3 {
        v.line(
            &ev(
                "front_end_discontinuity",
                json!({"stream_key": 1, "epoch_id": "0123456789abcdef", "at_frame": 9,
                       "frames": 1, "cause": "overrun",
                       "cancelled_flushed": [0, 0], "beams_flushed": [0, 0]}),
            ),
            Shown::HealthOnly,
            &mut out,
        );
    }
    v.line(
        &ev("turn_checkpoint", json!({"seq": 1})),
        Shown::HealthOnly,
        &mut out,
    );
    assert_eq!(v.state(Item::Capture), State::Unseen);
    assert_eq!(v.state(Item::Record), State::Unseen);
    v.health(&mut out);
    assert!(
        out.contains("  capture       unseen  · 3 discontinuities\n"),
        "{out}"
    );
    assert!(
        out.contains("  record        unseen  · 1 checkpoints\n"),
        "{out}"
    );
}

#[test]
fn another_record_id_starts_the_health_over_once_from_each_source() {
    // From each source in turn, a new id after a run with an open bus.
    for source in 0..3 {
        let mut v = View::new();
        shown(&mut v, &record_started(RID));
        shown(&mut v, &attached());
        shown(&mut v, &not_synthesised());
        shown(&mut v, "not json");
        let mut out = String::new();
        match source {
            0 => out = shown(&mut v, &capture_started(Some(OTHER))),
            1 => out = shown(&mut v, &record_started(OTHER)),
            _ => v.note(
                Note::NextRun {
                    run: 2,
                    record_id: OTHER,
                },
                &mut out,
            ),
        }
        assert!(
            out.contains(&format!(
                "view     another run, record {OTHER}: the health starts over\n"
            )),
            "{out}"
        );
        assert_eq!(v.state(Item::Bus), State::Unseen, "source {source}");
        assert_eq!(v.state(Item::Synthesis), State::Unseen);
        assert_eq!(v.state(Item::View), State::Trouble, "the view item is kept");
        // The same new id from the other sources starts nothing over.
        shown(&mut v, &attached());
        for again in [capture_started(Some(OTHER)), record_started(OTHER)] {
            let out = shown(&mut v, &again);
            assert!(!out.contains("starts over"), "{out}");
        }
        let mut out = String::new();
        v.note(
            Note::NextRun {
                run: 2,
                record_id: OTHER,
            },
            &mut out,
        );
        assert!(!out.contains("starts over"), "{out}");
        assert_eq!(v.state(Item::Bus), State::Ok);
    }
}

#[test]
fn a_capture_with_no_record_id_starts_over_only_after_another_capture() {
    let mut v = View::new();
    shown(&mut v, &attached());
    let out = shown(&mut v, &capture_started(None));
    assert!(!out.contains("starts over"), "{out}");
    assert_eq!(v.state(Item::Bus), State::Ok);
    let out = shown(&mut v, &capture_started(None));
    assert!(
        out.contains("another capture, with no record id: the health starts over"),
        "{out}"
    );
    assert_eq!(v.state(Item::Bus), State::Unseen);
    assert_eq!(v.state(Item::Capture), State::Ok);
}

#[test]
fn text_that_is_not_an_event_line_is_shown_and_counted() {
    let mut v = View::new();
    let long = "x".repeat(200);
    let out = shown(&mut v, &long);
    assert_eq!(
        out,
        format!(
            "{:12} view     not an event line: {}\nhealth: view TROUBLE\n",
            "",
            "x".repeat(120)
        )
    );
    for text in [
        r#"{"event":"a"}"#,
        r#"{"ts_ms":"1","event":"a"}"#,
        r#"{"ts_ms":1,"event":2}"#,
        "[1]",
    ] {
        assert!(shown(&mut v, text).contains("not an event line"), "{text}");
    }
}

#[test]
fn a_rule_that_cannot_read_shows_the_line_plain_flags_it_and_moves_no_health() {
    let mut v = View::new();
    shown(&mut v, &attached());
    let out = shown(&mut v, &ev("brenn_ended", json!({"cause": 7})));
    assert!(out.contains("bus      brenn_ended cause=7\n"), "{out}");
    assert!(
        out.contains("view     brenn_ended: no cause as expected\n"),
        "{out}"
    );
    assert_eq!(v.state(Item::Bus), State::Ok);
    assert_eq!(v.state(Item::View), State::Trouble);
    // A quiet line that cannot be read is shown, flagged, under its family.
    let out = shown(
        &mut v,
        &ev(
            "capture_level",
            json!({"frames": 1, "channels": [{"rms_dbfs": 1.0}]}),
        ),
    );
    assert!(out.contains("capture  capture_level channels="), "{out}");
    assert!(
        out.contains("capture_level: no channels.role as expected"),
        "{out}"
    );
    assert_eq!(v.state(Item::Capture), State::Unseen);
    // A nested field.
    let out = shown(
        &mut v,
        &ev(
            "turn_input",
            json!({"input": {"kind": "transcript", "heard": {}}}),
        ),
    );
    assert!(out.contains("listen   turn_input"), "{out}");
    assert!(
        out.contains("turn_input: no input.heard.result as expected"),
        "{out}"
    );
    // A start-over in a line that cannot be read does not happen.
    let out = shown(&mut v, &ev("turn_record_started", json!({"record_id": 5})));
    assert!(!out.contains("starts over"), "{out}");
}

#[test]
fn control_characters_never_reach_the_terminal() {
    let mut v = View::new();
    let line = json!({"ts_ms": T, "event": "brenn_reply", "speech": "a\u{1b}[2Jb\u{9b}c\u{7f}"})
        .to_string();
    let out = shown(&mut v, &line);
    assert!(
        out.contains(r#"speech="a\u001b[2Jb\u009bc\u007f""#),
        "{out}"
    );
    let out = shown(&mut v, "bell\u{7}");
    assert!(out.contains(r"not an event line: bell\u0007"), "{out}");
    assert!(!out.chars().any(|c| c.is_control() && c != '\n'), "{out:?}");
}

#[test]
fn refusals_count_beside_drops_and_report_publishes_as_the_contracts_do() {
    let mut v = View::new();
    shown(&mut v, &attached());
    for line in [
        ev(
            "brenn_delivery_dropped",
            json!({"channel": "c", "message_id": "m", "seq": 1, "dropped": 0, "reason": "seen"}),
        ),
        ev(
            "brenn_delivery_refused",
            json!({"route": "r", "channel": "c", "kind": "reply", "message_id": "n",
                   "published_unix_ms": T, "seq": 1, "dropped": 0, "reason": "replayed",
                   "age_ms": 40, "lifetime_ms": 30_000, "speech": "Hi.", "answers": null,
                   "marks": []}),
        ),
        ev(
            "brenn_restarted_published",
            json!({"route": "r", "channel": "u"}),
        ),
    ] {
        shown(&mut v, &line);
    }
    for failed in [
        "brenn_dropped_publish_failed",
        "brenn_missed_publish_failed",
        "brenn_restarted_publish_failed",
    ] {
        shown(
            &mut v,
            &ev(failed, json!({"route": "r", "channel": "u", "detail": "x"})),
        );
    }
    let mut out = String::new();
    v.health(&mut out);
    assert!(
        out.contains(
            "deliveries dropped or refused replayed 1, seen 1 · publishes failed dropped 1, \
             missed 1, restarted 1"
        ),
        "{out}"
    );
}

#[test]
fn notes_are_shown_and_losses_counted() {
    let mut v = View::new();
    let mut out = String::new();
    v.note(Note::NoRecordYet, &mut out);
    assert_eq!(
        out,
        format!(
            "{:12} view     no record yet; waiting for one\nhealth: view ok\n",
            ""
        )
    );
    let mut out = String::new();
    v.note(Note::InputEnded, &mut out);
    assert_eq!(out, format!("{:12} view     input ended\n", ""));
    let mut out = String::new();
    v.note(Note::NotShown { lines: 7 }, &mut out);
    assert!(
        out.contains("view     7 lines not shown\nhealth: view TROUBLE\n"),
        "{out}"
    );
    v.note(
        Note::Skipped {
            after_seq: 1,
            first_seq: 4,
        },
        &mut out,
    );
    v.note(Note::Torn { seq: 4 }, &mut out);
    assert!(
        out.contains(
            "view     files after 1 and before 4 were gone unread; reading goes on at 4\n"
        ),
        "{out}"
    );
    assert!(
        out.contains("view     file 4 ends mid-line; its tail is left out\n"),
        "{out}"
    );
    let mut block = String::new();
    v.health(&mut block);
    assert!(
        block.contains("not shown 7 · files skipped 2 · torn files 1"),
        "{block}"
    );
    assert!(block.starts_with("-- health: no line read --\n"));
}

#[test]
fn the_run_item_holds_the_record_pod_room_and_times() {
    let mut v = View::new();
    let mut out = String::new();
    v.line(&record_started(RID), Shown::HealthOnly, &mut out);
    let late = json!({"ts_ms": T + 5000, "event": "turn_pipeline_started", "nominal_rate_hz": 16000,
                      "pod": "p1", "room": "kitchen", "words": [], "routes": [],
                      "own_playback": "wake"});
    v.line(&late.to_string(), Shown::HealthOnly, &mut out);
    assert_eq!(out, "");
    v.health(&mut out);
    assert!(
        out.contains(&format!("  run           ok      · record {RID} · pod p1 · room kitchen · first 12:34:56.789 · last 12:35:01.789\n")),
        "{out}"
    );
}
