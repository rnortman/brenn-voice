use super::*;

#[test]
fn may_have_landed_follows_the_table() {
    let end = End::Closed;
    for (failure, landed) in [
        (CallFailure::NotAttached, false),
        (CallFailure::Refused(Refusal::RateLimited), false),
        (
            CallFailure::Refused(Refusal::BodyTooLarge { len: 9, max: 8 }),
            false,
        ),
        (CallFailure::Refused(Refusal::Failed), false),
        (CallFailure::Refused(Refusal::TextOnlyChannel), false),
        (
            CallFailure::Misuse {
                detail: "held".to_string(),
            },
            false,
        ),
        (
            CallFailure::Lost {
                detail: "gone".to_string(),
            },
            true,
        ),
        (CallFailure::TimedOut, true),
        (CallFailure::Interrupted, true),
        (CallFailure::Ended(end), true),
        (
            CallFailure::Fault {
                detail: "odd".to_string(),
            },
            true,
        ),
    ] {
        assert_eq!(failure.may_have_landed(), landed, "{failure:?}");
    }
}

#[test]
fn check_channel_accepts_each_transportable_scheme() {
    for name in [
        "brenn:reachy00.in",
        "mqtt:home/kitchen",
        "webhook:doorbell",
        "ephemeral:scratch",
    ] {
        assert_eq!(check_channel(name), Ok(()), "{name}");
    }
}

#[test]
fn check_channel_refuses_each_bad_shape_naming_the_channel() {
    for (name, rule) in [
        ("reachy00.in", "no scheme"),
        (":reachy00.in", "empty scheme"),
        ("brenn:", "nothing after"),
        ("local:mine", "local:"),
        ("Brenn:x", "lowercase"),
        ("", "no scheme"),
    ] {
        let message = check_channel(name).expect_err(name);
        assert!(message.contains(&format!("{name:?}")), "{message}");
        assert!(message.contains(rule), "{name}: {message}");
    }
}

#[test]
fn refusal_texts_are_the_legacy_ones() {
    assert_eq!(
        Refusal::Failed.to_string(),
        "the peer accepted the frame but the publish failed"
    );
    assert_eq!(
        Refusal::RateLimited.to_string(),
        "the peer rate-limited the publish"
    );
    assert_eq!(
        CallFailure::Refused(Refusal::Failed).to_string(),
        "the peer accepted the frame but the publish failed"
    );
}
