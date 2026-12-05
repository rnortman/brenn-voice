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

/// The one raise `trouble` makes on a fresh policy.
fn first(trouble: &Trouble) -> Raise {
    policy(secs(60))
        .take(trouble, secs(5))
        .expect("the trouble is said")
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
    ];
    for stop in stops {
        let mut policy = policy(secs(60));
        assert!(policy.take(&stop, secs(1)).is_some(), "{stop:?}");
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
    assert!(policy.take(&ended, secs(1)).is_some());
    let raise = policy
        .take(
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
    assert!(policy.take(&transcription(), secs(10)).is_some());
    assert_eq!(policy.take(&transcription(), secs(11)), None);
    assert_eq!(policy.take(&transcription(), secs(69)), None);
    let raise = policy
        .take(&transcription(), secs(70))
        .expect("said at repeat_after");
    assert_eq!(raise.earlier, 2);
    assert_eq!(
        raise.alert.body,
        format!(
            "{ORIGIN}\nconnection refused\n2 more of this kind since the last alert were not alerted."
        )
    );
    // The count starts again from the alert just said.
    assert_eq!(policy.take(&transcription(), secs(71)), None);
    let raise = policy.take(&transcription(), secs(130)).unwrap();
    assert_eq!(raise.earlier, 1);
}

#[test]
fn kinds_do_not_hold_each_other_down() {
    let mut policy = policy(secs(60));
    assert!(policy.take(&transcription(), secs(1)).is_some());
    let synthesis = Trouble::Synthesis(failure(FailureKind::Unreachable, "x"));
    assert!(policy.take(&synthesis, secs(2)).is_some());
    policy.take(&Trouble::BusDetached { detail: "x".into() }, secs(3));
    assert!(policy.take(&Trouble::BusAttached, secs(4)).is_some());
}

#[test]
fn a_repeat_after_of_zero_says_every_trouble() {
    let mut policy = policy(Duration::ZERO);
    for _ in 0..3 {
        let raise = policy.take(&transcription(), secs(1)).unwrap();
        assert_eq!(raise.earlier, 0);
    }
}

#[test]
fn an_unsent_alert_frees_its_kind_and_is_counted() {
    let mut policy = policy(secs(60));
    assert!(policy.take(&transcription(), secs(1)).is_some());
    policy.unsent(Kind::Transcriber);
    let raise = policy
        .take(&transcription(), secs(2))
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
    assert!(policy.take(&synthesis, secs(3)).is_some());
    // The unsent alert at 2 counted the one unsent at 1; both went unalerted.
    policy.unsent(Kind::Transcriber);
    assert_eq!(policy.take(&transcription(), secs(4)).unwrap().earlier, 2);
    assert_eq!(policy.take(&synthesis, secs(5)), None);
}

#[test]
fn an_unsent_alert_keeps_the_count_it_carried() {
    let mut policy = policy(secs(900));
    assert!(policy.take(&transcription(), secs(0)).is_some());
    for at in [10, 200, 400, 600, 890] {
        assert_eq!(policy.take(&transcription(), secs(at)), None);
    }
    let unsent = policy
        .take(&transcription(), secs(905))
        .expect("said at repeat_after");
    assert_eq!(unsent.earlier, 5);
    policy.unsent(Kind::Transcriber);
    let raise = policy
        .take(&transcription(), secs(906))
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
    assert_eq!(policy.take(&transcription(), secs(907)), None);
    assert_eq!(
        policy.take(&transcription(), secs(1806)).unwrap().earlier,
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
    assert_eq!(policy.take(&lost, Duration::from_millis(10_500)), None);
    let raise = policy
        .take(&Trouble::BusAttached, Duration::from_millis(52_400))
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
    policy.take(
        &Trouble::BusDetached {
            detail: "first".to_owned(),
        },
        secs(10),
    );
    policy.take(
        &Trouble::BusDetached {
            detail: "second".to_owned(),
        },
        secs(20),
    );
    let raise = policy.take(&Trouble::BusAttached, secs(30)).unwrap();
    assert_eq!(raise.alert.title, "the bus was lost for 20 s");
    assert_eq!(raise.alert.body, body("first"));
}

#[test]
fn a_flapping_bus_is_held_down() {
    let mut policy = policy(secs(60));
    let lost = Trouble::BusDetached {
        detail: "reset".to_owned(),
    };
    policy.take(&lost, secs(1));
    assert!(policy.take(&Trouble::BusAttached, secs(2)).is_some());
    policy.take(&lost, secs(3));
    assert_eq!(policy.take(&Trouble::BusAttached, secs(4)), None);
    policy.take(&lost, secs(61));
    let raise = policy.take(&Trouble::BusAttached, secs(63)).unwrap();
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
    assert_eq!(Kind::Stop.name(), "stop");
}

impl Raise {
    fn title_and_earlier(&self) -> (&str, u32) {
        (&self.alert.title, self.earlier)
    }
}
