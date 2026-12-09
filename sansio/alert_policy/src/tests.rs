use super::*;

use source_failure::FailureKind;

const ORIGIN: &str = "flex_assistant, pod kitchen";

fn policy(repeat_after: Duration) -> Policy {
    Policy::new(Rules {
        origin: ORIGIN.to_owned(),
        repeat_after,
    })
    .unwrap()
}

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

fn failure(kind: FailureKind, detail: &str) -> Failure {
    Failure {
        kind,
        detail: detail.to_owned(),
    }
}

fn transcription() -> Trouble {
    Trouble::Transcription(failure(FailureKind::Unreachable, "connection refused"))
}

/// The one alert `trouble` raises on a fresh policy.
fn first(trouble: &Trouble) -> Told {
    policy(secs(60))
        .raise(trouble, secs(5))
        .expect("the trouble is raised")
}

fn body(detail: &str) -> String {
    format!("{ORIGIN}\n{detail}")
}

#[test]
fn a_transcription_is_a_transcriber_warning_named_by_its_kind() {
    let raise = first(&Trouble::Transcription(failure(
        FailureKind::TimedOut,
        "no answer in 20 s",
    )));
    assert_eq!(raise.kind, Kind::Transcriber);
    assert_eq!(raise.earlier, 0);
    assert_eq!(
        raise.alert,
        Alert {
            severity: Severity::Warning,
            title: "speech-to-text failed: timed_out".to_owned(),
            body: body("no answer in 20 s"),
        }
    );
}

#[test]
fn a_synthesis_is_a_synthesiser_warning_named_by_its_kind() {
    let raise = first(&Trouble::Synthesis(failure(
        FailureKind::Refused,
        "status 500: boom",
    )));
    assert_eq!(raise.kind, Kind::Synthesiser);
    assert_eq!(
        raise.alert,
        Alert {
            severity: Severity::Warning,
            title: "text-to-speech failed: refused".to_owned(),
            body: body("status 500: boom"),
        }
    );
}

#[test]
fn a_synthesis_of_the_wrong_shape_is_a_synthesiser_warning() {
    let raise = first(&Trouble::SynthesisShape {
        detail: "2 channels, the stream has 1".to_owned(),
    });
    assert_eq!(raise.kind, Kind::Synthesiser);
    assert_eq!(
        raise.alert,
        Alert {
            severity: Severity::Warning,
            title: "text-to-speech failed: shape".to_owned(),
            body: body("2 channels, the stream has 1"),
        }
    );
}

#[test]
fn each_stop_is_critical_and_says_why() {
    let cases = [
        (
            Trouble::BusEnded(End::CredentialRejected { status: 401 }),
            "stopping: the bus attachment ended",
            "the server rejected the credential with HTTP 401",
        ),
        (
            Trouble::PipelineEnded {
                detail: "the relay stalled".to_owned(),
            },
            "stopping: the turn pipeline ended",
            "the relay stalled",
        ),
        (
            Trouble::PlaybackDied {
                detail: "device unplugged".to_owned(),
            },
            "stopping: playback failed",
            "device unplugged",
        ),
        (
            Trouble::CaptureFailed {
                reason: "record_write_failed".to_owned(),
                detail: "no space left on device".to_owned(),
            },
            "stopping: capture failed: record_write_failed",
            "no space left on device",
        ),
        (
            Trouble::RoutingRefused {
                reason: "not_routable".to_owned(),
                detail: "card 2's device is not on USB".to_owned(),
            },
            "stopping: routing refused: not_routable",
            "card 2's device is not on USB",
        ),
        (
            Trouble::PlaybackRefused {
                reason: "mixer".to_owned(),
                detail: "PCM read back 3".to_owned(),
            },
            "stopping: playback failed: mixer",
            "PCM read back 3",
        ),
        (
            Trouble::FrontEndGivenUp {
                detail: "no block was taken".to_owned(),
            },
            "stopping: the front end did not keep up",
            "no block was taken",
        ),
        (
            Trouble::RoutingNotRestored {
                detail: "ROUTING NOT RESTORED: gone".to_owned(),
            },
            "stopping: the routing was not put back",
            "ROUTING NOT RESTORED: gone",
        ),
        (
            Trouble::Panicked {
                thread: Some("capture".to_owned()),
                location: Some("src/run.rs:3:5".to_owned()),
                message: Some("index out of bounds".to_owned()),
            },
            "stopping: a thread panicked",
            "thread \"capture\" panicked at src/run.rs:3:5: index out of bounds",
        ),
        (
            Trouble::Panicked {
                thread: None,
                location: None,
                message: None,
            },
            "stopping: a thread panicked",
            "an unnamed thread panicked; its message is not text",
        ),
        (
            Trouble::Stopped { status: 1 },
            "stopping: exit status 1",
            STOPPED_DETAIL,
        ),
    ];
    for (trouble, title, detail) in cases {
        let raise = first(&trouble);
        assert_eq!(raise.kind, Kind::Stop, "{trouble:?}");
        assert_eq!(raise.earlier, 0, "{trouble:?}");
        assert_eq!(
            raise.alert,
            Alert {
                severity: Severity::Critical,
                title: title.to_owned(),
                body: body(detail),
            },
            "{trouble:?}"
        );
    }
}

#[test]
fn a_stop_named_before_it_drops_the_bare_status() {
    let stops = [
        Trouble::BusEnded(End::Closed),
        Trouble::PipelineEnded {
            detail: "x".to_owned(),
        },
        Trouble::PlaybackDied {
            detail: "x".to_owned(),
        },
        Trouble::CaptureFailed {
            reason: "x".to_owned(),
            detail: "x".to_owned(),
        },
        Trouble::RoutingRefused {
            reason: "x".to_owned(),
            detail: "x".to_owned(),
        },
        Trouble::PlaybackRefused {
            reason: "x".to_owned(),
            detail: "x".to_owned(),
        },
        Trouble::FrontEndGivenUp {
            detail: "x".to_owned(),
        },
        Trouble::RoutingNotRestored {
            detail: "x".to_owned(),
        },
        Trouble::Panicked {
            thread: None,
            location: None,
            message: None,
        },
    ];
    for stop in stops {
        let mut policy = policy(secs(60));
        assert!(policy.raise(&stop, secs(1)).is_some(), "{stop:?}");
        assert_eq!(
            policy.take(&Trouble::Stopped { status: 1 }, secs(2)),
            None,
            "{stop:?}"
        );
    }
}

#[test]
fn stops_have_no_hold_down() {
    let mut policy = policy(secs(60));
    let ended = Trouble::PipelineEnded {
        detail: "x".to_owned(),
    };
    assert!(policy.raise(&ended, secs(1)).is_some());
    let raise = policy
        .raise(
            &Trouble::PlaybackDied {
                detail: "y".to_owned(),
            },
            secs(2),
        )
        .expect("a second stop is said");
    assert_eq!(raise.earlier, 0);
}

#[test]
fn a_kind_is_held_down_and_then_states_its_count() {
    let mut policy = policy(secs(60));
    assert!(policy.raise(&transcription(), secs(10)).is_some());
    assert_eq!(policy.raise(&transcription(), secs(11)), None);
    assert_eq!(policy.raise(&transcription(), secs(69)), None);
    let raise = policy
        .raise(&transcription(), secs(70))
        .expect("said at repeat_after");
    assert_eq!(raise.earlier, 2);
    assert_eq!(
        raise.alert.body,
        format!(
            "{ORIGIN}\nconnection refused\n2 more of this kind since the last alert were not alerted."
        )
    );
    // The count starts again from the alert just said.
    assert_eq!(policy.raise(&transcription(), secs(71)), None);
    let raise = policy.raise(&transcription(), secs(130)).unwrap();
    assert_eq!(raise.earlier, 1);
}

#[test]
fn kinds_do_not_hold_each_other_down() {
    let mut policy = policy(secs(60));
    assert!(policy.raise(&transcription(), secs(1)).is_some());
    let synthesis = Trouble::Synthesis(failure(FailureKind::Unreachable, "x"));
    assert!(policy.raise(&synthesis, secs(2)).is_some());
    policy.raise(&Trouble::BusDetached { detail: "x".into() }, secs(3));
    assert!(policy.raise(&Trouble::BusAttached, secs(4)).is_some());
}

#[test]
fn a_repeat_after_of_zero_says_every_trouble() {
    let mut policy = policy(Duration::ZERO);
    for _ in 0..3 {
        let raise = policy.raise(&transcription(), secs(1)).unwrap();
        assert_eq!(raise.earlier, 0);
    }
}

#[test]
fn an_unsent_alert_frees_its_kind_and_is_counted() {
    let mut policy = policy(secs(60));
    assert!(policy.raise(&transcription(), secs(1)).is_some());
    policy.unsent(Kind::Transcriber);
    let raise = policy
        .raise(&transcription(), secs(2))
        .expect("said again inside repeat_after");
    assert_eq!(raise.earlier, 1);
    assert!(
        raise
            .alert
            .body
            .ends_with("\n1 more of this kind since the last alert were not alerted.")
    );
    // Only the kind that went unsent is freed.
    let synthesis = Trouble::Synthesis(failure(FailureKind::Unreachable, "x"));
    assert!(policy.raise(&synthesis, secs(3)).is_some());
    // The unsent alert at 2 counted the one unsent at 1; both went unalerted.
    policy.unsent(Kind::Transcriber);
    assert_eq!(policy.raise(&transcription(), secs(4)).unwrap().earlier, 2);
    assert_eq!(policy.raise(&synthesis, secs(5)), None);
}

#[test]
fn an_unsent_alert_keeps_the_count_it_carried() {
    let mut policy = policy(secs(900));
    assert!(policy.raise(&transcription(), secs(0)).is_some());
    for at in [10, 200, 400, 600, 890] {
        assert_eq!(policy.raise(&transcription(), secs(at)), None);
    }
    let unsent = policy
        .raise(&transcription(), secs(905))
        .expect("said at repeat_after");
    assert_eq!(unsent.earlier, 5);
    policy.unsent(Kind::Transcriber);
    let raise = policy
        .raise(&transcription(), secs(906))
        .expect("said again after the unsent one");
    assert_eq!(raise.earlier, 6);
    assert!(
        raise
            .alert
            .body
            .ends_with("\n6 more of this kind since the last alert were not alerted.")
    );
    // Sent this time: the next one inside repeat_after is held and counted
    // from zero.
    assert_eq!(policy.raise(&transcription(), secs(907)), None);
    assert_eq!(
        policy.raise(&transcription(), secs(1806)).unwrap().earlier,
        1
    );
}

#[test]
fn an_attachment_with_no_loss_before_it_says_nothing() {
    let mut policy = policy(secs(60));
    assert_eq!(policy.take(&Trouble::BusAttached, secs(1)), None);
    assert_eq!(policy.take(&Trouble::BusAttached, secs(100)), None);
}

#[test]
fn a_loss_is_said_at_the_attachment_after_it_with_its_length() {
    let mut policy = policy(secs(60));
    let lost = Trouble::BusDetached {
        detail: "connection reset".to_owned(),
    };
    assert_eq!(
        policy.take(&lost, Duration::from_millis(10_500)),
        Some(Told {
            kind: Kind::Bus,
            alert: Alert {
                severity: Severity::Warning,
                title: "the bus was lost".to_owned(),
                body: body("connection reset"),
            },
            earlier: 0,
            not_raised: Some(NotRaised::AtNextAttach),
        })
    );
    let raise = policy
        .raise(&Trouble::BusAttached, Duration::from_millis(52_400))
        .expect("the loss is said");
    assert_eq!(raise.kind, Kind::Bus);
    assert_eq!(
        raise.alert,
        Alert {
            severity: Severity::Warning,
            title: "the bus was lost for 41 s".to_owned(),
            body: body("connection reset"),
        }
    );
    // The loss is spent: a second attachment says nothing.
    assert_eq!(policy.take(&Trouble::BusAttached, secs(500)), None);
}

#[test]
fn two_losses_before_one_attachment_are_timed_from_the_first() {
    let mut policy = policy(secs(60));
    let first = policy.take(
        &Trouble::BusDetached {
            detail: "first".to_owned(),
        },
        secs(10),
    );
    assert_eq!(first.unwrap().not_raised, Some(NotRaised::AtNextAttach));
    // The bus is still lost; the first loss's line said so.
    let second = policy.take(
        &Trouble::BusDetached {
            detail: "second".to_owned(),
        },
        secs(20),
    );
    assert_eq!(second, None);
    let raise = policy.raise(&Trouble::BusAttached, secs(30)).unwrap();
    assert_eq!(raise.alert.title, "the bus was lost for 20 s");
    assert_eq!(raise.alert.body, body("first"));
}

#[test]
fn a_flapping_bus_is_held_down() {
    let mut policy = policy(secs(60));
    let lost = Trouble::BusDetached {
        detail: "reset".to_owned(),
    };
    policy.raise(&lost, secs(1));
    assert!(policy.raise(&Trouble::BusAttached, secs(2)).is_some());
    policy.raise(&lost, secs(3));
    assert_eq!(policy.raise(&Trouble::BusAttached, secs(4)), None);
    policy.raise(&lost, secs(61));
    let raise = policy.raise(&Trouble::BusAttached, secs(63)).unwrap();
    assert_eq!(raise.title_and_earlier(), ("the bus was lost for 2 s", 1));
}

#[test]
fn a_blank_origin_is_refused() {
    for origin in ["", "  \t\n"] {
        let refused = Policy::new(Rules {
            origin: origin.to_owned(),
            repeat_after: secs(1),
        });
        assert_eq!(refused.err(), Some(InvalidRules::BlankOrigin));
    }
    assert_eq!(
        InvalidRules::BlankOrigin.to_string(),
        "an alert's origin must name someone"
    );
}

#[test]
fn kinds_are_named_for_their_lines() {
    assert_eq!(Kind::Transcriber.name(), "transcriber");
    assert_eq!(Kind::Synthesiser.name(), "synthesiser");
    assert_eq!(Kind::Bus.name(), "bus");
    assert_eq!(Kind::Brain.name(), "brain");
    assert_eq!(Kind::FrontEnd.name(), "front_end");
    assert_eq!(Kind::Capture.name(), "capture");
    assert_eq!(Kind::Stdout.name(), "stdout");
    assert_eq!(Kind::Playback.name(), "playback");
    assert_eq!(Kind::Checkpoint.name(), "checkpoint");
    assert_eq!(Kind::ChipState.name(), "chip_state");
    assert_eq!(Kind::Stop.name(), "stop");
}

#[test]
fn publishes_are_named_for_their_titles() {
    let names = [
        (Published::Utterance, "utterance"),
        (Published::Wake, "wake"),
        (Published::Interruption, "interruption"),
        (Published::Dropped, "dropped"),
        (Published::Missed, "missed"),
        (Published::Command, "command"),
        (Published::Contract, "contract"),
        (Published::Restarted, "restarted"),
    ];
    for (what, name) in names {
        assert_eq!(what.name(), name);
    }
}

#[test]
fn each_kind_has_its_class() {
    let classes = [
        (Kind::Transcriber, Class::HeldDown),
        (Kind::Synthesiser, Class::HeldDown),
        (Kind::Bus, Class::HeldDown),
        (Kind::Brain, Class::HeldDown),
        (Kind::FrontEnd, Class::OncePerRun),
        (Kind::Capture, Class::OncePerRun),
        (Kind::Stdout, Class::OncePerRun),
        (Kind::Playback, Class::OncePerRun),
        (Kind::Checkpoint, Class::OncePerRun),
        (Kind::ChipState, Class::OncePerRun),
        (Kind::Stop, Class::Always),
    ];
    for (kind, class) in classes {
        assert_eq!(kind.class(), class, "{kind:?}");
    }
}

#[test]
fn reasons_not_raised_are_named_for_their_lines() {
    assert_eq!(NotRaised::HeldDown.name(), "held_down");
    assert_eq!(NotRaised::OncePerRun.name(), "once_per_run");
    assert_eq!(NotRaised::AtNextAttach.name(), "at_next_attach");
}

#[test]
fn a_trouble_inside_the_hold_down_is_told_held_down_with_the_body_it_would_have() {
    let mut policy = policy(secs(60));
    assert_eq!(
        policy.take(&transcription(), secs(10)).unwrap().not_raised,
        None
    );
    let held = policy.take(&transcription(), secs(11)).unwrap();
    assert_eq!(held.not_raised, Some(NotRaised::HeldDown));
    assert_eq!(held.kind, Kind::Transcriber);
    assert_eq!(held.earlier, 0);
    assert_eq!(held.alert.title, "speech-to-text failed: unreachable");
    assert_eq!(held.alert.body, body("connection refused"));
    let held = policy.take(&transcription(), secs(12)).unwrap();
    assert_eq!(held.not_raised, Some(NotRaised::HeldDown));
    assert_eq!(held.earlier, 1);
    // The two held are counted on the next alert raised.
    let raised = policy.take(&transcription(), secs(70)).unwrap();
    assert_eq!((raised.not_raised, raised.earlier), (None, 2));
}

fn dropped(at_frame: u64) -> Trouble {
    Trouble::FrontEndDropped {
        since_frame: at_frame - 160_000,
        at_frame,
        blocks_queue_full: 3,
        blocks_catching_up: 12,
        frames: 4_800,
    }
}

#[test]
fn a_front_end_that_dropped_audio_is_a_front_end_warning_with_its_figures() {
    let raise = first(&dropped(320_000));
    assert_eq!(raise.kind, Kind::FrontEnd);
    assert_eq!(raise.earlier, 0);
    assert_eq!(
        raise.alert,
        Alert {
            severity: Severity::Warning,
            title: "the front end dropped audio".to_owned(),
            body: format!(
                "{ORIGIN}\n15 blocks, 4800 frames, dropped between capture frames 160000 and \
                 320000: 3 with the queue full, 12 while catching up. The front end is not \
                 keeping up with the capture.\n{ONCE_PER_RUN}"
            ),
        }
    );
}

#[test]
fn a_capture_that_lost_audio_is_a_capture_warning_with_its_figures() {
    let raise = first(&Trouble::CaptureGaps {
        since_frame: 16_000,
        at_frame: 176_000,
        gaps: 2,
    });
    assert_eq!(raise.kind, Kind::Capture);
    assert_eq!(
        raise.alert,
        Alert {
            severity: Severity::Warning,
            title: "the capture lost audio".to_owned(),
            body: format!(
                "{ORIGIN}\n2 gaps between capture frames 16000 and 176000; each is a \
                 capture_gap line.\n{ONCE_PER_RUN}"
            ),
        }
    );
}

#[test]
fn a_once_per_run_kind_is_raised_once_whatever_repeat_after_is() {
    let gaps = |at_frame| Trouble::CaptureGaps {
        since_frame: 0,
        at_frame,
        gaps: 1,
    };
    for repeat_after in [Duration::ZERO, secs(60)] {
        for trouble in [dropped as fn(u64) -> Trouble, gaps] {
            let mut policy = policy(repeat_after);
            assert_eq!(
                policy.take(&trouble(160_000), secs(1)).unwrap().not_raised,
                None
            );
            for (n, at) in [(0, secs(2)), (1, secs(3_600)), (2, secs(86_400))] {
                let told = policy.take(&trouble(320_000), at).unwrap();
                assert_eq!(told.not_raised, Some(NotRaised::OncePerRun), "{told:?}");
                assert_eq!(told.earlier, n, "{told:?}");
                assert!(told.alert.body.ends_with(ONCE_PER_RUN), "{told:?}");
            }
        }
    }
}

#[test]
fn a_once_per_run_alert_not_sent_is_raised_again_with_its_count() {
    let mut policy = policy(secs(60));
    assert_eq!(
        policy.take(&dropped(160_000), secs(1)).unwrap().not_raised,
        None
    );
    policy.unsent(Kind::FrontEnd);
    let again = policy.take(&dropped(320_000), secs(11)).unwrap();
    assert_eq!((again.not_raised, again.earlier), (None, 1));
    assert!(again.alert.body.ends_with(&format!(
        "\n1 more of this kind since the last alert were not alerted.\n{ONCE_PER_RUN}"
    )));
    // Sent this time: the next is not raised.
    assert_eq!(
        policy.take(&dropped(480_000), secs(21)).unwrap().not_raised,
        Some(NotRaised::OncePerRun)
    );
    // The front end's limit holds nothing of the capture's.
    let gaps = Trouble::CaptureGaps {
        since_frame: 0,
        at_frame: 1,
        gaps: 1,
    };
    assert_eq!(policy.take(&gaps, secs(22)).unwrap().not_raised, None);
}

/// One trouble of each once-a-run kind part of the process's own upkeep.
fn upkeep() -> [Trouble; 4] {
    [
        Trouble::LinesLost {
            detail: "Broken pipe (os error 32)".to_owned(),
        },
        Trouble::PlaybackUnderrun {
            detail: "play 3 underran after 4800 frames taken; 1 underrun in the play".to_owned(),
        },
        Trouble::CheckpointFailed {
            file: "run-1-0002.state".to_owned(),
            detail: "No space left on device (os error 28)".to_owned(),
        },
        Trouble::ChipStateNotRead {
            detail: "the device's state could not be read: timed out".to_owned(),
        },
    ]
}

#[test]
fn the_process_s_upkeep_is_a_warning_of_its_own_kind_with_its_detail() {
    let expected = [
        (
            Kind::Stdout,
            "stdout can no longer be written",
            "Broken pipe (os error 32)",
        ),
        (
            Kind::Playback,
            "a reply underran",
            "play 3 underran after 4800 frames taken; 1 underrun in the play",
        ),
        (
            Kind::Checkpoint,
            "a checkpoint was not written",
            "run-1-0002.state: No space left on device (os error 28)",
        ),
        (
            Kind::ChipState,
            "the chip's state was not read",
            "the device's state could not be read: timed out",
        ),
    ];
    for (trouble, (kind, title, detail)) in upkeep().iter().zip(expected) {
        let told = first(trouble);
        assert_eq!(told.kind, kind);
        assert_eq!(
            told.alert,
            Alert {
                severity: Severity::Warning,
                title: title.to_owned(),
                body: format!("{}\n{ONCE_PER_RUN}", body(detail)),
            }
        );
    }
}

#[test]
fn each_kind_of_the_process_s_upkeep_is_raised_once_a_run_and_freed_when_unsent() {
    for repeat_after in [Duration::ZERO, secs(60)] {
        let mut policy = policy(repeat_after);
        for trouble in upkeep() {
            assert_eq!(policy.take(&trouble, secs(1)).unwrap().not_raised, None);
        }
        for trouble in upkeep() {
            let told = policy.take(&trouble, secs(3_600)).unwrap();
            assert_eq!(told.not_raised, Some(NotRaised::OncePerRun), "{told:?}");
            assert_eq!(told.earlier, 0, "{told:?}");
        }
        for trouble in upkeep() {
            let kind = policy.take(&trouble, secs(3_601)).unwrap().kind;
            policy.unsent(kind);
            let again = policy.take(&trouble, secs(3_602)).unwrap();
            assert_eq!((again.not_raised, again.earlier), (None, 3), "{again:?}");
        }
    }
}

fn published(what: Published, may_have_landed: bool) -> Trouble {
    Trouble::BrainPublish {
        what,
        channel: "brain/kitchen/utterances".to_owned(),
        detail: "no live attachment".to_owned(),
        may_have_landed,
    }
}

#[test]
fn a_publish_to_the_brain_that_failed_states_what_the_channel_and_whether_it_may_have_landed() {
    let told = first(&published(Published::Utterance, false));
    assert_eq!(told.kind, Kind::Brain);
    assert_eq!(
        told.alert,
        Alert {
            severity: Severity::Warning,
            title: "publishing to the brain failed: utterance".to_owned(),
            body: body("on brain/kitchen/utterances: no live attachment; it did not land"),
        }
    );
    let told = first(&published(Published::Command, true));
    assert_eq!(
        told.alert.title,
        "publishing to the brain failed: command".to_owned()
    );
    assert!(
        told.alert.body.ends_with("; it may have landed"),
        "{told:?}"
    );
}

#[test]
fn a_subscription_refused_and_an_unknown_channel_are_brain_warnings() {
    let told = first(&Trouble::BrainSubscription {
        channel: "brain/kitchen/replies".to_owned(),
        detail: "the bus answered it unavailable or dropped it".to_owned(),
    });
    assert_eq!(told.kind, Kind::Brain);
    assert_eq!(
        told.alert,
        Alert {
            severity: Severity::Warning,
            title: "subscribing to the brain failed".to_owned(),
            body: body("on brain/kitchen/replies: the bus answered it unavailable or dropped it"),
        }
    );
    let told = first(&Trouble::BrainUnknownChannel {
        channel: "brain/hall/replies".to_owned(),
    });
    assert_eq!(told.kind, Kind::Brain);
    assert_eq!(
        told.alert,
        Alert {
            severity: Severity::Warning,
            title: "the bus named a channel no route holds".to_owned(),
            body: body("the channel: brain/hall/replies"),
        }
    );
}

#[test]
fn the_brain_s_three_troubles_share_one_hold_down() {
    let mut policy = policy(secs(60));
    assert_eq!(
        policy
            .take(&published(Published::Wake, false), secs(1))
            .unwrap()
            .not_raised,
        None
    );
    let subscription = Trouble::BrainSubscription {
        channel: "brain/kitchen/replies".to_owned(),
        detail: "refused".to_owned(),
    };
    let unknown = Trouble::BrainUnknownChannel {
        channel: "brain/hall/replies".to_owned(),
    };
    for (n, trouble) in [subscription, unknown].iter().enumerate() {
        let told = policy.take(trouble, secs(2)).unwrap();
        assert_eq!(told.not_raised, Some(NotRaised::HeldDown), "{told:?}");
        assert_eq!(told.earlier, n as u32, "{told:?}");
    }
    let told = policy
        .raise(&published(Published::Contract, false), secs(61))
        .unwrap();
    assert_eq!(
        told.title_and_earlier(),
        ("publishing to the brain failed: contract", 2)
    );
    // The bus's own hold-down is another kind's.
    assert_eq!(
        policy
            .take(
                &Trouble::BusDetached {
                    detail: "gone".to_owned()
                },
                secs(62)
            )
            .unwrap()
            .not_raised,
        Some(NotRaised::AtNextAttach)
    );
    assert_eq!(
        policy.raise(&Trouble::BusAttached, secs(63)).unwrap().kind,
        Kind::Bus
    );
}

impl Policy {
    /// [`Policy::take`], answering only a trouble that is raised.
    fn raise(&mut self, trouble: &Trouble, now: Duration) -> Option<Told> {
        self.take(trouble, now)
            .filter(|told| told.not_raised.is_none())
    }
}

impl Told {
    fn title_and_earlier(&self) -> (&str, u32) {
        (&self.alert.title, self.earlier)
    }
}
