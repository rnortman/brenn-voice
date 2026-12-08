use std::time::Duration;

use brenn_stage::saved::{Put, Take};

use super::*;

const PUBLISHED: i64 = 1_796_686_865_123;

fn origin(body: &str) -> Origin {
    Origin {
        channel: "ephemeral:pod.announcements".to_owned(),
        message_id: "0b0e0000-0000-4000-8000-000000000001".to_owned(),
        published_unix_ms: PUBLISHED,
        released_unix_ms: None,
        body: body.to_owned(),
    }
}

fn dropped(body: &str, reason: DroppedReason, age_ms: u64, lifetime: Duration) -> Dropped {
    Dropped::new(
        "kitchen",
        "kitchen",
        Kind::Announcement,
        origin(body),
        reason,
        Duration::from_millis(age_ms),
        lifetime,
    )
}

#[test]
fn a_stamp_is_the_later_of_publish_and_release() {
    let mut message = origin("x");
    assert_eq!(message.stamp_unix_ms(), PUBLISHED);
    message.released_unix_ms = Some(PUBLISHED + 3_600_000);
    assert_eq!(message.stamp_unix_ms(), PUBLISHED + 3_600_000);
    message.released_unix_ms = Some(PUBLISHED - 1);
    assert_eq!(message.stamp_unix_ms(), PUBLISHED);
}

#[test]
fn a_dropped_report_is_rendered_byte_for_byte() {
    let report = dropped(
        "Dinner is ready.",
        DroppedReason::Expired,
        41_250,
        Duration::from_secs(30),
    );
    assert_eq!(
        report.render(),
        "{\"type\":\"dropped\",\"pod\":\"kitchen\",\"room\":\"kitchen\",\
         \"kind\":\"announcement\",\"channel\":\"ephemeral:pod.announcements\",\
         \"message_id\":\"0b0e0000-0000-4000-8000-000000000001\",\
         \"published\":\"2026-12-07T23:41:05.123Z\",\"reason\":\"expired\",\
         \"age_ms\":41250,\"lifetime_s\":30,\"text\":\"Dinner is ready.\"}"
    );
    let reply = Dropped::new(
        "pod-x",
        "hall",
        Kind::Reply,
        origin("<reply to=\"7\"/>Yes."),
        DroppedReason::Replayed,
        Duration::from_millis(1500),
        Duration::from_millis(2001),
    );
    let value: serde_json::Value = serde_json::from_str(&reply.render()).unwrap();
    assert_eq!(value["kind"], "reply");
    assert_eq!(value["reason"], "replayed");
    assert_eq!(value["lifetime_s"], 3, "rounded up");
    assert_eq!(value["text"], "<reply to=\"7\"/>Yes.");
    assert_eq!(value.get("cut"), None);
    let backlogged = dropped("x", DroppedReason::Backlogged, 0, Duration::from_secs(1));
    assert!(backlogged.render().contains("\"reason\":\"backlogged\""));
}

#[test]
fn a_lifetime_is_told_in_whole_seconds_rounded_up() {
    assert_eq!(lifetime_seconds(Duration::from_secs(30)), 30);
    assert_eq!(lifetime_seconds(Duration::from_millis(2001)), 3);
    assert_eq!(lifetime_seconds(Duration::from_nanos(1)), 1);
    assert_eq!(lifetime_seconds(Duration::ZERO), 0);
}

#[test]
fn a_long_body_is_cut_on_a_character_boundary_and_says_so() {
    let exact = "a".repeat(Dropped::MAX_TEXT_BYTES);
    let report = dropped(&exact, DroppedReason::Expired, 0, Duration::from_secs(1));
    let value: serde_json::Value = serde_json::from_str(&report.render()).unwrap();
    assert_eq!(value["text"], exact.as_str());
    assert_eq!(value.get("cut"), None);

    // 2047 bytes of ASCII and a two-byte character straddling the limit.
    let straddling = format!("{}é and more", "a".repeat(Dropped::MAX_TEXT_BYTES - 1));
    let report = dropped(
        &straddling,
        DroppedReason::Expired,
        0,
        Duration::from_secs(1),
    );
    let value: serde_json::Value = serde_json::from_str(&report.render()).unwrap();
    assert_eq!(
        value["text"],
        "a".repeat(Dropped::MAX_TEXT_BYTES - 1).as_str()
    );
    assert_eq!(value["cut"], true);
}

#[test]
fn only_a_replayed_message_past_its_lifetime_is_a_stale_replay() {
    let life = Duration::from_secs(30);
    assert!(dropped("x", DroppedReason::Replayed, 30_001, life).stale_replay());
    assert!(!dropped("x", DroppedReason::Replayed, 30_000, life).stale_replay());
    assert!(!dropped("x", DroppedReason::Expired, 90_000, life).stale_replay());
    assert!(!dropped("x", DroppedReason::Backlogged, 90_000, life).stale_replay());
}

#[test]
fn a_missed_report_is_rendered_byte_for_byte_and_omits_what_is_absent() {
    let report = Missed::new(
        "kitchen",
        "kitchen",
        Kind::Announcement,
        "ephemeral:pod.announcements",
        MissedCause::BeyondRetained,
        None,
        Some(1_796_685_160_007),
        Some(1_796_686_811_500),
    );
    assert_eq!(
        report.render(),
        "{\"type\":\"missed\",\"pod\":\"kitchen\",\"room\":\"kitchen\",\
         \"kind\":\"announcement\",\"channel\":\"ephemeral:pod.announcements\",\
         \"cause\":\"beyond_retained\",\"after\":\"2026-12-07T23:12:40.007Z\",\
         \"before\":\"2026-12-07T23:40:11.500Z\"}"
    );
    for (cause, name) in [
        (MissedCause::EpochChanged, "epoch_changed"),
        (MissedCause::WindowFull, "window_full"),
    ] {
        let report = Missed::new("p", "r", Kind::Reply, "c", cause, None, None, None);
        assert_eq!(
            report.render(),
            format!(
                "{{\"type\":\"missed\",\"pod\":\"p\",\"room\":\"r\",\"kind\":\"reply\",\
                 \"channel\":\"c\",\"cause\":\"{name}\"}}"
            )
        );
    }
}

#[test]
fn an_overflow_is_rendered_with_its_count_after_before() {
    let report = Missed::new(
        "kitchen",
        "kitchen",
        Kind::Reply,
        "ephemeral:pod.replies",
        MissedCause::Overflow,
        Some(5),
        Some(1_796_685_160_007),
        Some(1_796_685_161_310),
    );
    assert_eq!(
        report.render(),
        "{\"type\":\"missed\",\"pod\":\"kitchen\",\"room\":\"kitchen\",\
         \"kind\":\"reply\",\"channel\":\"ephemeral:pod.replies\",\
         \"cause\":\"overflow\",\"after\":\"2026-12-07T23:12:40.007Z\",\
         \"before\":\"2026-12-07T23:12:41.310Z\",\"lost\":5}"
    );
    let report = Missed::new(
        "p",
        "r",
        Kind::Announcement,
        "c",
        MissedCause::Overflow,
        Some(1),
        None,
        Some(0),
    );
    assert_eq!(
        report.render(),
        "{\"type\":\"missed\",\"pod\":\"p\",\"room\":\"r\",\"kind\":\"announcement\",\
         \"channel\":\"c\",\"cause\":\"overflow\",\
         \"before\":\"1970-01-01T00:00:00.000Z\",\"lost\":1}"
    );
}

#[test]
fn a_restarted_report_is_rendered_byte_for_byte() {
    let report = Restarted {
        pod: "kitchen".to_owned(),
        room: "kitchen".to_owned(),
    };
    assert_eq!(
        report.render(),
        "{\"type\":\"restarted\",\"pod\":\"kitchen\",\"room\":\"kitchen\"}"
    );
}

#[test]
fn every_instant_is_written_in_utc_with_milliseconds() {
    for (unix_ms, text) in [
        (0, "1970-01-01T00:00:00.000Z"),
        (951_782_400_000, "2000-02-29T00:00:00.000Z"),
        (1_709_164_799_999, "2024-02-28T23:59:59.999Z"),
        (1_709_251_199_999, "2024-02-29T23:59:59.999Z"),
        (1_735_689_599_999, "2024-12-31T23:59:59.999Z"),
        (1_735_689_600_000, "2025-01-01T00:00:00.000Z"),
        (-1, "1969-12-31T23:59:59.999Z"),
        (-86_400_000, "1969-12-31T00:00:00.000Z"),
        (-62_167_219_200_000, "0000-01-01T00:00:00.000Z"),
        (-62_167_219_200_001, "-0001-12-31T23:59:59.999Z"),
        (253_402_300_799_999, "9999-12-31T23:59:59.999Z"),
        (253_402_300_800_000, "+10000-01-01T00:00:00.000Z"),
        (i64::MIN, "-292275055-05-16T16:47:04.192Z"),
        (i64::MAX, "+292278994-08-17T07:12:55.807Z"),
    ] {
        assert_eq!(utc_instant(unix_ms), text, "{unix_ms}");
    }
}

#[test]
fn a_report_of_an_instant_outside_the_years_0000_to_9999_is_built_with_the_signed_year() {
    let mut far = origin("x");
    far.published_unix_ms = 253_402_300_800_000;
    let report = Dropped::new(
        "p",
        "r",
        Kind::Reply,
        far,
        DroppedReason::Replayed,
        Duration::ZERO,
        Duration::from_secs(1),
    );
    let value: serde_json::Value = serde_json::from_str(&report.render()).unwrap();
    assert_eq!(value["published"], "+10000-01-01T00:00:00.000Z");
    let report = Missed::new(
        "p",
        "r",
        Kind::Reply,
        "c",
        MissedCause::WindowFull,
        None,
        Some(-62_167_219_200_001),
        Some(i64::MAX),
    );
    assert_eq!(
        report.render(),
        "{\"type\":\"missed\",\"pod\":\"p\",\"room\":\"r\",\"kind\":\"reply\",\
         \"channel\":\"c\",\"cause\":\"window_full\",\
         \"after\":\"-0001-12-31T23:59:59.999Z\",\
         \"before\":\"+292278994-08-17T07:12:55.807Z\"}"
    );
}

#[test]
fn an_origin_is_saved_and_read_back() {
    let mut parked = origin("Héllo <lifetime s=\"60\"/>");
    parked.released_unix_ms = Some(-7);
    for value in [origin(""), parked] {
        let mut bytes = Vec::new();
        value.save(&mut Put::new(&mut bytes));
        let mut take = Take::new(&bytes);
        assert_eq!(Origin::restore(&mut take), Ok(value));
        take.finish().expect("every byte read");

        let mut short = Take::new(&bytes[..bytes.len() - 1]);
        assert!(Origin::restore(&mut short).is_err());
        assert_eq!(short.left(), bytes.len() - 1, "a refusal consumes nothing");
    }
}
