use serde_json::{Value, json};

use super::*;

fn turn(token: &str) -> TurnRef {
    TurnRef::new(token).expect("a valid token")
}

fn test_utterance(text: &str) -> Utterance {
    Utterance::new(turn("42"), "pod-x", "kitchen", text).expect("a valid utterance")
}

/// The estimate for a reply of `response` cut at `heard_ms` of `total_ms`, as
/// a caller builds it.
fn cut(token: &str, response: Option<&str>, heard_ms: u64, total_ms: u64) -> Interrupted {
    Interrupted {
        turn: turn(token),
        heard_ms,
        total_ms,
        heard_text: response.and_then(|text| heard_prefix(text, heard_ms, total_ms)),
    }
}

fn volume_state() -> VolumeState {
    VolumeState {
        held_db: -3.0,
        auto: false,
        level_source: LevelAdmission::RawMic,
        k_ambient: 0.25,
        ambient_ref_dbfs: -50.0,
        auto_min_db: -6.0,
        auto_max_db: 6.0,
        min_db: -30.0,
        max_db: 6.0,
    }
}

fn parsed(body: &str) -> Value {
    serde_json::from_str(body).expect("body is JSON")
}

fn scan(body: &str) -> (String, Vec<(Mark, usize)>) {
    let reply = read_reply(body);
    let marks = reply.marks.into_iter().map(|p| (p.mark, p.at)).collect();
    (reply.speech, marks)
}

fn tags(body: &str) -> Vec<Mark> {
    scan(body).1.into_iter().map(|(mark, _)| mark).collect()
}

fn reply_to(token: &str) -> Mark {
    Mark::Reply {
        to: Some(turn(token)),
    }
}

// --- outbound bodies ---

#[test]
fn wake_body_names_the_pod() {
    assert_eq!(
        parsed(
            &Wake {
                pod: "kitchen".into()
            }
            .render()
        ),
        json!({ "type": "wake", "pod": "kitchen" })
    );
}

#[test]
fn command_body_is_rendered_byte_for_byte() {
    let command = Command {
        pod: "pod-x".into(),
        room: "kitchen".into(),
        word: "hey_mycroft".into(),
    };
    assert_eq!(
        command.render(),
        r#"{"type":"command","pod":"pod-x","room":"kitchen","word":"hey_mycroft"}"#
    );
    let quoted = Command {
        pod: "p\"1".into(),
        room: "r\\2".into(),
        word: "w\n3".into(),
    };
    assert_eq!(
        parsed(&quoted.render()),
        json!({ "type": "command", "pod": "p\"1", "room": "r\\2", "word": "w\n3" })
    );
}

#[test]
fn utterance_body_carries_the_turn_and_omits_an_unknown_speaker() {
    let u = test_utterance("what is the weather")
        .with_volume(volume_state())
        .unwrap();
    assert_eq!(
        parsed(&u.render()),
        json!({
            "type": "utterance",
            "utterance": "42",
            "pod": "pod-x",
            "room": "kitchen",
            "text": "what is the weather",
            "volume": {
                "held_db": -3.0,
                "auto": false,
                "level_source": "raw_mic",
                "k_ambient": 0.25,
                "ambient_ref_dbfs": -50.0,
                "auto_min_db": -6.0,
                "auto_max_db": 6.0,
                "min_db": -30.0,
                "max_db": 6.0,
            },
        })
    );
}

#[test]
fn utterance_body_carries_what_opened_its_window_after_the_text() {
    for (via, name) in [
        (Via::Wake, "wake"),
        (Via::Listen, "listen"),
        (Via::Barge, "barge"),
    ] {
        let rendered = test_utterance("go on")
            .with_speaker("ann")
            .with_via(via)
            .with_interrupted(cut("41", Some("one two"), 500, 1000))
            .render();
        assert_eq!(parsed(&rendered)["via"], json!(name), "{rendered}");
        let text = rendered.find("\"text\"").expect("text");
        let at = rendered.find("\"via\"").expect("via");
        let interrupted = rendered.find("\"interrupted\"").expect("interrupted");
        assert!(text < at && at < interrupted, "{rendered}");
    }
    let rendered = test_utterance("go on").render();
    assert!(parsed(&rendered).get("via").is_none(), "{rendered}");
}

#[test]
fn utterance_body_carries_the_measured_level_when_there_is_one() {
    let u = test_utterance("hi")
        .with_level(Level {
            speech_dbfs: Some(-27.5),
            ambient: Some(Ambient {
                dbfs: -58.25,
                blocks: 100,
                age_ms: 300,
                carried: false,
            }),
            source: LevelSource::RawMic,
            room: RoomSurvey {
                held: 140,
                playing: 30,
                addressed: 8,
                dead: 2,
            },
        })
        .unwrap();
    assert_eq!(
        parsed(&u.render())["level"],
        json!({
            "speech_dbfs": -27.5,
            "ambient": {"dbfs": -58.25, "blocks": 100, "age_ms": 300, "carried": false},
            "source": "raw_mic",
            "room": {"held": 140, "playing": 30, "addressed": 8, "dead": 2},
        })
    );
    let quiet_room_unknown = test_utterance("hi")
        .with_level(Level {
            speech_dbfs: Some(-40.0),
            ambient: None,
            source: LevelSource::Beam,
            room: RoomSurvey {
                held: 600,
                playing: 600,
                ..RoomSurvey::default()
            },
        })
        .unwrap();
    assert_eq!(
        parsed(&quiet_room_unknown.render())["level"],
        json!({
            "speech_dbfs": -40.0,
            "ambient": null,
            "source": "beam",
            "room": {"held": 600, "playing": 600, "addressed": 0, "dead": 0},
        })
    );
    // A dead speech window keeps the room.
    let speech_unmeasured = test_utterance("hi")
        .with_level(Level {
            speech_dbfs: None,
            ambient: Some(Ambient {
                dbfs: -70.0,
                blocks: 3,
                age_ms: 40_000,
                carried: true,
            }),
            source: LevelSource::RawMic,
            room: RoomSurvey::default(),
        })
        .unwrap();
    assert_eq!(
        parsed(&speech_unmeasured.render())["level"]["speech_dbfs"],
        Value::Null
    );
}

#[test]
fn utterance_body_carries_a_known_speaker() {
    let u = test_utterance("hi").with_speaker("alice");
    assert_eq!(parsed(&u.render())["speaker"], json!("alice"));
}

#[test]
fn utterance_body_carries_the_cut_estimate_of_the_turn_it_interrupted() {
    // Half of a 26-char reply, trimmed back to the last whole word.
    let u = test_utterance("no cancel that").with_interrupted(cut(
        "122",
        Some("the weather today is sunny"),
        500,
        1_000,
    ));
    assert_eq!(
        parsed(&u.render())["interrupted"],
        json!({
            "utterance": "122",
            "heard_ms": 500,
            "total_ms": 1_000,
            "heard_text": "the weather",
        })
    );
}

#[test]
fn utterance_body_reports_the_last_chain_segment_only() {
    // Which reply of a chain the utterance cut is the caller's; the one it
    // hands over is the one rendered.
    let u = test_utterance("no the other one").with_interrupted(cut(
        "130",
        Some("second reply here"),
        400,
        1_000,
    ));
    assert_eq!(
        parsed(&u.render())["interrupted"]["utterance"],
        json!("130")
    );
}

#[test]
fn a_pcm_reply_has_a_null_heard_text() {
    // Nothing to cut: the estimate is explicitly null, not omitted, so the peer
    // sees one schema whether or not there were words.
    let u = test_utterance("wait").with_interrupted(cut("122", None, 300, 1_000));
    let interrupted = parsed(&u.render())["interrupted"].clone();
    assert_eq!(interrupted["heard_text"], Value::Null);
    assert_eq!(interrupted["heard_ms"], json!(300));
}

#[test]
fn a_cut_before_the_first_word_has_a_null_heard_text() {
    let u =
        test_utterance("stop").with_interrupted(cut("122", Some("the weather today"), 0, 1_000));
    assert_eq!(
        parsed(&u.render())["interrupted"]["heard_text"],
        Value::Null
    );
}

#[test]
fn an_utterance_that_interrupted_nothing_omits_the_estimate() {
    let body = parsed(&test_utterance("hello").render());
    assert!(
        body.get("interrupted").is_none(),
        "no barge chain, no estimate: {body}"
    );
}

#[test]
fn interruption_body_reuses_the_estimate_shape() {
    let interrupted = cut("122", Some("one two three"), 700, 1_000);
    assert_eq!(
        parsed(
            &Interruption {
                pod: "pod-x".into(),
                room: "kitchen".into(),
                interrupted,
            }
            .render()
        ),
        json!({
            "type": "interruption",
            "pod": "pod-x",
            "room": "kitchen",
            "interrupted": {
                "utterance": "122",
                "heard_ms": 700,
                "total_ms": 1_000,
                "heard_text": "one two",
            },
        })
    );
}

#[test]
fn the_spoken_text_is_the_one_passed_in() {
    // The text is the caller's, rendered as handed over: the codec neither
    // trims nor rewrites it.
    assert_eq!(
        parsed(&test_utterance("padded").render())["text"],
        json!("padded")
    );
    assert_eq!(
        parsed(&test_utterance("  padded  ").render())["text"],
        json!("  padded  ")
    );
}

// --- inbound codec ---

#[test]
fn a_reply_marker_is_lifted_out_with_its_id() {
    let (text, tags) = scan("<reply to=\"123\"/>Hello there.");
    assert_eq!(text, "Hello there.");
    assert_eq!(tags, vec![(reply_to("123"), 0)]);
}

#[test]
fn reply_attribute_quoting_is_permissive() {
    for body in [
        "<reply to=\"123\"/>",
        "<reply to='123'/>",
        "<reply to=123/>",
        "<reply  to = \"123\" />",
        "<reply to=123>",
        "<reply to=\"123\" continued=\"true\"/>",
    ] {
        assert_eq!(tags(body), vec![reply_to("123")], "body: {body}");
    }
}

#[test]
fn a_continued_attribute_on_the_reply_marker_is_inert() {
    // Sloppy marker placement is not punished: the attribute parses and carries
    // no protocol weight of its own.
    assert_eq!(
        tags("<reply to=\"7\" continued=\"true\"/>more"),
        vec![reply_to("7")]
    );
}

#[test]
fn a_reply_marker_without_an_id_carries_none() {
    assert_eq!(tags("<reply/>Hello."), vec![Mark::Reply { to: None }]);
}

#[test]
fn a_reply_marker_with_an_unreadable_id_is_unknown() {
    // Present but not a token is mangled: the half-read id never reaches a
    // correlation, and the raw marker is reported instead.
    assert_eq!(
        tags("<reply to=\"a b\"/>Hello."),
        vec![Mark::Unknown {
            raw: "<reply to=\"a b\"/>".into()
        }]
    );
    assert_eq!(
        tags("<reply to=/>Hello."),
        vec![Mark::Unknown {
            raw: "<reply to=/>".into()
        }]
    );
}

#[test]
fn the_continuation_and_listen_markers_are_lifted_out() {
    let (text, tags) = scan("Checking.<continued/>");
    assert_eq!(text, "Checking.");
    assert_eq!(tags, vec![(Mark::Continued, 9)]);

    let (text, tags) = scan("Go on.<listen/>");
    assert_eq!(text, "Go on.");
    assert_eq!(tags, vec![(Mark::Listen, 6)]);
}

#[test]
fn a_marker_anywhere_in_the_body_counts() {
    let (text, tags) = scan("one <continued/>two");
    assert_eq!(text, "one two");
    assert_eq!(tags, vec![(Mark::Continued, 4)]);
}

#[test]
fn an_unknown_well_formed_tag_is_stripped_and_reported_raw() {
    let (text, tags) = scan("Hi <emote:happy/>there.");
    assert_eq!(text, "Hi there.");
    assert_eq!(
        tags,
        vec![(
            Mark::Unknown {
                raw: "<emote:happy/>".into()
            },
            3
        )]
    );
}

#[test]
fn a_closing_form_is_unknown() {
    // The vocabulary is self-closing markers; a closing tag is markup neither
    // spoken nor acted on, and the divergence should be visible.
    let (text, tags) = scan("<reply to=\"1\">Hi.</reply>");
    assert_eq!(text, "Hi.");
    assert_eq!(
        tags,
        vec![
            (reply_to("1"), 0),
            (
                Mark::Unknown {
                    raw: "</reply>".into()
                },
                3
            ),
        ]
    );
}

#[test]
fn an_island_the_body_ended_before_closing_is_stripped_as_unknown() {
    let (text, tags) = scan("Hello there. <reply to=\"12");
    assert_eq!(text, "Hello there. ");
    assert_eq!(
        tags,
        vec![(
            Mark::Unknown {
                raw: "<reply to=\"12".into()
            },
            13
        )]
    );
}

#[test]
fn a_mangled_island_does_not_poison_the_rest_of_the_message() {
    let (text, tags) = scan("<reply to=\"5\"/>One <foo two <continued/>three");
    assert_eq!(text, "One three");
    assert_eq!(
        tags,
        vec![
            (reply_to("5"), 0),
            (
                Mark::Unknown {
                    raw: "<foo two ".into()
                },
                4
            ),
            (Mark::Continued, 4),
        ]
    );
}

#[test]
fn a_bare_less_than_is_spoken_verbatim() {
    let (text, tags) = scan("three < four and 4 > 3");
    assert_eq!(text, "three < four and 4 > 3");
    assert!(tags.is_empty());
}

#[test]
fn entities_are_not_decoded() {
    // The body is not XML; `&amp;` is five characters of speech input.
    let (text, tags) = scan("Bed &amp; breakfast");
    assert_eq!(text, "Bed &amp; breakfast");
    assert!(tags.is_empty());
}

#[test]
fn a_tags_only_body_scans_to_empty_text() {
    let (text, tags) = scan("<reply to=\"9\"/><continued/>");
    assert!(text.is_empty(), "text: {text:?}");
    assert_eq!(tags, vec![(reply_to("9"), 0), (Mark::Continued, 0)]);
}

#[test]
fn tag_offsets_index_into_the_stripped_text() {
    let (text, tags) = scan("Hello<emote:happy/> there<listen/>");
    assert_eq!(text, "Hello there");
    let offsets: Vec<usize> = tags.iter().map(|(_, at)| *at).collect();
    assert_eq!(offsets, vec![5, 11]);
    assert_eq!(&text[..offsets[0]], "Hello");
}

#[test]
fn an_empty_body_scans_to_nothing() {
    let (text, tags) = scan("");
    assert!(text.is_empty());
    assert!(tags.is_empty());
}

// --- cue markers ---

fn cue(kind: CueKind, name: &str, speed: Option<f64>) -> Mark {
    Mark::Cue(Cue {
        kind,
        name: name.into(),
        speed,
    })
}

#[test]
fn a_pose_marker_carries_its_name_and_optional_speed() {
    assert_eq!(
        tags("<pose name=\"peek\"/>"),
        vec![cue(CueKind::Pose, "peek", None)]
    );
    assert_eq!(
        tags("<pose name='peek' speed=1.5/>"),
        vec![cue(CueKind::Pose, "peek", Some(1.5))]
    );
    assert_eq!(
        tags("<motion name=\"a/b\" speed=\"0.5\"/>"),
        vec![cue(CueKind::Motion, "a/b", Some(0.5))]
    );
}

#[test]
fn a_cue_marker_the_codec_cannot_read_is_stripped_like_any_other() {
    // Nothing is defaulted: a cue moves a machine, and a marker whose name or
    // pace is unreadable has not said where to move it.
    for body in [
        "<pose/>",
        "<pose name=\"\"/>",
        "<motion speed=\"1.0\"/>",
        "<pose name=\"peek\" speed=\"fast\"/>",
        "<motion name=\"a/b\" speed=\"\"/>",
        "<pose name=\"peek\" speed=\"inf\"/>",
    ] {
        assert_eq!(
            tags(body),
            vec![Mark::Unknown { raw: body.into() }],
            "body: {body}"
        );
    }
}

#[test]
fn a_hold_marker_is_not_in_the_vocabulary() {
    // `<hold/>` was never a marker; pin that it stays unknown, so a peer using
    // it is told rather than silently obeyed.
    assert_eq!(
        tags("<hold/>"),
        vec![Mark::Unknown {
            raw: "<hold/>".into()
        }]
    );
}

#[test]
fn cue_markers_are_stripped_from_the_speech_in_order() {
    let (text, tags) = scan("<motion name=\"a/b\"/>Hello!<pose name=\"peek\"/> Bye.");
    assert_eq!(text, "Hello! Bye.");
    assert_eq!(
        tags.into_iter().map(|(mark, _)| mark).collect::<Vec<_>>(),
        vec![
            cue(CueKind::Motion, "a/b", None),
            cue(CueKind::Pose, "peek", None),
        ]
    );
}

// --- volume markers ---

fn volume(body: &str) -> VolumeMark {
    match tags(body).as_slice() {
        [Mark::Volume(v)] => *v,
        other => panic!("{body}: expected one volume marker, got {other:?}"),
    }
}

#[test]
fn a_volume_marker_reads_each_attribute() {
    assert_eq!(volume("<volume db=\"-6\"/>").db, Some(-6.0));
    assert_eq!(volume("<volume hold=\"-10\"/>").hold_db, Some(-10.0));
    assert_eq!(volume("<volume auto=\"on\"/>").auto, Some(true));
    assert_eq!(volume("<volume auto='off'/>").auto, Some(false));
    let policy = volume("<volume k_ambient=0.25 ambient_ref=\"-50\"/>");
    assert_eq!(
        (policy.k_ambient, policy.ambient_ref_dbfs),
        (Some(0.25), Some(-50.0))
    );
    let swing = volume("<volume min=\"-5\" max='5'>");
    assert_eq!(
        (swing.auto_min_db, swing.auto_max_db),
        (Some(-5.0), Some(5.0))
    );
}

/// The speech-driven knobs are not attributes: beside a live attribute they
/// are ignored, and alone they leave nothing to read, so the marker is
/// stripped and reported as unknown.
#[test]
fn the_removed_speech_knobs_are_not_read() {
    assert_eq!(
        volume("<volume k_speech=\"1\" k_ambient=\"0.5\"/>"),
        VolumeMark {
            k_ambient: Some(0.5),
            ..VolumeMark::default()
        }
    );
    for raw in ["<volume k_speech=\"1\"/>", "<volume speech_ref=\"-40\"/>"] {
        assert_eq!(tags(raw), [Mark::Unknown { raw: raw.into() }], "{raw}");
    }
}

#[test]
fn a_volume_marker_combines_attributes() {
    let v = volume("<volume db=\"-3\" hold=\"-10\" auto=\"on\" max=\"60\"/>");
    assert_eq!(
        v,
        VolumeMark {
            db: Some(-3.0),
            hold_db: Some(-10.0),
            auto: Some(true),
            auto_max_db: Some(60.0),
            ..VolumeMark::default()
        }
    );
}

#[test]
fn only_the_last_volume_marker_in_a_message_is_kept() {
    let hold = VolumeMark {
        hold_db: Some(-10.0),
        ..VolumeMark::default()
    };
    let auto = VolumeMark {
        auto: Some(true),
        ..VolumeMark::default()
    };
    assert_eq!(
        tags("<volume db=\"-3\"/>Hi<volume hold=\"-10\"/> there<listen/><volume auto=\"on\"/>"),
        vec![
            Mark::Unknown {
                raw: "<volume db=\"-3\"/>".into()
            },
            Mark::Unknown {
                raw: "<volume hold=\"-10\"/>".into()
            },
            Mark::Listen,
            Mark::Volume(auto),
        ]
    );
    // A mangled marker supersedes nothing.
    assert_eq!(
        tags("<volume hold=\"-10\"/><volume db=\"loud\"/>"),
        vec![
            Mark::Volume(hold),
            Mark::Unknown {
                raw: "<volume db=\"loud\"/>".into()
            },
        ]
    );
}

#[test]
fn a_mangled_volume_marker_is_unknown() {
    for body in [
        "<volume db=\"loud\"/>",
        "<volume auto=\"maybe\"/>",
        "<volume/>",
        "<volume>",
        "<volume hold=\"-10\"",
        "<volume db=\"inf\"/>",
        "<volume db=\"1e40\"/>",
        "<volume hold=\"-10\" db=/>",
        "<volume min=\"\"/>",
    ] {
        assert_eq!(
            tags(body),
            vec![Mark::Unknown { raw: body.into() }],
            "{body} must be stripped and reported"
        );
    }
}

fn barge(speech: BargeSpeech) -> Mark {
    Mark::Barge(BargeMark { speech })
}

#[test]
fn a_barge_marker_is_read_in_each_quoting_with_and_without_the_slash() {
    for (body, speech) in [
        ("<barge speech=\"cut\"/>", BargeSpeech::Cut),
        ("<barge speech='cut'/>", BargeSpeech::Cut),
        ("<barge speech=cut/>", BargeSpeech::Cut),
        ("<barge speech=\"off\">", BargeSpeech::Off),
        ("<barge speech = 'off' >", BargeSpeech::Off),
        ("<barge speech=off>", BargeSpeech::Off),
    ] {
        assert_eq!(tags(body), vec![barge(speech)], "{body}");
    }
    let (text, marks) = scan("<reply to=\"3\"/>Sure.<barge speech=\"cut\"/> Go on.");
    assert_eq!(text, "Sure. Go on.");
    assert_eq!(
        marks,
        vec![(reply_to("3"), 0), (barge(BargeSpeech::Cut), 5)]
    );
}

#[test]
fn a_barge_marker_with_no_speech_or_another_value_is_unknown() {
    for body in [
        "<barge/>",
        "<barge>",
        "<barge speech=\"\"/>",
        "<barge speech=\"on\"/>",
        "<barge speech=\"CUT\"/>",
        "<barge mode=\"cut\"/>",
        "<barge speech=\"cut\"",
    ] {
        assert_eq!(
            tags(body),
            vec![Mark::Unknown { raw: body.into() }],
            "{body} must be stripped and reported"
        );
    }
}

#[test]
fn only_the_last_barge_marker_in_a_message_is_kept() {
    let reply = read_reply(
        "<barge speech=\"cut\"/>Hi<volume db=\"-3\"/><barge speech=\"off\"/> there\
         <barge speech=\"loud\"/>",
    );
    assert_eq!(
        reply
            .marks
            .iter()
            .map(|p| p.mark.clone())
            .collect::<Vec<_>>(),
        vec![
            Mark::Unknown {
                raw: "<barge speech=\"cut\"/>".into()
            },
            Mark::Volume(VolumeMark {
                db: Some(-3.0),
                ..VolumeMark::default()
            }),
            barge(BargeSpeech::Off),
            Mark::Unknown {
                raw: "<barge speech=\"loud\"/>".into()
            },
        ]
    );
    assert_eq!(
        reply.barge(),
        Some(&BargeMark {
            speech: BargeSpeech::Off
        })
    );
    assert_eq!(read_reply("No marker.").barge(), None);
}

#[test]
fn a_barge_speech_reads_and_names_its_two_values() {
    for speech in [BargeSpeech::Off, BargeSpeech::Cut] {
        assert_eq!(speech.name().parse::<BargeSpeech>(), Ok(speech));
        assert_eq!(speech.to_string(), speech.name());
    }
    assert_eq!(
        "mute".parse::<BargeSpeech>(),
        Err(UnknownBargeSpeech {
            name: "mute".into()
        })
    );
}

#[test]
fn a_volume_marker_is_lifted_out_of_the_speech() {
    let (text, tags) = scan("<reply to=\"3\"/><volume db=\"-6\"/>Quietly now.");
    assert_eq!(text, "Quietly now.");
    assert_eq!(tags.len(), 2);
}

// --- the contract document ---

fn help_channels() -> ContractChannels {
    ContractChannels {
        utterances: "brenn:pod.utterance".into(),
        replies: "brenn:pod.speak".into(),
        wake: Some("brenn:pod.wake".into()),
        announcements: None,
    }
}

fn help_cues() -> ContractTerms {
    ContractTerms {
        poses: vec!["neutral".into(), "peek".into()],
        motions: vec!["bench/nod".into()],
        continued_wait_s: 30,
        lifetime_s: 30,
        most_lifetime_s: 300,
        reports: false,
        volume: Some(
            ContractVolume::new(
                -30.0,
                6.0,
                false,
                0.3,
                -50.0,
                -6.0,
                6.0,
                ContractLevels::Carried,
            )
            .unwrap(),
        ),
        barge: None,
    }
}

#[test]
fn the_help_document_names_every_marker_type_and_channel() {
    // The document and the reader live in one library so they cannot diverge
    // silently; this is the assertion that makes "cannot" true. Every marker
    // the reader knows, every outbound message type, and every configured
    // channel has to appear verbatim.
    let help = contract(&help_channels(), &help_cues());
    for needle in [
        "<reply to=\"N\"/>",
        "<continued/>",
        "<listen/>",
        "<pose name=\"P\" speed=\"S\"/>",
        "<motion name=\"M\" speed=\"S\"/>",
        "<volume db=\"N\"/>",
        "<volume hold=\"N\"/>",
        "<volume auto=\"on\"/>",
        "<volume k_ambient=\"A\" ambient_ref=\"B\"/>",
        "<volume min=\"L\" max=\"H\"/>",
        "`level` object",
        "`speech_dbfs`",
        "`ambient`",
        "`carried`",
        "`raw_mic`",
        "`room`",
        "`held`",
        "`playing`",
        "`addressed`",
        "`dead`",
        "\"type\": \"wake\"",
        "\"type\": \"utterance\"",
        "\"type\": \"interruption\"",
        "brenn:pod.utterance",
        "brenn:pod.speak",
        "brenn:pod.wake",
    ] {
        assert!(help.contains(needle), "help text is missing {needle:?}");
    }
}

#[test]
fn the_help_document_draws_the_two_interruption_cases_apart() {
    let help = contract(&help_channels(), &help_cues());
    assert!(help.contains("Never reply to this message."));
    assert!(help.contains("cut you off AND then said this"));
    // It must also say what each field of the estimate means.
    for field in ["heard_ms", "total_ms", "heard_text"] {
        assert!(help.contains(field), "help text is missing {field:?}");
    }
}

#[test]
fn the_help_document_names_the_vocabulary_this_deployment_resolved() {
    let help = contract(&help_channels(), &help_cues());
    assert!(help.contains("Poses you may name: neutral, peek."));
    assert!(help.contains("Motions you may name: bench/nod."));
}

#[test]
fn an_empty_vocabulary_says_so_rather_than_saying_nothing() {
    // A missing line would read as "name anything"; `(none)` is the honest
    // rendering of a deployment that configured no library.
    let help = contract(
        &help_channels(),
        &ContractTerms {
            poses: Vec::new(),
            motions: Vec::new(),
            ..help_cues()
        },
    );
    assert!(help.contains("Poses you may name: (none)."));
    assert!(help.contains("Motions you may name: (none)."));
}

#[test]
fn the_continuation_row_states_the_configured_window() {
    // The document cannot contradict the caller, so the number is rendered
    // from what it hands over rather than written into the prose.
    let help = contract(
        &help_channels(),
        &ContractTerms {
            continued_wait_s: 12,
            ..help_cues()
        },
    );
    assert!(help.contains("waits about 12 seconds for it"));
    assert!(!help.contains("not implemented yet"));
}

#[test]
fn the_volume_section_states_the_configured_bounds_and_defaults() {
    let help = contract(
        &help_channels(),
        &ContractTerms {
            volume: Some(
                ContractVolume::new(
                    -24.0,
                    3.0,
                    true,
                    0.5,
                    -40.0,
                    -9.0,
                    6.0,
                    ContractLevels::Carried,
                )
                .unwrap(),
            ),
            ..help_cues()
        },
    );
    assert!(help.contains("The operator allows\n-24 to 3 dB"), "{help}");
    assert!(help.contains("Starts on."));
    assert!(help.contains("Defaults: A 0.5, B -40."), "{help}");
    assert!(
        help.contains("A dB quieter per dB it is"),
        "both directions: {help}"
    );
    for removed in ["k_speech", "speech_ref"] {
        assert!(!help.contains(removed), "help text still names {removed:?}");
    }
    assert!(help.contains("Defaults: -9 and 6."));
    for field in ["`volume` object", "held_db", "auto_min_db", "max_db"] {
        assert!(help.contains(field), "help text is missing {field:?}");
    }
    for rule in [
        "Every utterance also carries a `level` object",
        "own speech for a follow-up; null",
        "silent and nobody was addressing it",
        "A standing change takes effect from the message that",
        "earlier messages of the same reply keep the volume they were sent",
    ] {
        assert!(help.contains(rule), "help text is missing {rule:?}");
    }
}

const LEVEL_PARAGRAPH: &str = "Every utterance also carries a `level` object";
const ANNOUNCEMENTS: &str = "An announcement answers no utterance: the automatic adjustment \
     moves it by the room's level as the pod last heard it when it comes to speak the \
     announcement, read as `ambient` is.";
const NOT_MEASURED: &str =
    "This pod does not measure the room: no utterance carries a `level` object";

fn help_with_levels(levels: ContractLevels) -> String {
    contract(
        &help_channels(),
        &ContractTerms {
            volume: Some(
                ContractVolume::new(-24.0, 3.0, true, 0.5, -40.0, -9.0, 6.0, levels).unwrap(),
            ),
            ..help_cues()
        },
    )
}

#[test]
fn a_caller_that_measures_no_level_says_so_in_place_of_the_level_paragraph() {
    let help = help_with_levels(ContractLevels::Absent);
    assert!(help.contains(NOT_MEASURED), "{help}");
    assert!(
        help.contains("the automatic adjustment changes nothing, whether it is on or off."),
        "{help}"
    );
    assert!(!help.contains(LEVEL_PARAGRAPH), "{help}");
    assert!(
        !help.contains("silent and nobody was addressing it"),
        "{help}"
    );
}

#[test]
fn a_caller_that_carries_levels_has_the_level_paragraph_and_not_the_sentence() {
    let help = help_with_levels(ContractLevels::Carried);
    assert!(help.contains(LEVEL_PARAGRAPH), "{help}");
    assert!(!help.contains(NOT_MEASURED), "{help}");
}

#[test]
fn levels_carried_with_announcements_say_an_announcement_follows_the_room() {
    let with = |levels, announcements: Option<&str>| {
        contract(
            &ContractChannels {
                announcements: announcements.map(str::to_owned),
                ..help_channels()
            },
            &ContractTerms {
                volume: Some(
                    ContractVolume::new(-24.0, 3.0, true, 0.5, -40.0, -9.0, 6.0, levels).unwrap(),
                ),
                ..help_cues()
            },
        )
        .replace('\n', " ")
    };
    let carried = with(ContractLevels::Carried, Some("brenn:pod.announce"));
    let paragraph = carried.find(LEVEL_PARAGRAPH).expect("the level paragraph");
    let sentence = carried.find(ANNOUNCEMENTS).expect("the sentence");
    assert!(sentence > paragraph, "{carried}");
    assert!(
        carried[paragraph..sentence].ends_with("no longer counts. "),
        "the sentence ends the level paragraph: {carried}"
    );
    for (levels, announcements) in [
        (ContractLevels::Carried, None),
        (ContractLevels::Absent, Some("brenn:pod.announce")),
    ] {
        let help = with(levels, announcements);
        assert!(!help.contains(ANNOUNCEMENTS), "{levels:?}: {help}");
    }
}

#[test]
fn the_markers_and_the_volume_object_are_stated_whether_levels_are_carried_or_not() {
    for levels in [ContractLevels::Carried, ContractLevels::Absent] {
        let help = help_with_levels(levels);
        for needle in [
            "# Volume",
            "<volume db=\"N\"/>",
            "<volume hold=\"N\"/>",
            "<volume auto=\"on\"/>",
            "<volume k_ambient=\"A\" ambient_ref=\"B\"/>",
            "<volume min=\"L\" max=\"H\"/>",
            "Starts on.",
            "Defaults: A 0.5, B -40.",
            "Every utterance carries a `volume` object",
            "Read it rather than assuming your last marker took effect.",
        ] {
            assert!(help.contains(needle), "{levels:?}: missing {needle:?}");
        }
    }
}

#[test]
fn a_contract_with_no_volume_states_nothing_of_volume_or_levels() {
    let help = contract(
        &help_channels(),
        &ContractTerms {
            volume: None,
            ..help_cues()
        },
    );
    for needle in [
        "# Volume",
        "<volume",
        "`volume` object",
        LEVEL_PARAGRAPH,
        NOT_MEASURED,
    ] {
        assert!(!help.contains(needle), "{needle:?} in {help}");
    }
}

fn help_with_barge(speech: BargeSpeech, deaf: bool) -> String {
    contract(
        &help_channels(),
        &ContractTerms {
            barge: Some(ContractBarge { speech, deaf }),
            ..help_cues()
        },
    )
}

const BARGE_DEAF: &str = "This pod does not listen while it speaks: a marker asking for `cut` is\n\
                          refused, and only the wake word stops a reply.";

#[test]
fn the_barge_section_states_the_marker_the_configuration_and_its_reach() {
    for speech in [BargeSpeech::Off, BargeSpeech::Cut] {
        let help = help_with_barge(speech, false);
        for needle in [
            "# Talking over a reply",
            "<barge speech=\"cut\"/>",
            "<barge speech=\"off\"/>",
            "a person who talks over this reply stops it without the\n                           wake word.",
            "`via` is `barge`",
            "only the wake word stops this reply.",
            "A marker governs the reply that carries it and no other",
            "its continuation messages included, unless\na later one carries another marker, \
             which then governs from there.",
            &format!("This pod is configured with `{}`", speech.name()),
            "a reply with no marker gets that.",
            "as you send `<listen/>` on\neach reply that wants the microphone kept open",
            "a reply sent without one falls\nback to the configuration.",
            "came with no wake word. It may not have been\nmeant for the pod",
        ] {
            assert!(
                help.contains(needle),
                "{speech:?}: missing {needle:?} in {help}"
            );
        }
        assert!(!help.contains(BARGE_DEAF), "{help}");
        assert!(help.find("# Talking over a reply") > help.find("# Volume"));
    }
    let deaf = help_with_barge(BargeSpeech::Off, true);
    assert!(deaf.contains(BARGE_DEAF), "{deaf}");
    assert!(deaf.contains("This pod is configured with `off`"), "{deaf}");
}

#[test]
fn a_contract_with_no_barge_states_no_barge_section() {
    let help = contract(&help_channels(), &help_cues());
    for needle in ["# Talking over a reply", "<barge", BARGE_DEAF] {
        assert!(!help.contains(needle), "{needle:?} in {help}");
    }
}

#[test]
fn every_utterance_field_is_stated_with_via_and_its_three_values() {
    let help = contract(&help_channels(), &help_cues());
    for needle in [
        "  via          what opened the microphone for this speech: `wake`, the wake",
        "`listen`, kept open by your `<listen/>`;",
        "`barge`, speech over your reply that cut it, with no wake word.",
    ] {
        assert!(help.contains(needle), "{needle:?} in {help}");
    }
}

#[test]
fn the_announcements_section_says_barge_does_nothing_there_when_it_is_taken() {
    let sentence =
        "`<barge/>` does nothing there either: only the wake word cuts an\nannouncement.";
    let with = |barge| {
        contract(
            &ContractChannels {
                announcements: Some("brenn:pod.announce".into()),
                ..help_channels()
            },
            &ContractTerms {
                barge,
                ..help_cues()
            },
        )
    };
    let taken = with(Some(ContractBarge {
        speech: BargeSpeech::Cut,
        deaf: false,
    }));
    let start = taken.find("# Announcements").expect("the section");
    assert!(taken[start..].contains(sentence), "{taken}");
    assert!(!with(None).contains(sentence));
}

#[test]
fn an_unconfigured_wake_channel_is_absent_from_the_help_document() {
    // No wake channel means no wake notices, so the document must not promise
    // them.
    let help = contract(
        &ContractChannels {
            wake: None,
            ..help_channels()
        },
        &help_cues(),
    );
    assert!(!help.contains("brenn:pod.wake"));
    assert!(!help.contains("\"type\": \"wake\""));
    assert!(help.contains("brenn:pod.utterance"));
}

/// The announcements section as the document renders it for the help
/// channels with `brenn:pod.announce`.
fn announcements_section() -> String {
    let with = contract(
        &ContractChannels {
            announcements: Some("brenn:pod.announce".into()),
            ..help_channels()
        },
        &help_cues(),
    );
    let start = with.find("# Announcements").expect("the section is there");
    let end = start + with[start..].find("One reply per turn").expect("the tail");
    with[start..end].to_owned()
}

#[test]
fn an_announcements_channel_adds_its_section_and_the_volume_sentence_and_nothing_else() {
    let without = contract(&help_channels(), &help_cues());
    let with = contract(
        &ContractChannels {
            announcements: Some("brenn:pod.announce".into()),
            ..help_channels()
        },
        &help_cues(),
    );
    let section = announcements_section();
    assert!(section.contains("publish it on the channel `brenn:pod.announce`"));
    assert!(section.contains("never on `brenn:pod.speak`"));
    let sentence = "An announcement answers no utterance: the automatic adjustment moves it by the\n\
                    room's level as the pod last heard it when it comes to speak the announcement,\n\
                    read as `ambient` is.\n";
    assert_eq!(
        with.replacen(&section, "", 1).replacen(sentence, "", 1),
        without
    );
    assert!(with.find("# Volume") < with.find("# Announcements"));
}

#[test]
fn the_announcements_section_says_what_befalls_an_announcement() {
    let section = announcements_section();
    for needle in [
        // A reply for no turn is dropped, said where unasked speech is sent.
        "A message published\non `brenn:pod.speak` when no turn is pending is dropped and never spoken.",
        "Do not start it with\n`<reply/>`",
        "`<volume/>` works in it as in a reply, and\nso does `<listen/>`",
        "the pod\nkeeps the microphone open so the person can answer without the wake word",
        "what they say arrives as an utterance like any other.",
        "so it does not listen before it has heard one, nor when\nsomeone is already talking to it.",
        "`<continued/>` does nothing there: an\nannouncement is one message.",
        "so it may wait",
        "A few may wait; one more beyond those is dropped, and one\nthat waits past its \
         lifetime is dropped.",
        "One published while the pod is not\nconnected is spoken when the pod is back if \
         it is still within its lifetime.",
        "cut it off with the wake word",
    ] {
        assert!(section.contains(needle), "{needle:?} in {section}");
    }
    for gone in [
        "not connected is never spoken",
        "connected is never spoken",
        "Nothing is sent back",
        "`dropped`",
    ] {
        assert!(!section.contains(gone), "{gone:?} in {section}");
    }
}

fn help_with_reports(reports: bool) -> String {
    contract(
        &ContractChannels {
            announcements: Some("brenn:pod.announce".into()),
            ..help_channels()
        },
        &ContractTerms {
            reports,
            ..help_cues()
        },
    )
}

#[test]
fn the_lifetime_marker_is_stated_with_the_callers_default_and_limit() {
    let help = contract(
        &help_channels(),
        &ContractTerms {
            lifetime_s: 45,
            most_lifetime_s: 600,
            ..help_cues()
        },
    );
    for needle in [
        "<lifetime s=\"N\"/>      how long this message stays worth acting on, in\n\
         \x20                        whole seconds from when you publish it (from its\n\
         \x20                        release, for one you scheduled).",
        "Without it a\n                         message lives 45 seconds; the pod honours\n\
         \x20                        at most 600.",
        "A message that reaches\n                         the pod older than that is not spoken.",
    ] {
        assert!(help.contains(needle), "{needle:?} in {help}");
    }
}

/// The text the reports add, each piece of it absent without them.
const REPORTS_TEXT: [&str; 24] = [
    "`{\"type\": \"dropped\", ...}` — the pod did not act on a message you published",
    "though it applied the\nmessage's volume settings all the same.",
    "message_id   the id the bus gave the message when you published it.",
    "a UTC time with milliseconds, such as\n               `2026-12-07T23:41:05.123Z`.",
    "`expired`: the pod could not act on it in time, and did not.",
    "`replayed`: the pod had just started and cannot tell whether it\n               \
     said this before it restarted; `age_ms` against `lifetime_s`\n               \
     says whether it is still worth saying.",
    "`backlogged`: too many announcements were waiting.",
    "Publish the message again if it is still worth saying. Never reply to this\n\
     message on `brenn:pod.speak`.",
    "A reply is spoken only while the turn it names is\nwaiting for it, and no turn the \
     pod had before it restarted is.",
    "A reply\npublished again after its turn stopped waiting is dropped, and no `dropped`\n\
     message comes for it.",
    "`{\"type\": \"missed\", ...}` — messages you published may never have reached the\npod.",
    "`beyond_retained`",
    "`epoch_changed`",
    "`window_full`",
    "`overflow`: see below.",
    "lost         for `overflow` only: how many messages the bus dropped.",
    "messages published on that channel between\n`after` and `before` may never have \
     reached the pod, and no `dropped` message\ncomes for them",
    "the absence of a `dropped` message is\nno proof that a message was spoken.",
    "For `overflow`, the pod was connected, and the bus dropped messages on that\n\
     channel before the pod took them. `lost` is how many, by the bus's count.",
    "None\nof them reached the pod: none was spoken, no setting a marker in them carried\n\
     was applied, and no `dropped` message comes for any of them.",
    "any standing setting you still\nwant.",
    "`{\"type\": \"restarted\", \"pod\": \"...\", \"room\": \"...\"}` — the pod started.",
    "the bus handed it only\nthe newest few messages of each channel. The next \
     utterance's `volume` object\nsays where it stands.",
    "A restart is told to you as a `restarted` message.",
];

/// What the reports add, where the caller takes announcements, of where a
/// reply still worth saying can go.
const ANNOUNCED_REPLY: &str = "message comes for it.\nWhat of such a reply is still worth saying \
                               can be published on `brenn:pod.announce`,\nas an announcement.";

#[test]
fn a_reply_still_worth_saying_is_pointed_at_announcements_only_where_there_are_some() {
    let without_announcements = contract(
        &help_channels(),
        &ContractTerms {
            reports: true,
            ..help_cues()
        },
    );
    for needle in REPORTS_TEXT {
        assert!(
            without_announcements.contains(needle),
            "{needle:?} in {without_announcements}"
        );
    }
    assert!(
        without_announcements.contains("message comes for it.\n\n`{\"type\": \"missed\""),
        "{without_announcements}"
    );
    assert!(
        !without_announcements.contains("as an announcement"),
        "{without_announcements}"
    );
}

#[test]
fn the_reports_are_stated_where_the_caller_sends_them_and_not_otherwise() {
    let with = help_with_reports(true);
    for needle in REPORTS_TEXT {
        assert!(with.contains(needle), "{needle:?} in {with}");
    }
    let section = &with[with.find("# Announcements").expect("the section")..];
    assert!(
        section.contains(
            "When one is not spoken because it was too old, possibly\nreplayed or one too \
             many, a `dropped` message says so; nothing is sent back\nfor one cut off or lost \
             at the loudspeaker."
        ),
        "{section}"
    );
    let arrives = with.find("# What arrives").expect("what arrives");
    let interrupted = with.find("# The `interrupted` object").expect("the object");
    for needle in ["\"dropped\"", "\"missed\"", "\"restarted\""] {
        let at = with.find(needle).expect(needle);
        assert!(arrives < at && at < interrupted, "{needle} in {with}");
    }

    assert!(with.contains(ANNOUNCED_REPLY), "{with}");

    let without = help_with_reports(false);
    for needle in REPORTS_TEXT {
        assert!(!without.contains(needle), "{needle:?} in {without}");
    }
    assert!(!without.contains(ANNOUNCED_REPLY), "{without}");
    for absent in ["`dropped`", "`missed`", "`restarted`", "\"dropped\""] {
        assert!(!without.contains(absent), "{absent:?} in {without}");
    }
}

#[test]
fn the_volume_section_says_standing_attributes_take_effect_when_read_and_the_later_stands() {
    for reports in [false, true] {
        let help = help_with_reports(reports);
        assert!(
            help.contains(
                "A\nmarker's standing attributes (all but `db`) take effect when the pod reads \
                 the\nmessage, whether or not and whenever it is spoken. Of two messages that \
                 set the\nsame attribute, the one published later stands"
            ),
            "{help}"
        );
    }
}

#[test]
fn a_contract_with_no_announcements_channel_says_nothing_of_them() {
    let help = contract(&help_channels(), &help_cues());
    assert!(!help.contains("nnouncement"), "{help}");
}

#[test]
fn an_announcement_body_is_read_as_a_reply_body() {
    let reply = read_reply("<volume db=\"-6\"/>Dinner is ready.<continued/><listen/>");
    assert_eq!(reply.answers(), Answers::Unnamed);
    assert_eq!(reply.speech, "Dinner is ready.");
    assert!(reply.volume().is_some());
    assert!(reply.continued());
    assert!(reply.listen());
    assert_eq!(reply.unknown().count(), 0);
}

#[test]
fn a_turn_ref_accepts_and_refuses_at_its_bounds() {
    for token in [
        "7",
        "41",
        "a",
        "turn-7.b_C",
        &"x".repeat(MAX_TURN_REF_BYTES),
    ] {
        assert_eq!(turn(token).as_str(), token);
    }
    for token in [
        "",
        &"x".repeat(MAX_TURN_REF_BYTES + 1),
        "a b",
        "a/b",
        "41\"",
        "é",
        " 41",
    ] {
        assert_eq!(
            TurnRef::new(token),
            Err(Invalid::Turn {
                token: token.into()
            }),
            "{token:?}"
        );
    }
}

#[test]
fn to_reads_a_non_numeric_token() {
    assert_eq!(tags("<reply to=\"abc\"/>Hello."), vec![reply_to("abc")]);
    assert_eq!(
        tags("<reply to='turn-7.b_C'/>Hello."),
        vec![reply_to("turn-7.b_C")]
    );
}

#[test]
fn tokens_are_compared_as_text() {
    let reply = read_reply("<reply to=\"041\"/>Hi.");
    assert_eq!(reply.answers(), Answers::Named(&turn("041")));
    assert_ne!(reply.answers(), Answers::Named(&turn("41")));
}

#[test]
fn an_utterance_with_no_volume_omits_the_field_and_the_document_its_section() {
    let body = parsed(&test_utterance("hello").render());
    assert!(body.get("volume").is_none(), "{body}");
    assert!(body.get("level").is_none(), "{body}");

    let help = contract(
        &help_channels(),
        &ContractTerms {
            volume: None,
            ..help_cues()
        },
    );
    for absent in ["# Volume", "<volume", "`volume` object", "`level` object"] {
        assert!(!help.contains(absent), "help text names {absent:?}");
    }
    assert!(help.contains("# Remember that STT is imperfect"));
}

#[test]
fn a_non_finite_number_is_refused() {
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert_eq!(
            test_utterance("hi").with_volume(VolumeState {
                held_db: bad,
                ..volume_state()
            }),
            Err(Invalid::NonFinite {
                field: "volume.held_db"
            })
        );
        assert_eq!(
            test_utterance("hi").with_volume(VolumeState {
                max_db: bad,
                ..volume_state()
            }),
            Err(Invalid::NonFinite {
                field: "volume.max_db"
            })
        );
        let level = Level {
            speech_dbfs: Some(bad),
            ambient: None,
            source: LevelSource::Beam,
            room: RoomSurvey::default(),
        };
        assert_eq!(
            test_utterance("hi").with_level(level),
            Err(Invalid::NonFinite {
                field: "level.speech_dbfs"
            })
        );
        assert_eq!(
            test_utterance("hi").with_level(Level {
                speech_dbfs: None,
                ambient: Some(Ambient {
                    dbfs: bad,
                    blocks: 1,
                    age_ms: 0,
                    carried: false,
                }),
                ..level
            }),
            Err(Invalid::NonFinite {
                field: "level.ambient.dbfs"
            })
        );
        assert_eq!(
            ContractVolume::new(
                -24.0,
                3.0,
                true,
                bad,
                -40.0,
                -9.0,
                6.0,
                ContractLevels::Carried
            ),
            Err(Invalid::NonFinite { field: "k_ambient" })
        );
    }
}

#[test]
fn an_empty_text_is_refused() {
    for text in ["", " ", "\n\t "] {
        assert_eq!(
            Utterance::new(turn("1"), "pod-x", "kitchen", text),
            Err(Invalid::EmptyText),
            "{text:?}"
        );
    }
}

#[test]
fn the_accessors_state_what_a_reply_asked_for() {
    let reply = read_reply(
        "<reply/><reply to=\"9\"/>One<pose name=\"peek\"/> two<x/><volume db=\"-3\"/>\
         <motion name=\"nod\"/><continued/><listen/><y>",
    );
    assert_eq!(reply.speech, "One two");
    assert_eq!(reply.answers(), Answers::Named(&turn("9")));
    assert!(reply.continued());
    assert!(reply.listen());
    assert_eq!(
        reply.cues().map(|c| c.name.as_str()).collect::<Vec<_>>(),
        ["peek", "nod"]
    );
    assert_eq!(reply.volume().and_then(|v| v.db), Some(-3.0));
    assert_eq!(reply.unknown().collect::<Vec<_>>(), ["<x/>", "<y>"]);

    let plain = read_reply("<reply to=\"a b\"/>Hi.");
    assert_eq!(plain.answers(), Answers::Unnamed);
    assert!(!plain.continued());
    assert!(!plain.listen());
    assert_eq!(plain.cues().count(), 0);
    assert_eq!(plain.volume(), None);
}

/// `value` saved by `save` and read back by `restore`, with every byte read.
fn round_trip<T>(
    value: &T,
    save: impl Fn(&T, &mut brenn_stage::saved::Put<'_>),
    restore: impl Fn(&mut brenn_stage::saved::Take<'_>) -> Result<T, brenn_stage::saved::Refused>,
) -> T {
    let mut bytes = Vec::new();
    save(value, &mut brenn_stage::saved::Put::new(&mut bytes));
    let mut take = brenn_stage::saved::Take::new(&bytes);
    let back = restore(&mut take).expect("restored");
    take.finish().expect("every byte read");
    back
}

#[test]
fn saved_values_read_back_equal() {
    let token = turn("t-41");
    assert_eq!(round_trip(&token, TurnRef::save, TurnRef::restore), token);
    for estimate in [
        cut("7", Some("one two three four"), 500, 1000),
        cut("7", None, 0, 1000),
    ] {
        assert_eq!(
            round_trip(&estimate, Interrupted::save, Interrupted::restore),
            estimate
        );
    }
    let reply = read_reply(
        "<reply to=\"t-9\"/>Héllo<pose name=\"peek\" speed=\"1.5\"/> there<x/>\
         <volume db=\"-3\" hold=\"-6\" auto=\"off\" k_ambient=\"0.5\" ambient_ref=\"-40\" \
         min=\"-9\" max=\"3\"/><motion name=\"nod\"/><continued/><listen/><reply/><y>",
    );
    assert_eq!(reply.marks.len(), 9);
    assert_eq!(round_trip(&reply, Reply::save, Reply::restore), reply);
    for body in ["Go on.<barge speech=\"cut\"/>", "<barge speech='off'/>"] {
        let reply = read_reply(body);
        assert!(reply.barge().is_some(), "{body}");
        assert_eq!(round_trip(&reply, Reply::save, Reply::restore), reply);
    }
    for speech in [BargeSpeech::Off, BargeSpeech::Cut] {
        assert_eq!(
            round_trip(
                &speech,
                |speech, put| speech.save(put),
                BargeSpeech::restore
            ),
            speech
        );
    }
    let empty = read_reply("");
    assert_eq!(round_trip(&empty, Reply::save, Reply::restore), empty);
    for level in [
        Level {
            speech_dbfs: Some(-27.5),
            ambient: Some(Ambient {
                dbfs: -58.25,
                blocks: 100,
                age_ms: 300,
                carried: true,
            }),
            source: LevelSource::RawMic,
            room: RoomSurvey {
                held: 140,
                playing: 30,
                addressed: 8,
                dead: u16::MAX,
            },
        },
        Level {
            speech_dbfs: None,
            ambient: None,
            source: LevelSource::Beam,
            room: RoomSurvey::default(),
        },
    ] {
        assert_eq!(round_trip(&level, Level::save, Level::restore), level);
    }
}

#[test]
fn saved_values_never_read_are_refused_consuming_nothing() {
    use brenn_stage::saved::{Put, Refused, Take};

    let refused = |bytes: &[u8], restore: &dyn Fn(&mut Take<'_>) -> Result<(), Refused>| {
        let mut take = Take::new(bytes);
        let refusal = restore(&mut take).expect_err("refused");
        assert_eq!(take.left(), bytes.len(), "a refusal consumes nothing");
        refusal
    };
    let as_turn = |take: &mut Take<'_>| TurnRef::restore(take).map(drop);
    let as_reply = |take: &mut Take<'_>| Reply::restore(take).map(drop);

    let mut bad_token = Vec::new();
    Put::new(&mut bad_token).bytes(b"a b");
    assert_eq!(
        refused(&bad_token, &as_turn),
        Refused::Value { what: "turn token" }
    );

    let mut bytes = Vec::new();
    read_reply("Hi <listen/>there").save(&mut Put::new(&mut bytes));
    // Cut inside the speech.
    let short = &bytes[..10];
    assert!(matches!(refused(short, &as_reply), Refused::Short { .. }));

    // A mark placed inside a character of the speech.
    let mut inside = Vec::new();
    let mut put = Put::new(&mut inside);
    put.bytes("é".as_bytes());
    put.usize(1);
    put.usize(1);
    put.u8(1);
    assert_eq!(
        refused(&inside, &as_reply),
        Refused::Value {
            what: "mark's offset"
        }
    );

    // A volume mark with no attribute, and a cue with no name.
    let mut silent = Vec::new();
    let mut put = Put::new(&mut silent);
    put.bytes(b"");
    put.usize(1);
    put.usize(0);
    put.u8(4);
    for _ in 0..2 {
        put.bool(false);
        put.f32(0.0);
    }
    put.u8(0);
    for _ in 0..4 {
        put.bool(false);
        put.f32(0.0);
    }
    assert_eq!(
        refused(&silent, &as_reply),
        Refused::Value {
            what: "volume mark"
        }
    );
    let mut nameless = Vec::new();
    let mut put = Put::new(&mut nameless);
    put.bytes(b"");
    put.usize(1);
    put.usize(0);
    put.u8(3);
    put.u8(0);
    put.bytes(b" ");
    put.bool(false);
    put.f64(0.0);
    assert_eq!(
        refused(&nameless, &as_reply),
        Refused::Value { what: "cue" }
    );

    // A mark's tag past the last kind.
    let mut untagged = Vec::new();
    let mut put = Put::new(&mut untagged);
    put.bytes(b"");
    put.usize(1);
    put.usize(0);
    put.u8(8);
    assert_eq!(
        refused(&untagged, &as_reply),
        Refused::Value { what: "mark" }
    );

    // A barge mark's value past the last.
    let mut unvalued = Vec::new();
    let mut put = Put::new(&mut unvalued);
    put.bytes(b"");
    put.usize(1);
    put.usize(0);
    put.u8(6);
    put.u8(2);
    assert_eq!(
        refused(&unvalued, &as_reply),
        Refused::Value {
            what: "barge speech"
        }
    );
    let as_speech = |take: &mut Take<'_>| BargeSpeech::restore(take).map(drop);
    assert_eq!(
        refused(&[2], &as_speech),
        Refused::Value {
            what: "barge speech"
        }
    );

    // A count of marks the bytes cannot hold.
    let mut many = Vec::new();
    let mut put = Put::new(&mut many);
    put.bytes(b"");
    put.usize(usize::MAX);
    assert_eq!(
        refused(&many, &as_reply),
        Refused::Value {
            what: "reply's marks"
        }
    );

    let as_level = |take: &mut Take<'_>| Level::restore(take).map(drop);
    let level = |speech: f32, ambient: f32, source: u8, held: u32| {
        let mut bytes = Vec::new();
        let mut put = Put::new(&mut bytes);
        put.option(Some(speech), Put::f32);
        put.option(Some(ambient), |put, dbfs| {
            put.f32(dbfs);
            put.u32(1);
            put.u32(0);
            put.bool(false);
        });
        put.u8(source);
        for count in [held, 0, 0, 0] {
            put.u32(count);
        }
        bytes
    };
    let good = level(-30.0, -60.0, 0, 1);
    Level::restore(&mut Take::new(&good)).expect("the good level restores");
    for bytes in [
        level(f32::NAN, -60.0, 0, 1),
        level(-30.0, f32::INFINITY, 0, 1),
        level(-30.0, -60.0, 2, 1),
        level(-30.0, -60.0, 0, u32::from(u16::MAX) + 1),
    ] {
        assert_eq!(refused(&bytes, &as_level), Refused::Value { what: "level" });
    }
    assert!(matches!(
        refused(&good[..good.len() - 1], &as_level),
        Refused::Short { .. }
    ));
}

// --- lifetimes and acting ---

#[test]
fn a_lifetime_marker_is_read_in_each_quoting_with_and_without_the_slash() {
    for body in [
        "Soon.<lifetime s=\"90\"/>",
        "Soon.<lifetime s='90'/>",
        "Soon.<lifetime s=90>",
        "Soon.<lifetime  s = \"90\" />",
    ] {
        let reply = read_reply(body);
        assert_eq!(reply.speech, "Soon.", "{body}");
        assert_eq!(tags(body), vec![Mark::Lifetime { s: 90 }], "{body}");
        assert_eq!(reply.lifetime(), Some(90), "{body}");
    }
    assert_eq!(read_reply("No marker.").lifetime(), None);
}

#[test]
fn a_lifetime_that_is_not_whole_seconds_above_zero_is_unknown() {
    for body in [
        "<lifetime s=\"0\"/>",
        "<lifetime s=\"30s\"/>",
        "<lifetime s=\"1.5\"/>",
        "<lifetime s=\"-5\"/>",
        "<lifetime s=\"+5\"/>",
        "<lifetime s=\"\"/>",
        "<lifetime s=\"99999999999\"/>",
        "<lifetime/>",
        "<lifetime seconds=\"30\"/>",
    ] {
        assert_eq!(
            tags(body),
            vec![Mark::Unknown { raw: body.into() }],
            "{body}"
        );
        assert_eq!(read_reply(body).lifetime(), None, "{body}");
    }
}

#[test]
fn only_the_last_lifetime_marker_in_a_message_is_kept() {
    let reply = read_reply("<lifetime s=\"5\"/>Hi<lifetime s=\"60\"/><lifetime s=\"x\"/>");
    assert_eq!(
        tags("<lifetime s=\"5\"/>Hi<lifetime s=\"60\"/><lifetime s=\"x\"/>"),
        vec![
            Mark::Unknown {
                raw: "<lifetime s=\"5\"/>".into()
            },
            Mark::Lifetime { s: 60 },
            Mark::Unknown {
                raw: "<lifetime s=\"x\"/>".into()
            },
        ]
    );
    assert_eq!(reply.lifetime(), Some(60));
}

#[test]
fn a_message_acts_by_its_speech_or_a_mark_that_asks_for_something() {
    for body in [
        "Dinner is ready.",
        "<reply to=\"7\"/>",
        "<reply/>",
        "<continued/>",
        "<listen/>",
        "<pose name=\"peek\"/>",
        "<motion name=\"nod\"/>",
        "<barge speech=\"cut\"/>",
        "<volume db=\"-3\"/>",
        "<volume db=\"-3\" hold=\"-6\"/>",
        "<lifetime s=\"30\"/>Soon.",
    ] {
        assert!(read_reply(body).acts(), "{body}");
    }
    for body in [
        "",
        "  \n ",
        "<volume hold=\"-6\"/>",
        "<volume auto=\"on\" k_ambient=\"0.5\" ambient_ref=\"-40\" min=\"-9\" max=\"3\"/>",
        "<lifetime s=\"30\"/>",
        "<lifetime s=\"30\"/> <volume hold=\"-6\"/> ",
        "<x/><volume db=\"loud\"/>",
    ] {
        assert!(!read_reply(body).acts(), "{body:?}");
    }
}

#[test]
fn a_lifetime_mark_is_saved_and_one_of_zero_seconds_refused() {
    use brenn_stage::saved::{Put, Refused, Take};

    let reply = read_reply("<reply to=\"t-1\"/>Soon.<lifetime s=\"4294967295\"/>");
    assert_eq!(reply.lifetime(), Some(u32::MAX));
    assert_eq!(round_trip(&reply, Reply::save, Reply::restore), reply);

    let mut zero = Vec::new();
    let mut put = Put::new(&mut zero);
    put.str("Soon.");
    put.usize(1);
    put.usize(0);
    put.u8(7);
    put.u32(0);
    let mut take = Take::new(&zero);
    assert_eq!(
        Reply::restore(&mut take),
        Err(Refused::Value { what: "lifetime" })
    );
    assert_eq!(take.left(), zero.len());
}
