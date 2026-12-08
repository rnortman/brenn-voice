use std::time::Duration;

use brain_codec::{
    Answers, Command, ContractTerms, DroppedReason, Interrupted, Interruption, Mark, TurnRef,
    Utterance, Wake,
};
use bus::{
    Body, CallFailure, Delivery, End, Event, Facts, Gap, Hold, Publish, Refusal, Resume,
    Subscribed, Urgency,
};

use super::*;

const ROUTE: &str = "pod";
const UTTERANCES: &str = "brenn:pod.utterances";
const REPLIES: &str = "brenn:pod.replies";
const WAKE: &str = "brenn:pod.wake";
const HELP: &str = "brenn:pod.help";
const ANNOUNCE: &str = "brenn:pod.announce";

const OTHER: &str = "den";
const OTHER_UTTERANCES: &str = "brenn:den.utterances";
const OTHER_REPLIES: &str = "brenn:den.replies";

fn channels(wake: bool, contract: bool) -> RouteChannels {
    RouteChannels {
        utterances: UTTERANCES.to_owned(),
        replies: REPLIES.to_owned(),
        wake: wake.then(|| WAKE.to_owned()),
        contract: contract.then(|| HELP.to_owned()),
        announcements: None,
    }
}

/// A route with no wake or contract channel that names an announcements
/// channel.
fn announcing() -> RouteChannels {
    RouteChannels {
        announcements: Some(ANNOUNCE.to_owned()),
        ..channels(false, false)
    }
}

fn other_channels() -> RouteChannels {
    RouteChannels {
        utterances: OTHER_UTTERANCES.to_owned(),
        replies: OTHER_REPLIES.to_owned(),
        wake: None,
        contract: None,
        announcements: None,
    }
}

fn terms() -> ContractTerms {
    ContractTerms {
        poses: Vec::new(),
        motions: Vec::new(),
        continued_wait_s: 12,
        lifetime_s: 30,
        most_lifetime_s: 300,
        reports: false,
        volume: None,
        barge: None,
    }
}

fn facts() -> Facts {
    Facts {
        session: "s-1".to_owned(),
        protocol: 6,
        max_body_bytes: 65_536,
        alert_granted: false,
    }
}

fn s(seconds: u64) -> Duration {
    Duration::from_secs(seconds)
}

fn turn(token: &str) -> TurnRef {
    TurnRef::new(token).expect("a token")
}

fn utterance(token: &str) -> Utterance {
    Utterance::new(turn(token), "pod", "kitchen", "what time is it").expect("an utterance")
}

fn wake() -> Wake {
    Wake {
        pod: "pod".to_owned(),
    }
}

fn interruption() -> Interruption {
    Interruption {
        pod: "pod".to_owned(),
        room: "kitchen".to_owned(),
        interrupted: Interrupted {
            turn: turn("7"),
            heard_ms: 500,
            total_ms: 2000,
            heard_text: None,
        },
    }
}

/// The publish time of every scripted delivery that states none.
const PUBLISHED: i64 = 1_700_000_000_000;

/// When every scripted delivery that states none is read: 40 ms after
/// [`PUBLISHED`].
const RECEIVED: i64 = PUBLISHED + 40;

/// The id [`delivery`] gives a message: equal channel, `seq` and body, equal
/// ids.
fn id_of(channel: &str, seq: u64, body: &Body) -> String {
    match body {
        Body::Text(text) => format!("{channel}/{seq}/{text}"),
        Body::Other { .. } => format!("{channel}/{seq}/other"),
    }
}

fn delivery(channel: &str, body: Body, seq: u64, dropped: u64) -> Event {
    Event::Delivery(Delivery {
        channel: channel.to_owned(),
        message_id: id_of(channel, seq, &body),
        body,
        sender: "system:harness".to_owned(),
        published_unix_ms: PUBLISHED,
        released_unix_ms: None,
        received_unix_ms: RECEIVED,
        seq,
        dropped,
    })
}

/// A text delivery of `body` with its id, `seq` and readings stated.
fn message(channel: &str, id: &str, seq: u64, body: &str, published: i64, received: i64) -> Event {
    Event::Delivery(Delivery {
        channel: channel.to_owned(),
        message_id: id.to_owned(),
        body: text(body),
        sender: "system:harness".to_owned(),
        published_unix_ms: published,
        released_unix_ms: None,
        received_unix_ms: received,
        seq,
        dropped: 0,
    })
}

/// The lifetimes every scripted link judges by: 30 s, at most 300 s.
fn lifetimes() -> Lifetimes {
    Lifetimes::new(s(30), s(300)).expect("valid lifetimes")
}

fn text(body: &str) -> Body {
    Body::Text(body.to_owned())
}

fn replies_hold(channel: &str) -> Hold {
    Hold {
        channel: channel.to_owned(),
        push_depth: 4,
        retain_depth: 0,
        resume: Resume::Resume,
    }
}

fn owned_routes(routes: Vec<(&str, RouteChannels)>) -> Vec<(String, RouteChannels)> {
    routes
        .into_iter()
        .map(|(name, channels)| (name.to_owned(), channels))
        .collect()
}

fn owned_commands(commands: Vec<(&str, &str)>) -> Vec<(String, String)> {
    commands
        .into_iter()
        .map(|(word, channel)| (word.to_owned(), channel.to_owned()))
        .collect()
}

/// A link with what it asked for and what it said since the last `take`.
struct Run {
    link: Link,
    actions: Vec<Action>,
    said: Vec<Said>,
    /// Ids minted by [`announced`].
    minted: u64,
}

impl Run {
    fn new(routes: Vec<(&str, RouteChannels)>) -> Self {
        Self::with_commands(routes, vec![])
    }

    fn with_commands(routes: Vec<(&str, RouteChannels)>, commands: Vec<(&str, &str)>) -> Self {
        Self::built(routes, commands, None)
    }

    /// A run whose link is handed [`restarted`].
    fn restarting(routes: Vec<(&str, RouteChannels)>) -> Self {
        Self::built(routes, vec![], Some(&restarted()))
    }

    fn built(
        routes: Vec<(&str, RouteChannels)>,
        commands: Vec<(&str, &str)>,
        restarted: Option<&Restarted>,
    ) -> Self {
        let routes =
            Routes::new(owned_routes(routes), owned_commands(commands)).expect("a valid table");
        Self {
            link: Link::new(
                routes,
                lifetimes(),
                &ContractTerms {
                    reports: restarted.is_some(),
                    ..terms()
                },
                restarted,
            ),
            actions: Vec::new(),
            said: Vec::new(),
            minted: 0,
        }
    }

    fn one(channels: RouteChannels) -> Self {
        Self::new(vec![(ROUTE, channels)])
    }

    fn event(&mut self, event: Event, now: Duration) {
        let (actions, said) = (&mut self.actions, &mut self.said);
        self.link
            .event(&event, now, &mut |action| actions.push(action), &mut |s| {
                said.push(s)
            });
    }

    fn attach(&mut self, now: Duration) {
        self.event(Event::Attached(facts()), now);
    }

    fn subscribed(
        &mut self,
        channel: &str,
        answer: Result<Subscribed, CallFailure>,
        now: Duration,
    ) {
        let (actions, said) = (&mut self.actions, &mut self.said);
        self.link.subscribed(
            channel,
            answer,
            now,
            &mut |action| actions.push(action),
            &mut |s| said.push(s),
        );
    }

    fn published(&mut self, purpose: Purpose, outcome: Result<(), CallFailure>) {
        self.try_published(purpose, outcome)
            .expect("a purpose the link asked with");
    }

    fn try_published(
        &mut self,
        purpose: Purpose,
        outcome: Result<(), CallFailure>,
    ) -> Result<(), UnaskedPurpose> {
        let (actions, said) = (&mut self.actions, &mut self.said);
        self.link.published(
            purpose,
            outcome,
            &mut |action| actions.push(action),
            &mut |s| said.push(s),
        )
    }

    fn time(&mut self, now: Duration) {
        let actions = &mut self.actions;
        self.link.time(now, &mut |action| actions.push(action));
    }

    fn send(&mut self, route: &str, body: Outbound<'_>) -> Result<(), UnknownRoute> {
        let actions = &mut self.actions;
        self.link
            .send(route, body, &mut |action| actions.push(action))
    }

    fn take(&mut self) -> (Vec<Action>, Vec<Said>) {
        (
            std::mem::take(&mut self.actions),
            std::mem::take(&mut self.said),
        )
    }

    fn take_actions(&mut self) -> Vec<Action> {
        std::mem::take(&mut self.actions)
    }

    fn take_said(&mut self) -> Vec<Said> {
        std::mem::take(&mut self.said)
    }

    /// Attach and answer the replies hold open, with nothing else outstanding.
    fn listening(channels: RouteChannels) -> Self {
        let mut run = Self::one(channels);
        run.attach(s(0));
        run.subscribed(
            REPLIES,
            Ok(Subscribed::Open {
                replay_count: 0,
                gap: None,
            }),
            s(0),
        );
        run.take();
        run
    }
}

/// The one publish in `actions`, with its purpose.
fn only_publish(actions: Vec<Action>) -> (Publish, Purpose) {
    match <[Action; 1]>::try_from(actions) {
        Ok([Action::Publish { publish, purpose }]) => (publish, purpose),
        Ok(other) => panic!("expected one publish, got {other:?}"),
        Err(actions) => panic!("expected one publish, got {actions:?}"),
    }
}

fn failure_of(said: &[Said]) -> bool {
    said.iter().any(|s| {
        matches!(
            s,
            Said::NoticeFailed { .. } | Said::SendFailed { .. } | Said::ContractRefused { .. }
        )
    })
}

#[test]
fn a_delivery_that_lost_messages_ahead_of_it_reports_the_gap() {
    let mut run = Run::listening(channels(false, false));

    run.event(
        delivery(REPLIES, text("<reply to=\"7\"/>…and clear."), 5, 3),
        s(1),
    );
    let said = run.take_said();
    let [
        missed,
        Said::Reply {
            route,
            origin,
            reply,
            seq,
            dropped,
            ..
        },
    ] = said.as_slice()
    else {
        panic!("the loss, then one reply, is said: {said:?}");
    };
    assert_eq!(
        *missed,
        Said::Missed {
            route: ROUTE.to_owned(),
            kind: Kind::Reply,
            channel: REPLIES.to_owned(),
            cause: MissedCause::Overflow,
            lost: Some(3),
            after: None,
            before: Some(PUBLISHED),
        }
    );
    assert_eq!(route, ROUTE);
    assert_eq!(origin.channel, REPLIES);
    assert_eq!(*seq, 5);
    assert_eq!(*dropped, 3);
    assert_eq!(reply.answers(), Answers::Named(&turn("7")));
    assert!(
        !said.iter().any(|s| matches!(s, Said::Dropped { .. })),
        "the message was accepted; only the loss ahead of it is reported"
    );
}

#[test]
fn a_wake_nudge_is_published_on_the_wake_channel_at_low_urgency() {
    let mut run = Run::listening(channels(true, false));

    run.send(ROUTE, Outbound::Wake(&wake())).expect("a route");
    let (publish, purpose) = only_publish(run.take_actions());
    assert_eq!(publish.channel, WAKE);
    assert_eq!(publish.urgency, Urgency::Low);
    assert_eq!(publish.text, wake().render());

    run.published(purpose, Ok(()));
    assert!(
        !failure_of(&run.take_said()),
        "an accepted nudge is not a failure"
    );
}

#[test]
fn a_refused_wake_nudge_reports_the_wake_failure_line() {
    let mut run = Run::listening(channels(true, false));

    run.send(ROUTE, Outbound::Wake(&wake())).expect("a route");
    let (publish, purpose) = only_publish(run.take_actions());
    assert_eq!(publish.channel, WAKE);

    run.published(purpose, Err(CallFailure::Refused(Refusal::Failed)));
    assert_eq!(
        run.take_said(),
        vec![Said::NoticeFailed {
            route: ROUTE.to_owned(),
            channel: WAKE.to_owned(),
            notice: Notice::Wake,
            failure: CallFailure::Refused(Refusal::Failed),
        }]
    );
    assert_eq!(
        CallFailure::Refused(Refusal::Failed).to_string(),
        "the peer accepted the frame but the publish failed"
    );
}

#[test]
fn a_wake_nudge_with_no_configured_channel_publishes_nothing() {
    let mut run = Run::listening(channels(false, false));

    run.send(ROUTE, Outbound::Wake(&wake())).expect("a route");
    assert!(run.take_actions().is_empty(), "the nudge had nowhere to go");
    run.send(ROUTE, Outbound::Interruption(&interruption()))
        .expect("a route");
    let (publish, _) = only_publish(run.take_actions());
    assert_eq!(publish.text, interruption().render());
    assert!(run.take_said().is_empty(), "nothing is said of the nudge");
}

fn dropped_report(reason: DroppedReason, age: Duration) -> Dropped {
    Dropped::new(
        "kitchen",
        "kitchen",
        Kind::Announcement,
        Origin {
            channel: ANNOUNCE.to_owned(),
            message_id: "m-1".to_owned(),
            published_unix_ms: PUBLISHED,
            released_unix_ms: None,
            body: "Dinner is ready.".to_owned(),
        },
        reason,
        age,
        s(30),
    )
}

#[test]
fn a_dropped_report_is_low_only_for_a_stale_replay_and_its_failure_is_a_notice() {
    let cases = [
        (DroppedReason::Replayed, s(31), Urgency::Low),
        (DroppedReason::Replayed, s(30), Urgency::Normal),
        (DroppedReason::Expired, s(31), Urgency::Normal),
        (DroppedReason::Backlogged, s(31), Urgency::Normal),
    ];
    for (reason, age, urgency) in cases {
        let mut run = Run::listening(channels(false, false));
        let report = dropped_report(reason, age);
        run.send(ROUTE, Outbound::Dropped(&report))
            .expect("a route");
        let (publish, purpose) = only_publish(run.take_actions());
        assert_eq!(publish.channel, UTTERANCES);
        assert_eq!(publish.urgency, urgency, "{reason:?} at {age:?}");
        assert_eq!(publish.text, report.render());
        assert_eq!(
            purpose,
            Purpose::Dropped {
                route: ROUTE.to_owned()
            }
        );

        run.published(purpose.clone(), Ok(()));
        assert!(run.take_said().is_empty());
        run.published(purpose, Err(CallFailure::Refused(Refusal::Failed)));
        assert_eq!(
            run.take_said(),
            vec![Said::NoticeFailed {
                route: ROUTE.to_owned(),
                channel: UTTERANCES.to_owned(),
                notice: Notice::Dropped,
                failure: CallFailure::Refused(Refusal::Failed),
            }]
        );
        assert!(run.take_actions().is_empty(), "not retried");
    }
}

#[test]
fn a_missed_report_is_normal_and_its_failure_is_a_notice() {
    let mut run = Run::listening(channels(false, false));
    let report = Missed::new(
        "kitchen",
        "kitchen",
        Kind::Reply,
        REPLIES,
        MissedCause::WindowFull,
        None,
        Some(PUBLISHED),
        None,
    );
    run.send(ROUTE, Outbound::Missed(&report)).expect("a route");
    let (publish, purpose) = only_publish(run.take_actions());
    assert_eq!(publish.channel, UTTERANCES);
    assert_eq!(publish.urgency, Urgency::Normal);
    assert_eq!(publish.text, report.render());
    assert_eq!(
        purpose,
        Purpose::Missed {
            route: ROUTE.to_owned()
        }
    );
    run.published(purpose, Err(CallFailure::Refused(Refusal::RateLimited)));
    assert_eq!(
        run.take_said(),
        vec![Said::NoticeFailed {
            route: ROUTE.to_owned(),
            channel: UTTERANCES.to_owned(),
            notice: Notice::Missed,
            failure: CallFailure::Refused(Refusal::RateLimited),
        }]
    );
    assert!(run.take_actions().is_empty(), "not retried");
}

#[test]
fn an_interruption_notice_rides_the_publish_channel_at_high_urgency() {
    let mut run = Run::listening(channels(false, false));

    run.send(ROUTE, Outbound::Interruption(&interruption()))
        .expect("a route");
    let (publish, purpose) = only_publish(run.take_actions());
    assert_eq!(publish.channel, UTTERANCES);
    assert_eq!(publish.urgency, Urgency::High);

    run.published(purpose, Err(CallFailure::Refused(Refusal::RateLimited)));
    assert_eq!(
        run.take_said(),
        vec![Said::NoticeFailed {
            route: ROUTE.to_owned(),
            channel: UTTERANCES.to_owned(),
            notice: Notice::Interruption,
            failure: CallFailure::Refused(Refusal::RateLimited),
        }]
    );
    assert_eq!(
        CallFailure::Refused(Refusal::RateLimited).to_string(),
        "the peer rate-limited the publish"
    );
}

#[test]
fn an_unavailable_response_channel_is_asked_for_again() {
    let mut run = Run::one(channels(false, false));
    run.attach(s(0));
    let (actions, _) = run.take();
    assert_eq!(actions, vec![Action::Subscribe(replies_hold(REPLIES))]);

    run.subscribed(REPLIES, Ok(Subscribed::Unavailable), s(0));
    assert_eq!(
        run.take_said(),
        vec![Said::NotListening {
            route: ROUTE.to_owned(),
            channel: REPLIES.to_owned(),
            retry_in: s(30),
            failure: None,
        }]
    );

    run.time(s(29));
    assert!(
        run.take_actions().is_empty(),
        "the retry waits out its delay"
    );
    run.time(RESUBSCRIBE_AFTER);
    assert_eq!(
        run.take_actions(),
        vec![Action::Subscribe(replies_hold(REPLIES))]
    );
    run.subscribed(
        REPLIES,
        Ok(Subscribed::Open {
            replay_count: 0,
            gap: None,
        }),
        s(30),
    );
    assert_eq!(
        run.take_said(),
        vec![Said::Listening {
            route: ROUTE.to_owned(),
            channel: REPLIES.to_owned(),
            replay_count: 0,
            gap: None,
        }]
    );
}

#[test]
fn the_help_document_is_published_once_per_run() {
    let mut run = Run::one(channels(false, true));
    run.attach(s(0));

    let actions = run.take_actions();
    assert_eq!(actions.len(), 2, "the hold and the contract: {actions:?}");
    assert!(actions.contains(&Action::Subscribe(replies_hold(REPLIES))));
    let (publish, purpose) = only_publish(
        actions
            .into_iter()
            .filter(|action| matches!(action, Action::Publish { .. }))
            .collect(),
    );
    assert_eq!(publish.channel, HELP);
    assert_eq!(publish.urgency, Urgency::Low);
    assert!(
        publish.text.contains(REPLIES) && publish.text.contains(UTTERANCES),
        "the document names the channels it is about: {}",
        publish.text
    );

    run.subscribed(
        REPLIES,
        Ok(Subscribed::Open {
            replay_count: 0,
            gap: None,
        }),
        s(0),
    );
    run.published(purpose, Ok(()));
    let published = |said: &[Said]| {
        said.iter()
            .filter(|s| matches!(s, Said::ContractPublished { .. }))
            .count()
    };
    assert_eq!(published(&run.take_said()), 1);

    run.event(
        Event::Detached {
            detail: "transport closed".to_owned(),
        },
        s(1),
    );
    run.attach(s(2));
    assert!(
        run.take_actions().is_empty(),
        "an accepted document is not published twice, and a held hold is re-sent upstream"
    );
    assert_eq!(published(&run.take_said()), 0);
}

#[test]
fn a_refused_help_document_is_published_again_at_the_next_attachment() {
    let mut run = Run::one(channels(false, true));
    run.attach(s(0));
    let purpose = Purpose::Contract {
        route: ROUTE.to_owned(),
    };
    run.take();

    run.published(
        purpose.clone(),
        Err(CallFailure::Refused(Refusal::RateLimited)),
    );
    let said = run.take_said();
    assert_eq!(
        said,
        vec![Said::ContractRefused {
            route: ROUTE.to_owned(),
            channel: HELP.to_owned(),
            failure: CallFailure::Refused(Refusal::RateLimited),
        }]
    );
    assert_eq!(
        CallFailure::Refused(Refusal::RateLimited).to_string(),
        "the peer rate-limited the publish"
    );

    run.event(
        Event::Detached {
            detail: "transport closed".to_owned(),
        },
        s(1),
    );
    run.attach(s(2));
    let (actions, _) = run.take();
    let retried: Vec<_> = actions
        .into_iter()
        .filter(|action| matches!(action, Action::Publish { .. }))
        .collect();
    let (publish, again) = only_publish(retried);
    assert_eq!(publish.channel, HELP, "the refusal is retried");
    run.published(again, Ok(()));
    assert_eq!(
        run.take_said(),
        vec![Said::ContractPublished {
            route: ROUTE.to_owned(),
            channel: HELP.to_owned(),
        }]
    );
}

fn restarted() -> Restarted {
    Restarted {
        pod: "kitchen".to_owned(),
        room: "kitchen".to_owned(),
    }
}

/// The publishes among `actions`, in order.
fn publishes(actions: Vec<Action>) -> Vec<(Publish, Purpose)> {
    actions
        .into_iter()
        .filter_map(|action| match action {
            Action::Publish { publish, purpose } => Some((publish, purpose)),
            Action::Subscribe(_) => None,
        })
        .collect()
}

fn restarted_on(route: &str) -> Purpose {
    Purpose::Restarted {
        route: route.to_owned(),
    }
}

fn one_route() -> Routes {
    Routes::new(owned_routes(vec![(ROUTE, channels(false, false))]), vec![]).expect("a valid table")
}

#[test]
#[should_panic(expected = "the contract's `reports` term must be set exactly where")]
fn a_link_promised_reports_without_a_restarted_report_is_refused() {
    Link::new(
        one_route(),
        lifetimes(),
        &ContractTerms {
            reports: true,
            ..terms()
        },
        None,
    );
}

#[test]
#[should_panic(expected = "the contract's `reports` term must be set exactly where")]
fn a_restarted_report_the_contract_does_not_describe_is_refused() {
    Link::new(one_route(), lifetimes(), &terms(), Some(&restarted()));
}

#[test]
fn the_restarted_report_is_published_on_every_route_at_each_attachment_until_accepted() {
    let mut run = Run::restarting(vec![
        (ROUTE, channels(false, false)),
        (OTHER, other_channels()),
    ]);
    let detach_attach = |run: &mut Run, now: u64| {
        run.event(
            Event::Detached {
                detail: "transport closed".to_owned(),
            },
            s(now),
        );
        run.attach(s(now + 1));
        publishes(run.take().0)
    };

    run.attach(s(0));
    let body = restarted().render();
    assert_eq!(
        publishes(run.take_actions()),
        vec![
            (
                Publish {
                    channel: UTTERANCES.to_owned(),
                    text: body.clone(),
                    urgency: Urgency::Low,
                },
                restarted_on(ROUTE),
            ),
            (
                Publish {
                    channel: OTHER_UTTERANCES.to_owned(),
                    text: body.clone(),
                    urgency: Urgency::Low,
                },
                restarted_on(OTHER),
            ),
        ]
    );
    run.take_said();
    assert!(
        detach_attach(&mut run, 1).is_empty(),
        "an unanswered publish is not asked again"
    );

    run.published(restarted_on(ROUTE), Ok(()));
    run.published(
        restarted_on(OTHER),
        Err(CallFailure::Refused(Refusal::RateLimited)),
    );
    assert_eq!(
        run.take_said(),
        vec![
            Said::RestartedPublished {
                route: ROUTE.to_owned(),
                channel: UTTERANCES.to_owned(),
            },
            Said::RestartedRefused {
                route: OTHER.to_owned(),
                channel: OTHER_UTTERANCES.to_owned(),
                failure: CallFailure::Refused(Refusal::RateLimited),
            },
        ]
    );
    let again = run.take_actions();
    assert_eq!(
        publishes(again),
        vec![(
            Publish {
                channel: OTHER_UTTERANCES.to_owned(),
                text: body.clone(),
                urgency: Urgency::Low,
            },
            restarted_on(OTHER),
        )],
        "asked on an earlier attachment and refused: asked again at once on this one"
    );

    run.published(restarted_on(OTHER), Ok(()));
    run.take_said();
    assert!(
        detach_attach(&mut run, 3).is_empty(),
        "an accepted report is not published again"
    );
}

#[test]
fn a_refused_restarted_report_on_the_current_attachment_waits_for_the_next() {
    let mut run = Run::restarting(vec![(ROUTE, channels(false, false))]);
    run.attach(s(0));
    run.take();
    run.published(
        restarted_on(ROUTE),
        Err(CallFailure::Refused(Refusal::RateLimited)),
    );
    assert!(publishes(run.take_actions()).is_empty());
    run.event(
        Event::Detached {
            detail: "transport closed".to_owned(),
        },
        s(1),
    );
    run.attach(s(2));
    let [(publish, purpose)] = <[_; 1]>::try_from(publishes(run.take_actions())).unwrap();
    assert_eq!(publish.channel, UTTERANCES);
    assert_eq!(purpose, restarted_on(ROUTE));
}

#[test]
fn a_link_handed_no_restarted_report_publishes_none_and_takes_no_outcome_for_one() {
    let mut run = Run::one(channels(false, false));
    run.attach(s(0));
    assert!(publishes(run.take().0).is_empty());
    assert_eq!(
        run.try_published(restarted_on(ROUTE), Ok(())),
        Err(UnaskedPurpose::Channel {
            route: ROUTE.to_owned(),
            field: "restarted",
        })
    );
    assert!(run.take_said().is_empty());
}

#[test]
fn a_restarted_reports_state_is_saved_and_restored() {
    let routes = || vec![(ROUTE, channels(false, true)), (OTHER, other_channels())];
    let mut original = Run::restarting(routes());
    original.attach(s(0));
    original.take();
    original.published(restarted_on(ROUTE), Ok(()));
    original.take();
    let bytes = saved_bytes(&original.link);

    let mut restored = Run::restarting(routes());
    let mut take = saved::Take::new(&bytes);
    restored.link.restore(&mut take).unwrap();
    take.finish().unwrap();
    assert_eq!(saved_bytes(&restored.link), bytes);

    let run_on = |run: &mut Run| {
        run.published(
            restarted_on(OTHER),
            Err(CallFailure::Refused(Refusal::RateLimited)),
        );
        run.event(
            Event::Detached {
                detail: "transport closed".to_owned(),
            },
            s(1),
        );
        run.attach(s(2));
        run.take()
    };
    let (actions, said) = run_on(&mut original);
    assert_eq!(
        publishes(actions.clone())
            .into_iter()
            .map(|(_, purpose)| purpose)
            .collect::<Vec<_>>(),
        vec![restarted_on(OTHER)],
        "the contract's publish is unanswered and the first route's report accepted"
    );
    assert_eq!(run_on(&mut restored), (actions, said));

    let mut without = Run::new(routes());
    assert_eq!(
        without.link.restore(&mut saved::Take::new(&bytes)),
        Err(saved::Refused::Value { what: "restarts" })
    );
    let mut with = Run::restarting(routes());
    assert_eq!(
        with.link
            .restore(&mut saved::Take::new(&saved_bytes(&without.link))),
        Err(saved::Refused::Value { what: "restarts" })
    );
}

#[test]
fn no_help_channel_means_no_contract_publish() {
    let mut run = Run::one(channels(false, false));
    run.attach(s(0));
    let (actions, said) = run.take();
    assert_eq!(actions, vec![Action::Subscribe(replies_hold(REPLIES))]);
    assert_eq!(said, vec![Said::Attached(facts())]);
}

#[test]
fn two_refused_channels_keep_their_own_deadlines() {
    let mut run = Run::new(vec![
        (ROUTE, channels(false, false)),
        (OTHER, other_channels()),
    ]);
    run.attach(s(0));
    let (actions, _) = run.take();
    assert_eq!(
        actions,
        vec![
            Action::Subscribe(replies_hold(REPLIES)),
            Action::Subscribe(replies_hold(OTHER_REPLIES)),
        ],
        "the link holds exactly the two replies channels"
    );

    run.subscribed(REPLIES, Ok(Subscribed::Unavailable), s(0));
    run.subscribed(OTHER_REPLIES, Ok(Subscribed::Unavailable), s(15));
    let said = run.take_said();
    assert!(
        said.iter().all(|s| matches!(
            s,
            Said::NotListening { retry_in, .. } if *retry_in == RESUBSCRIBE_AFTER
        )),
        "{said:?}"
    );

    run.time(s(30));
    assert_eq!(
        run.take_actions(),
        vec![Action::Subscribe(replies_hold(REPLIES))]
    );
    run.subscribed(
        REPLIES,
        Ok(Subscribed::Open {
            replay_count: 0,
            gap: None,
        }),
        s(30),
    );
    run.time(s(44));
    assert!(
        run.take_actions().is_empty(),
        "the second ask waits out its own delay"
    );

    run.time(s(45));
    assert_eq!(
        run.take_actions(),
        vec![Action::Subscribe(replies_hold(OTHER_REPLIES))]
    );
}

#[test]
fn an_unheld_channel_refusal_schedules_no_re_ask() {
    let mut run = Run::one(channels(false, false));
    run.attach(s(0));
    run.take();

    run.subscribed("brenn:pod.invented", Ok(Subscribed::Unavailable), s(0));
    assert_eq!(
        run.take_said(),
        vec![Said::UnknownChannel {
            channel: "brenn:pod.invented".to_owned(),
        }]
    );
    run.time(s(3600));
    assert!(
        run.take_actions().is_empty(),
        "nothing is owed for a channel this link never asked for"
    );

    run.subscribed(REPLIES, Ok(Subscribed::Unavailable), s(3600));
    run.time(s(3630));
    assert_eq!(
        run.take_actions(),
        vec![Action::Subscribe(replies_hold(REPLIES))],
        "the held channel still schedules its own"
    );
}

#[test]
fn a_detach_is_reported_with_what_the_loss_said() {
    let mut run = Run::listening(channels(false, false));
    run.event(
        Event::Detached {
            detail: "transport closed".to_owned(),
        },
        s(1),
    );
    assert_eq!(
        run.take_said(),
        vec![Said::Detached {
            detail: "transport closed".to_owned(),
        }]
    );
}

fn refused(table: Vec<(&str, RouteChannels)>) -> InvalidRoutes {
    Routes::new(owned_routes(table), Vec::new()).expect_err("an invalid table")
}

/// The refusal of the route [`ROUTE`] with every channel beside `commands`.
fn commands_refused(commands: Vec<(&str, &str)>) -> InvalidRoutes {
    Routes::new(
        owned_routes(vec![(ROUTE, channels(true, true))]),
        owned_commands(commands),
    )
    .expect_err("an invalid table")
}

const LIGHTS: &str = "lights_off";
const TIMER: &str = "stop_timer";
const COMMANDS: &str = "brenn:pod.commands";

#[test]
fn the_table_refuses_each_invalid_command() {
    assert_eq!(
        commands_refused(vec![("", COMMANDS)]),
        InvalidRoutes::EmptyWord
    );
    let twice = commands_refused(vec![(LIGHTS, COMMANDS), (LIGHTS, "brenn:pod.other")]);
    assert_eq!(
        twice,
        InvalidRoutes::WordTwice {
            word: LIGHTS.to_owned()
        }
    );
    assert!(twice.to_string().contains(LIGHTS), "{twice}");

    let bad = "pod.commands";
    let error = commands_refused(vec![(LIGHTS, bad)]);
    assert_eq!(
        error,
        InvalidRoutes::CommandChannel {
            word: LIGHTS.to_owned(),
            detail: bus::check_channel(bad).expect_err("a refused channel"),
        }
    );
    assert!(error.to_string().contains(LIGHTS), "{error}");

    for (field, channel) in [
        ("utterances", UTTERANCES),
        ("replies", REPLIES),
        ("wake", WAKE),
        ("contract", HELP),
    ] {
        let error = commands_refused(vec![(LIGHTS, COMMANDS), (TIMER, channel)]);
        assert_eq!(
            error,
            InvalidRoutes::CommandOnRoute {
                word: TIMER.to_owned(),
                channel: channel.to_owned(),
                route: ROUTE.to_owned(),
                field,
            }
        );
        let message = error.to_string();
        assert!(
            message.contains(TIMER) && message.contains(channel) && message.contains(field),
            "{message}"
        );
    }
}

#[test]
fn two_command_words_may_share_a_channel_and_no_command_is_whole() {
    let routes = Routes::new(
        owned_routes(vec![(ROUTE, channels(true, true))]),
        owned_commands(vec![(LIGHTS, COMMANDS), (TIMER, COMMANDS)]),
    )
    .expect("two words on one channel");
    assert_eq!(
        routes.commands().collect::<Vec<_>>(),
        vec![(LIGHTS, COMMANDS), (TIMER, COMMANDS)]
    );
    assert_eq!(routes.command_channel(TIMER), Some(COMMANDS));
    assert_eq!(routes.command_channel(ROUTE), None);

    let routes = Routes::new(
        owned_routes(vec![(ROUTE, channels(true, true))]),
        Vec::new(),
    )
    .expect("no command");
    assert_eq!(routes.commands().count(), 0);
}

fn command(word: &str) -> Command {
    Command {
        pod: "pod".to_owned(),
        room: "kitchen".to_owned(),
        word: word.to_owned(),
    }
}

fn commanding() -> Run {
    Run::with_commands(
        vec![(ROUTE, channels(true, true))],
        vec![(LIGHTS, COMMANDS), (TIMER, "brenn:pod.timer")],
    )
}

#[test]
fn a_command_asks_for_one_high_publish_on_its_words_channel_attached_or_not() {
    for attached in [false, true] {
        let mut run = commanding();
        if attached {
            run.attach(s(0));
            run.take();
        }
        let body = command(TIMER);
        let (actions, said) = (&mut run.actions, &mut run.said);
        run.link
            .command(&body, &mut |action| actions.push(action))
            .expect("a command the table holds");
        assert!(said.is_empty());
        let (publish, purpose) = only_publish(run.take_actions());
        assert_eq!(
            publish,
            Publish {
                channel: "brenn:pod.timer".to_owned(),
                text: body.render(),
                urgency: Urgency::High,
            },
            "attached: {attached}"
        );
        assert_eq!(
            purpose,
            Purpose::Command {
                word: TIMER.to_owned()
            }
        );
        assert_eq!(purpose.route(), None);
    }
}

#[test]
fn a_command_the_table_does_not_hold_is_refused_and_asks_nothing() {
    let mut run = commanding();
    let actions = &mut run.actions;
    assert_eq!(
        run.link
            .command(&command(ROUTE), &mut |action| actions.push(action)),
        Err(UnknownCommand {
            word: ROUTE.to_owned()
        })
    );
    assert_eq!(run.take(), (Vec::new(), Vec::new()));
    assert!(
        UnknownCommand {
            word: ROUTE.to_owned()
        }
        .to_string()
        .contains("\"pod\"")
    );
}

#[test]
fn a_commands_outcome_says_nothing_accepted_and_its_failure_refused_and_asks_nothing_again() {
    let mut run = commanding();
    run.attach(s(0));
    run.take();
    let purpose = Purpose::Command {
        word: LIGHTS.to_owned(),
    };
    run.published(purpose.clone(), Ok(()));
    assert_eq!(run.take(), (Vec::new(), Vec::new()));

    for failure in [
        CallFailure::Refused(Refusal::Failed),
        CallFailure::Lost {
            detail: "transport closed".to_owned(),
        },
    ] {
        run.published(purpose.clone(), Err(failure.clone()));
        assert_eq!(
            run.take(),
            (
                Vec::new(),
                vec![Said::CommandFailed {
                    word: LIGHTS.to_owned(),
                    channel: COMMANDS.to_owned(),
                    failure,
                }]
            )
        );
    }
}

#[test]
fn a_commands_outcome_naming_a_word_the_table_lacks_is_refused() {
    for outcome in outcomes() {
        let mut run = commanding();
        assert_eq!(
            run.try_published(
                Purpose::Command {
                    word: ROUTE.to_owned()
                },
                outcome.clone()
            ),
            Err(UnaskedPurpose::Command {
                word: ROUTE.to_owned()
            }),
            "{outcome:?}"
        );
        assert_eq!(run.take(), (Vec::new(), Vec::new()));
    }
    let message = UnaskedPurpose::Command {
        word: LIGHTS.to_owned(),
    }
    .to_string();
    assert!(message.contains(LIGHTS), "{message}");
}

#[test]
fn the_table_refuses_each_invalid_shape() {
    assert_eq!(refused(vec![]), InvalidRoutes::NoRoute);
    assert_eq!(
        refused(vec![("", channels(false, false))]),
        InvalidRoutes::EmptyName
    );
    assert_eq!(
        refused(vec![
            (ROUTE, channels(false, false)),
            (ROUTE, other_channels())
        ]),
        InvalidRoutes::NamedTwice {
            route: ROUTE.to_owned()
        }
    );

    for (field, bad) in [
        ("utterances", "pod.utterances"),
        ("replies", "brenn:"),
        ("wake", "local:pod.wake"),
        ("contract", ":pod.help"),
    ] {
        let mut shaped = channels(true, true);
        match field {
            "utterances" => shaped.utterances = bad.to_owned(),
            "replies" => shaped.replies = bad.to_owned(),
            "wake" => shaped.wake = Some(bad.to_owned()),
            _ => shaped.contract = Some(bad.to_owned()),
        }
        let error = refused(vec![(ROUTE, shaped)]);
        let InvalidRoutes::Channel {
            route,
            field: named,
            detail,
        } = &error
        else {
            panic!("{field}: {error:?}");
        };
        assert_eq!(route, ROUTE);
        assert_eq!(*named, field);
        assert_eq!(Err(detail.clone()), bus::check_channel(bad));
        let message = error.to_string();
        assert!(
            message.contains(ROUTE) && message.contains(field) && message.contains(bad),
            "{message}"
        );
    }

    let mut within = channels(true, false);
    within.wake = Some(REPLIES.to_owned());
    let error = refused(vec![(ROUTE, within)]);
    assert_eq!(
        error,
        InvalidRoutes::ChannelTwice {
            channel: REPLIES.to_owned(),
            first_route: ROUTE.to_owned(),
            first_field: "replies",
            second_route: ROUTE.to_owned(),
            second_field: "wake",
        }
    );
    // The channel's name holds both the route's name and "replies", so each
    // place is looked for after it.
    let message = error.to_string();
    let places = after(&message, REPLIES);
    let (route, field, other_field) = (
        places.find(&format!("{ROUTE:?}")),
        places.find("replies"),
        places.find("wake"),
    );
    assert!(
        route.is_some() && field.is_some() && field < other_field,
        "{message}"
    );

    let mut across = other_channels();
    across.utterances = UTTERANCES.to_owned();
    let error = refused(vec![(ROUTE, channels(false, false)), (OTHER, across)]);
    assert_eq!(
        error,
        InvalidRoutes::ChannelTwice {
            channel: UTTERANCES.to_owned(),
            first_route: ROUTE.to_owned(),
            first_field: "utterances",
            second_route: OTHER.to_owned(),
            second_field: "utterances",
        }
    );
    let message = error.to_string();
    let places = after(&message, UTTERANCES);
    let (first, second) = (
        places.find(&format!("{ROUTE:?}")),
        places.find(&format!("{OTHER:?}")),
    );
    assert!(first.is_some() && first < second, "{message}");
}

/// What `message` says after its first `name`.
fn after<'a>(message: &'a str, name: &str) -> &'a str {
    let at = message
        .find(name)
        .unwrap_or_else(|| panic!("{message:?} does not name {name:?}"));
    &message[at + name.len()..]
}

#[test]
fn nothing_is_asked_before_the_first_attachment() {
    let mut run = Run::one(channels(true, true));
    run.time(s(3600));
    assert!(run.take_actions().is_empty());
}

#[test]
fn the_first_attachment_asks_for_every_routes_hold_with_the_stated_depths() {
    let mut run = Run::new(vec![
        (ROUTE, channels(false, false)),
        (OTHER, other_channels()),
    ]);
    run.attach(s(0));
    let actions = run.take_actions();
    assert_eq!(
        actions,
        vec![
            Action::Subscribe(Hold {
                channel: REPLIES.to_owned(),
                push_depth: 4,
                retain_depth: 0,
                resume: Resume::Resume,
            }),
            Action::Subscribe(Hold {
                channel: OTHER_REPLIES.to_owned(),
                push_depth: 4,
                retain_depth: 0,
                resume: Resume::Resume,
            }),
        ]
    );
}

#[test]
fn a_held_hold_is_not_asked_for_at_a_new_attachment_and_an_unanswered_one_not_twice() {
    let mut run = Run::new(vec![
        (ROUTE, channels(false, false)),
        (OTHER, other_channels()),
    ]);
    run.attach(s(0));
    run.take();
    run.subscribed(
        REPLIES,
        Ok(Subscribed::Open {
            replay_count: 0,
            gap: None,
        }),
        s(0),
    );

    run.attach(s(1));
    assert!(
        run.take_actions().is_empty(),
        "one hold is held and the other's ask is unanswered"
    );
    run.event(
        Event::Resubscribed {
            channel: REPLIES.to_owned(),
            replay_count: 2,
            gap: Some(Gap::BeyondRetained),
        },
        s(1),
    );
    assert!(run.take_said().contains(&Said::Listening {
        route: ROUTE.to_owned(),
        channel: REPLIES.to_owned(),
        replay_count: 2,
        gap: Some(Gap::BeyondRetained),
    }));
}

#[test]
fn an_unavailable_hold_is_asked_for_at_once_on_a_new_attachment() {
    let mut run = Run::one(channels(false, false));
    run.attach(s(0));
    run.subscribed(REPLIES, Ok(Subscribed::Unavailable), s(0));
    run.take();

    run.event(
        Event::Detached {
            detail: "transport closed".to_owned(),
        },
        s(5),
    );
    run.attach(s(6));
    assert_eq!(
        run.take_actions(),
        vec![Action::Subscribe(replies_hold(REPLIES))]
    );
    run.time(s(30));
    assert!(
        run.take_actions().is_empty(),
        "the ask made at the attachment replaces the timed one"
    );
}

#[test]
fn a_dropped_hold_is_asked_for_again_after_its_delay() {
    let mut run = Run::listening(channels(false, false));
    run.event(
        Event::SubscriptionDropped {
            channel: REPLIES.to_owned(),
        },
        s(10),
    );
    assert_eq!(
        run.take_said(),
        vec![Said::NotListening {
            route: ROUTE.to_owned(),
            channel: REPLIES.to_owned(),
            retry_in: RESUBSCRIBE_AFTER,
            failure: None,
        }]
    );
    run.time(s(39));
    assert!(run.take_actions().is_empty());
    run.time(s(40));
    assert_eq!(
        run.take_actions(),
        vec![Action::Subscribe(replies_hold(REPLIES))]
    );
}

#[test]
fn a_failed_subscribe_says_its_failure_and_is_asked_for_again() {
    let mut run = Run::one(channels(false, false));
    run.attach(s(0));
    run.take();

    run.subscribed(REPLIES, Err(CallFailure::TimedOut), s(10));
    assert_eq!(
        run.take(),
        (
            vec![],
            vec![Said::NotListening {
                route: ROUTE.to_owned(),
                channel: REPLIES.to_owned(),
                retry_in: RESUBSCRIBE_AFTER,
                failure: Some(CallFailure::TimedOut),
            }]
        )
    );
    run.time(s(40));
    assert_eq!(
        run.take_actions(),
        vec![Action::Subscribe(replies_hold(REPLIES))]
    );
}

#[test]
fn a_subscribe_lost_across_a_reattachment_is_asked_for_at_once() {
    let mut run = Run::one(channels(false, true));
    run.attach(s(0));
    run.take();

    // The drop and the new attachment arrive before the answers to what was
    // asked on the first one.
    run.event(
        Event::Detached {
            detail: "transport closed".to_owned(),
        },
        s(1),
    );
    run.attach(s(2));
    assert!(run.take_actions().is_empty(), "both asks are unanswered");

    let lost = CallFailure::Lost {
        detail: "transport closed".to_owned(),
    };
    run.subscribed(REPLIES, Err(lost.clone()), s(2));
    run.published(
        Purpose::Contract {
            route: ROUTE.to_owned(),
        },
        Err(lost),
    );
    let (actions, said) = run.take();
    assert_eq!(actions.len(), 2, "{actions:?}");
    assert_eq!(actions[0], Action::Subscribe(replies_hold(REPLIES)));
    assert!(matches!(
        &actions[1],
        Action::Publish { publish, .. } if publish.channel == HELP
    ));
    assert!(
        said.iter().any(|said| matches!(
            said,
            Said::NotListening { retry_in, failure: Some(_), .. } if retry_in.is_zero()
        )),
        "{said:?}"
    );
}

#[test]
fn an_unavailable_answer_read_after_a_reattachment_is_asked_for_at_once() {
    let mut run = Run::one(channels(false, false));
    run.attach(s(0));
    run.take();

    // The answer to the ask made on the first attachment is read after the
    // second attachment, which skipped its own ask while that one was
    // unanswered.
    run.event(
        Event::Detached {
            detail: "transport closed".to_owned(),
        },
        s(1),
    );
    run.attach(s(2));
    assert!(run.take().0.is_empty(), "the ask is unanswered");

    run.subscribed(REPLIES, Ok(Subscribed::Unavailable), s(2));
    assert_eq!(
        run.take(),
        (
            vec![Action::Subscribe(replies_hold(REPLIES))],
            vec![Said::NotListening {
                route: ROUTE.to_owned(),
                channel: REPLIES.to_owned(),
                retry_in: Duration::ZERO,
                failure: None,
            }]
        )
    );
    run.time(s(32));
    assert!(
        run.take_actions().is_empty(),
        "the ask made at once is unanswered and no timed one is scheduled"
    );
}

#[test]
fn a_stale_answer_read_while_detached_asks_nothing_until_the_next_attachment() {
    let mut run = Run::one(channels(false, false));
    run.attach(s(0));
    run.take();

    run.event(
        Event::Detached {
            detail: "transport closed".to_owned(),
        },
        s(1),
    );
    run.attach(s(2));
    run.event(
        Event::Detached {
            detail: "transport closed".to_owned(),
        },
        s(3),
    );
    run.take();

    run.subscribed(REPLIES, Ok(Subscribed::Unavailable), s(4));
    assert_eq!(
        run.take(),
        (
            vec![],
            vec![Said::NotListening {
                route: ROUTE.to_owned(),
                channel: REPLIES.to_owned(),
                retry_in: RESUBSCRIBE_AFTER,
                failure: None,
            }]
        )
    );
    run.attach(s(5));
    assert_eq!(
        run.take_actions(),
        vec![Action::Subscribe(replies_hold(REPLIES))]
    );
    run.time(s(34));
    assert!(
        run.take_actions().is_empty(),
        "the ask made at the attachment replaces the timed one"
    );
}

/// Attach, have the server open the hold, and drop and reattach before the
/// open answer is handed back: the hold is outstanding on the first
/// attachment and the link is on the second.
fn opened_then_reattached() -> Run {
    let mut run = Run::one(channels(false, false));
    run.attach(s(0));
    run.event(
        Event::Detached {
            detail: "transport closed".to_owned(),
        },
        s(1),
    );
    run.attach(s(2));
    run.take();
    run
}

fn open() -> Result<Subscribed, CallFailure> {
    Ok(Subscribed::Open {
        replay_count: 0,
        gap: None,
    })
}

#[test]
fn an_open_answer_read_after_its_hold_was_dropped_changes_nothing() {
    let mut run = opened_then_reattached();
    // Upstream re-sent the hold it held and the server refused it.
    run.event(
        Event::SubscriptionDropped {
            channel: REPLIES.to_owned(),
        },
        s(3),
    );
    run.take();

    run.subscribed(REPLIES, open(), s(4));
    assert_eq!(run.take(), (vec![], vec![]), "the drop is the newer fact");
    run.time(s(32));
    assert!(run.take_actions().is_empty());
    run.time(s(33));
    assert_eq!(
        run.take_actions(),
        vec![Action::Subscribe(replies_hold(REPLIES))]
    );
}

#[test]
fn a_hold_whose_retry_came_while_a_superseded_answer_was_outstanding_is_asked_for_with_it() {
    let mut run = opened_then_reattached();
    run.event(
        Event::SubscriptionDropped {
            channel: REPLIES.to_owned(),
        },
        s(3),
    );
    run.time(s(33));
    assert!(
        run.take_actions().is_empty(),
        "an answer is outstanding, so the hold is not asked for twice"
    );

    run.take_said();
    run.subscribed(REPLIES, open(), s(40));
    assert_eq!(
        run.take(),
        (vec![Action::Subscribe(replies_hold(REPLIES))], vec![])
    );
}

#[test]
fn a_hold_whose_attachment_came_while_a_superseded_answer_was_outstanding_is_asked_for_with_it() {
    let mut run = opened_then_reattached();
    run.event(
        Event::SubscriptionDropped {
            channel: REPLIES.to_owned(),
        },
        s(3),
    );
    run.event(
        Event::Detached {
            detail: "transport closed".to_owned(),
        },
        s(4),
    );
    run.attach(s(5));
    assert!(run.take_actions().is_empty(), "an answer is outstanding");

    run.take_said();
    run.subscribed(REPLIES, open(), s(6));
    assert_eq!(
        run.take(),
        (vec![Action::Subscribe(replies_hold(REPLIES))], vec![])
    );
}

#[test]
fn an_unavailable_answer_read_after_its_hold_was_resubscribed_changes_nothing() {
    let mut run = opened_then_reattached();
    run.event(
        Event::Resubscribed {
            channel: REPLIES.to_owned(),
            replay_count: 0,
            gap: None,
        },
        s(3),
    );
    run.take();

    run.subscribed(REPLIES, Ok(Subscribed::Unavailable), s(4));
    assert_eq!(
        run.take(),
        (vec![], vec![]),
        "the resubscribe is the newer fact"
    );
    run.event(
        Event::Detached {
            detail: "transport closed".to_owned(),
        },
        s(5),
    );
    run.attach(s(6));
    run.time(s(3600));
    assert!(
        run.take_actions().is_empty(),
        "the hold is held, so upstream re-sends it"
    );
}

#[test]
fn the_contract_is_never_asked_for_twice_at_once() {
    let mut run = Run::one(channels(false, true));
    run.attach(s(0));
    let first = run.take_actions();
    assert_eq!(
        first
            .iter()
            .filter(|action| matches!(action, Action::Publish { .. }))
            .count(),
        1
    );
    run.event(
        Event::Detached {
            detail: "transport closed".to_owned(),
        },
        s(1),
    );
    run.attach(s(2));
    run.attach(s(3));
    assert!(
        !run.take_actions()
            .iter()
            .any(|action| matches!(action, Action::Publish { .. })),
        "a publish is unanswered"
    );
}

#[test]
fn an_utterance_goes_to_its_channel_at_high_urgency_and_its_outcome_is_said() {
    let mut run = Run::listening(channels(true, true));
    let said_hello = utterance("t-1");

    run.send(ROUTE, Outbound::Utterance(&said_hello))
        .expect("a route");
    let (publish, purpose) = only_publish(run.take_actions());
    assert_eq!(
        publish,
        Publish {
            channel: UTTERANCES.to_owned(),
            text: said_hello.render(),
            urgency: Urgency::High,
        }
    );
    assert_eq!(
        purpose,
        Purpose::Utterance {
            route: ROUTE.to_owned(),
            turn: turn("t-1"),
        }
    );
    run.published(purpose.clone(), Ok(()));
    assert_eq!(
        run.take_said(),
        vec![Said::Sent {
            route: ROUTE.to_owned(),
            turn: turn("t-1"),
        }]
    );

    run.published(
        purpose,
        Err(CallFailure::Lost {
            detail: "transport closed".to_owned(),
        }),
    );
    let said = run.take_said();
    let [
        Said::SendFailed {
            route,
            channel,
            turn: failed,
            failure,
        },
    ] = said.as_slice()
    else {
        panic!("{said:?}");
    };
    assert_eq!((route.as_str(), channel.as_str()), (ROUTE, UTTERANCES));
    assert_eq!(failed, &turn("t-1"));
    assert!(failure.may_have_landed());
    assert!(
        run.take_actions().is_empty(),
        "a failed utterance is not retried"
    );
}

#[test]
fn a_send_on_an_unknown_route_is_refused() {
    let mut run = Run::listening(channels(true, false));
    assert_eq!(
        run.send("attic", Outbound::Wake(&wake())),
        Err(UnknownRoute {
            route: "attic".to_owned()
        })
    );
    assert!(run.take_actions().is_empty());
}

#[test]
fn a_non_text_delivery_and_one_on_an_unknown_channel_are_dropped_with_their_reasons() {
    let mut run = Run::listening(channels(false, false));
    run.event(
        delivery(
            REPLIES,
            Body::Other {
                content_type: Some("audio/ogg".to_owned()),
                bytes: vec![1, 2, 3],
            },
            1,
            0,
        ),
        s(1),
    );
    run.event(delivery(UTTERANCES, text("hello"), 2, 1), s(1));
    let said = run.take_said();
    assert_eq!(
        said,
        vec![
            Said::Dropped {
                channel: REPLIES.to_owned(),
                message_id: format!("{REPLIES}/1/other"),
                seq: 1,
                dropped: 0,
                reason: DropReason::NotText,
            },
            Said::Dropped {
                channel: UTTERANCES.to_owned(),
                message_id: format!("{UTTERANCES}/2/hello"),
                seq: 2,
                dropped: 1,
                reason: DropReason::UnexpectedChannel,
            },
        ]
    );
}

#[test]
fn answers_handed_back_out_of_order_are_each_read_for_their_own_purpose() {
    let mut run = Run::listening(channels(true, true));
    run.send(ROUTE, Outbound::Utterance(&utterance("a")))
        .expect("a route");
    run.send(ROUTE, Outbound::Wake(&wake())).expect("a route");
    run.send(ROUTE, Outbound::Utterance(&utterance("b")))
        .expect("a route");
    let purposes: Vec<Purpose> = run
        .take_actions()
        .into_iter()
        .map(|action| match action {
            Action::Publish { purpose, .. } => purpose,
            other => panic!("{other:?}"),
        })
        .collect();

    run.published(purposes[2].clone(), Ok(()));
    run.published(
        purposes[1].clone(),
        Err(CallFailure::Refused(Refusal::Failed)),
    );
    run.published(purposes[0].clone(), Err(CallFailure::TimedOut));
    let said = run.take_said();
    assert_eq!(
        said[0],
        Said::Sent {
            route: ROUTE.to_owned(),
            turn: turn("b"),
        }
    );
    assert!(matches!(
        &said[1],
        Said::NoticeFailed { notice: Notice::Wake, channel, .. } if channel == WAKE
    ));
    assert!(matches!(
        &said[2],
        Said::SendFailed { turn: failed, failure: CallFailure::TimedOut, .. } if *failed == turn("a")
    ));
    assert_eq!(said.len(), 3);
}

#[test]
fn two_routes_keep_their_channels_apart() {
    let mut run = Run::new(vec![
        (ROUTE, channels(false, false)),
        (OTHER, other_channels()),
    ]);
    run.attach(s(0));
    run.subscribed(REPLIES, open(), s(0));
    run.subscribed(OTHER_REPLIES, open(), s(0));
    run.take();

    run.send(OTHER, Outbound::Utterance(&utterance("d")))
        .expect("a route");
    let (publish, _) = only_publish(run.take_actions());
    assert_eq!(publish.channel, OTHER_UTTERANCES);

    run.event(delivery(OTHER_REPLIES, text("<listen/>yes"), 1, 0), s(1));
    run.event(delivery(REPLIES, text("no"), 1, 0), s(1));
    let routes: Vec<(String, String)> = run
        .take_said()
        .into_iter()
        .map(|said| match said {
            Said::Reply { route, reply, .. } => (route, reply.speech),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(
        routes,
        vec![
            (OTHER.to_owned(), "yes".to_owned()),
            (ROUTE.to_owned(), "no".to_owned()),
        ]
    );
}

#[test]
fn a_reply_is_handed_on_whatever_turn_it_names() {
    let mut run = Run::listening(channels(false, false));
    run.event(delivery(REPLIES, text("just talking"), 1, 0), s(1));
    run.event(
        delivery(REPLIES, text("<reply to=\"other\"/>hi<continued/>"), 2, 0),
        s(1),
    );
    let said = run.take_said();
    let replies: Vec<&brain_codec::Reply> = said
        .iter()
        .map(|s| match s {
            Said::Reply { reply, .. } => reply,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(replies[0].answers(), Answers::Unnamed);
    assert_eq!(replies[1].answers(), Answers::Named(&turn("other")));
    assert!(replies[1].continued());
    assert!(
        replies[1]
            .marks
            .iter()
            .any(|placed| placed.mark == Mark::Continued)
    );
}

#[test]
fn an_end_is_said_and_stops_the_timed_asks() {
    let mut run = Run::one(channels(false, false));
    run.attach(s(0));
    run.subscribed(REPLIES, Ok(Subscribed::Unavailable), s(0));
    run.take();

    let mut said = Vec::new();
    run.link
        .ended(&End::Futile { attachments: 3 }, &mut |s| said.push(s));
    assert_eq!(said, vec![Said::Ended(End::Futile { attachments: 3 })]);
    run.time(s(60));
    assert!(run.take_actions().is_empty());
}

/// Both outcomes a purpose is refused with, accepted and failed.
fn outcomes() -> [Result<(), CallFailure>; 2] {
    [
        Ok(()),
        Err(CallFailure::Lost {
            detail: "transport closed".to_owned(),
        }),
    ]
}

/// A table of the route [`ROUTE`] with every channel and the route [`OTHER`]
/// with no wake and no contract channel, attached, with the contract
/// publish unanswered and both holds answered unavailable.
fn attached_with_a_contract_outstanding() -> Run {
    let mut run = Run::new(vec![
        (ROUTE, channels(true, true)),
        (OTHER, other_channels()),
    ]);
    run.attach(s(0));
    run.subscribed(REPLIES, Ok(Subscribed::Unavailable), s(0));
    run.subscribed(OTHER_REPLIES, Ok(Subscribed::Unavailable), s(0));
    run.take();
    run
}

#[test]
fn a_purpose_naming_a_route_the_table_lacks_is_refused() {
    let purposes = [
        Purpose::Utterance {
            route: "nowhere".to_owned(),
            turn: turn("1"),
        },
        Purpose::Interruption {
            route: "nowhere".to_owned(),
        },
        Purpose::Wake {
            route: "nowhere".to_owned(),
        },
        Purpose::Contract {
            route: "nowhere".to_owned(),
        },
    ];
    for purpose in purposes {
        for outcome in outcomes() {
            let mut run = attached_with_a_contract_outstanding();
            assert_eq!(
                run.try_published(purpose.clone(), outcome.clone()),
                Err(UnaskedPurpose::Route {
                    route: "nowhere".to_owned()
                }),
                "{purpose:?} with {outcome:?}"
            );
            assert_eq!(run.take(), (Vec::new(), Vec::new()), "{purpose:?}");
        }
    }
}

#[test]
fn a_purpose_naming_a_channel_its_route_lacks_is_refused() {
    let cases = [
        (
            Purpose::Wake {
                route: OTHER.to_owned(),
            },
            "wake",
        ),
        (
            Purpose::Contract {
                route: OTHER.to_owned(),
            },
            "contract",
        ),
    ];
    for (purpose, field) in cases {
        for outcome in outcomes() {
            let mut run = attached_with_a_contract_outstanding();
            assert_eq!(
                run.try_published(purpose.clone(), outcome.clone()),
                Err(UnaskedPurpose::Channel {
                    route: OTHER.to_owned(),
                    field
                }),
                "{purpose:?} with {outcome:?}"
            );
            assert_eq!(run.take(), (Vec::new(), Vec::new()), "{purpose:?}");
        }
    }
}

#[test]
fn after_a_refused_purpose_the_link_is_as_it_was() {
    let mut refused = attached_with_a_contract_outstanding();
    let mut untouched = attached_with_a_contract_outstanding();
    let unasked = [
        Purpose::Contract {
            route: OTHER.to_owned(),
        },
        Purpose::Wake {
            route: OTHER.to_owned(),
        },
        Purpose::Contract {
            route: "nowhere".to_owned(),
        },
        Purpose::Utterance {
            route: "nowhere".to_owned(),
            turn: turn("1"),
        },
    ];
    for purpose in unasked {
        for outcome in outcomes() {
            refused
                .try_published(purpose.clone(), outcome)
                .expect_err("an unasked purpose");
        }
    }

    for run in [&mut refused, &mut untouched] {
        run.event(
            Event::Detached {
                detail: "transport closed".to_owned(),
            },
            s(1),
        );
        run.attach(s(2));
    }
    let (actions, said) = refused.take();
    assert_eq!((actions.clone(), said), untouched.take());
    // The contract publish is still outstanding, so the attachment asks for
    // the two holds and no second publish.
    assert_eq!(
        actions,
        vec![
            Action::Subscribe(replies_hold(REPLIES)),
            Action::Subscribe(replies_hold(OTHER_REPLIES)),
        ]
    );

    for run in [&mut refused, &mut untouched] {
        run.published(
            Purpose::Contract {
                route: ROUTE.to_owned(),
            },
            Err(CallFailure::Lost {
                detail: "transport closed".to_owned(),
            }),
        );
    }
    let (actions, said) = refused.take();
    assert_eq!((actions.clone(), said), untouched.take());
    let (publish, _) = only_publish(actions);
    assert_eq!(publish.channel, HELP);
}

#[test]
fn an_unasked_purposes_message_names_its_route_and_field() {
    let route = UnaskedPurpose::Route {
        route: "nowhere".to_owned(),
    }
    .to_string();
    assert!(route.contains("\"nowhere\""), "{route}");

    let channel = UnaskedPurpose::Channel {
        route: OTHER.to_owned(),
        field: "contract",
    }
    .to_string();
    assert!(channel.contains("\"den\""), "{channel}");
    assert!(channel.contains("contract"), "{channel}");
}

// --- the announcements hold ---

fn announcements_hold() -> Hold {
    Hold {
        channel: ANNOUNCE.to_owned(),
        push_depth: 4,
        retain_depth: 0,
        resume: Resume::Resume,
    }
}

fn open_with(replay_count: u32) -> Result<Subscribed, CallFailure> {
    Ok(Subscribed::Open {
        replay_count,
        gap: None,
    })
}

/// An announcing route attached, its replies hold answered open, its
/// announcements hold asked for and unanswered.
fn announcing_asked() -> Run {
    let mut run = Run::one(announcing());
    run.attach(s(0));
    run.subscribed(REPLIES, open(), s(0));
    run.take();
    run
}

/// What a text delivery that is not handed on is said as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Not {
    Refused(crate::Refusal),
    Dropped(DropReason),
}

/// What a text delivery on the announcements channel at `seq`, of an id no
/// other call hands, is said as: `Ok(seq)` an announcement, `Err` a refusal
/// or a drop.
fn announced(run: &mut Run, seq: u64) -> Result<u64, Not> {
    run.minted += 1;
    let id = format!("announced-{}", run.minted);
    run.event(
        message(ANNOUNCE, &id, seq, "Dinner is ready.", PUBLISHED, RECEIVED),
        s(1),
    );
    one_outcome(run, ANNOUNCE)
}

/// The one thing said of a delivery on `channel` since the last `take`.
fn one_outcome(run: &mut Run, channel: &str) -> Result<u64, Not> {
    match <[Said; 1]>::try_from(run.take_said()) {
        Ok(
            [
                Said::Announcement {
                    route, origin, seq, ..
                },
            ],
        ) => {
            assert_eq!((route.as_str(), origin.channel.as_str()), (ROUTE, channel));
            Ok(seq)
        }
        Ok(
            [
                Said::Reply {
                    route, origin, seq, ..
                },
            ],
        ) => {
            assert_eq!((route.as_str(), origin.channel.as_str()), (ROUTE, channel));
            Ok(seq)
        }
        Ok([Said::Refused { origin, reason, .. }]) => {
            assert_eq!(origin.channel, channel);
            Err(Not::Refused(reason))
        }
        Ok(
            [
                Said::Dropped {
                    channel: on,
                    reason,
                    ..
                },
            ],
        ) => {
            assert_eq!(on, channel);
            Err(Not::Dropped(reason))
        }
        other => panic!("one outcome, got {other:?}"),
    }
}

const REPLAYED: Result<u64, Not> = Err(Not::Refused(crate::Refusal::Replayed));
const EXPIRED: Result<u64, Not> = Err(Not::Refused(crate::Refusal::Expired));
const SEEN: Result<u64, Not> = Err(Not::Dropped(DropReason::Seen));

#[test]
fn the_table_refuses_a_bad_or_doubled_announcements_channel() {
    let mut shaped = announcing();
    shaped.announcements = Some("pod.announce".to_owned());
    assert!(matches!(
        refused(vec![(ROUTE, shaped)]),
        InvalidRoutes::Channel {
            field: "announcements",
            ..
        }
    ));

    let mut within = announcing();
    within.announcements = Some(REPLIES.to_owned());
    assert_eq!(
        refused(vec![(ROUTE, within)]),
        InvalidRoutes::ChannelTwice {
            channel: REPLIES.to_owned(),
            first_route: ROUTE.to_owned(),
            first_field: "replies",
            second_route: ROUTE.to_owned(),
            second_field: "announcements",
        }
    );

    let mut across = other_channels();
    across.announcements = Some(ANNOUNCE.to_owned());
    assert_eq!(
        refused(vec![(ROUTE, announcing()), (OTHER, across)]),
        InvalidRoutes::ChannelTwice {
            channel: ANNOUNCE.to_owned(),
            first_route: ROUTE.to_owned(),
            first_field: "announcements",
            second_route: OTHER.to_owned(),
            second_field: "announcements",
        }
    );
}

#[test]
fn an_attachment_asks_for_the_replies_hold_then_the_announcements_hold() {
    let mut other = other_channels();
    other.announcements = Some("brenn:den.announce".to_owned());
    let mut run = Run::new(vec![(ROUTE, announcing()), (OTHER, other)]);
    run.attach(s(0));
    assert_eq!(
        run.take_actions(),
        vec![
            Action::Subscribe(replies_hold(REPLIES)),
            Action::Subscribe(announcements_hold()),
            Action::Subscribe(replies_hold(OTHER_REPLIES)),
            Action::Subscribe(Hold {
                channel: "brenn:den.announce".to_owned(),
                ..announcements_hold()
            }),
        ]
    );
}

#[test]
fn a_route_with_no_announcements_channel_holds_one_channel() {
    let mut run = Run::listening(channels(false, false));
    run.event(delivery(ANNOUNCE, text("Dinner is ready."), 1, 0), s(1));
    assert!(matches!(
        run.take_said().as_slice(),
        [Said::Dropped {
            reason: DropReason::UnexpectedChannel,
            ..
        }]
    ));
}

#[test]
fn each_hold_is_asked_again_after_its_own_trouble_and_leaves_the_other_alone() {
    // Unavailable: the announcements hold, with the replies hold held.
    let mut run = announcing_asked();
    run.subscribed(ANNOUNCE, Ok(Subscribed::Unavailable), s(10));
    assert_eq!(
        run.take_said(),
        vec![Said::NotListening {
            route: ROUTE.to_owned(),
            channel: ANNOUNCE.to_owned(),
            retry_in: RESUBSCRIBE_AFTER,
            failure: None,
        }]
    );
    run.time(s(40));
    assert_eq!(
        run.take_actions(),
        vec![Action::Subscribe(announcements_hold())]
    );
    run.event(
        delivery(REPLIES, text("<reply to=\"7\"/>Yes."), 1, 0),
        s(41),
    );
    assert!(matches!(run.take_said().as_slice(), [Said::Reply { .. }]));

    // Failed: the announcements hold, then dropped: the replies hold.
    let mut run = announcing_asked();
    run.subscribed(ANNOUNCE, Err(CallFailure::TimedOut), s(10));
    run.take();
    run.event(
        Event::SubscriptionDropped {
            channel: REPLIES.to_owned(),
        },
        s(20),
    );
    assert_eq!(
        run.take_said(),
        vec![Said::NotListening {
            route: ROUTE.to_owned(),
            channel: REPLIES.to_owned(),
            retry_in: RESUBSCRIBE_AFTER,
            failure: None,
        }]
    );
    run.time(s(42));
    assert_eq!(
        run.take_actions(),
        vec![Action::Subscribe(announcements_hold())],
        "the announcements hold's retry is its own"
    );
    run.time(s(50));
    assert_eq!(
        run.take_actions(),
        vec![Action::Subscribe(replies_hold(REPLIES))]
    );

    // Dropped: the announcements hold, with the replies hold held.
    let mut run = announcing_asked();
    run.subscribed(ANNOUNCE, open(), s(1));
    run.take();
    run.event(
        Event::SubscriptionDropped {
            channel: ANNOUNCE.to_owned(),
        },
        s(10),
    );
    assert!(matches!(
        run.take_said().as_slice(),
        [Said::NotListening { channel, .. }] if channel == ANNOUNCE
    ));
    run.time(s(40));
    assert_eq!(
        run.take_actions(),
        vec![Action::Subscribe(announcements_hold())]
    );
}

#[test]
fn a_superseded_answer_on_one_hold_leaves_the_other_alone() {
    let mut run = Run::one(announcing());
    run.attach(s(0));
    run.event(
        Event::SubscriptionDropped {
            channel: REPLIES.to_owned(),
        },
        s(1),
    );
    run.take();
    run.subscribed(REPLIES, open(), s(2));
    assert_eq!(run.take(), (vec![], vec![]), "the drop is the newer fact");
    run.subscribed(ANNOUNCE, open(), s(2));
    assert_eq!(
        run.take_said(),
        vec![Said::Listening {
            route: ROUTE.to_owned(),
            channel: ANNOUNCE.to_owned(),
            replay_count: 0,
            gap: None,
        }]
    );
}

#[test]
fn a_delivery_on_each_inbound_channel_is_said_as_its_kind() {
    let mut run = announcing_asked();
    run.subscribed(ANNOUNCE, open(), s(0));
    run.take();
    run.event(delivery(REPLIES, text("<reply to=\"7\"/>Yes."), 1, 0), s(1));
    assert!(matches!(
        run.take_said().as_slice(),
        [Said::Reply { origin, .. }] if origin.channel == REPLIES
    ));
    run.event(delivery(ANNOUNCE, text("Dinner is ready."), 1, 3), s(1));
    assert_eq!(
        run.take_said(),
        vec![
            overflow(3, None, PUBLISHED),
            Said::Announcement {
                route: ROUTE.to_owned(),
                origin: Origin {
                    channel: ANNOUNCE.to_owned(),
                    message_id: format!("{ANNOUNCE}/1/Dinner is ready."),
                    published_unix_ms: PUBLISHED,
                    released_unix_ms: None,
                    body: "Dinner is ready.".to_owned(),
                },
                reply: brain_codec::read_reply("Dinner is ready."),
                seq: 1,
                dropped: 3,
                age: Duration::from_millis(40),
                lifetime: s(30),
                expires_in: s(30) - Duration::from_millis(40),
            },
        ]
    );
}

#[test]
fn the_contract_names_the_announcements_channel() {
    let mut run = Run::one(RouteChannels {
        contract: Some(HELP.to_owned()),
        ..announcing()
    });
    run.attach(s(0));
    let (publish, _) = only_publish(
        run.take_actions()
            .into_iter()
            .filter(|action| matches!(action, Action::Publish { .. }))
            .collect(),
    );
    assert!(
        publish
            .text
            .contains(&format!("publish it on the channel `{ANNOUNCE}`")),
        "{}",
        publish.text
    );
}

// The first span: what is read before the hold's first answer, or among the
// rows it counts, may have been acted on by an earlier run.

#[test]
fn rows_at_or_below_the_first_replay_count_are_refused_replayed() {
    let mut run = announcing_asked();
    run.subscribed(ANNOUNCE, open_with(3), s(1));
    run.take();
    for seq in 1..=3 {
        assert_eq!(announced(&mut run, seq), REPLAYED);
    }
    assert_eq!(announced(&mut run, 4), Ok(4));
}

#[test]
fn with_a_first_replay_count_of_zero_the_first_row_is_an_announcement() {
    let mut run = announcing_asked();
    run.subscribed(ANNOUNCE, open_with(0), s(1));
    run.take();
    assert_eq!(announced(&mut run, 1), Ok(1));
}

#[test]
fn rows_before_the_first_answer_are_refused_replayed_on_both_kinds() {
    let mut run = Run::one(announcing());
    run.attach(s(0));
    run.take();
    for seq in [1, 2, 7] {
        assert_eq!(announced(&mut run, seq), REPLAYED);
        run.event(
            message(
                REPLIES,
                &format!("r{seq}"),
                seq,
                "Yes.",
                PUBLISHED,
                RECEIVED,
            ),
            s(1),
        );
        assert_eq!(one_outcome(&mut run, REPLIES), REPLAYED);
    }
    run.subscribed(ANNOUNCE, open_with(2), s(1));
    run.subscribed(REPLIES, open_with(2), s(1));
    run.take();
    assert_eq!(announced(&mut run, 2), REPLAYED);
    assert_eq!(announced(&mut run, 3), Ok(3));
    run.event(
        message(REPLIES, "r-2", 2, "Yes.", PUBLISHED, RECEIVED),
        s(1),
    );
    assert_eq!(one_outcome(&mut run, REPLIES), REPLAYED);
    run.event(
        message(REPLIES, "r-3", 3, "Yes.", PUBLISHED, RECEIVED),
        s(1),
    );
    assert_eq!(one_outcome(&mut run, REPLIES), Ok(3));
}

#[test]
fn a_replayed_reply_naming_no_turn_is_refused_not_said_as_a_reply() {
    let mut run = Run::one(announcing());
    run.attach(s(0));
    run.subscribed(REPLIES, open_with(3), s(0));
    run.take();
    run.event(delivery(REPLIES, text("It is four o'clock."), 1, 0), s(1));
    let said = run.take_said();
    let [
        Said::Refused {
            kind,
            reason,
            reply,
            ..
        },
    ] = said.as_slice()
    else {
        panic!("one refusal: {said:?}");
    };
    assert_eq!(*kind, Kind::Reply);
    assert_eq!(*reason, crate::Refusal::Replayed);
    assert_eq!(reply.answers(), Answers::Unnamed);
}

#[test]
fn trouble_in_the_first_span_keeps_rows_possibly_replayed_until_an_answer() {
    let troubles: [fn(&mut Run); 2] = [
        |run| run.subscribed(ANNOUNCE, Ok(Subscribed::Unavailable), s(10)),
        |run| run.subscribed(ANNOUNCE, Err(CallFailure::TimedOut), s(10)),
    ];
    for trouble in troubles {
        let mut run = announcing_asked();
        trouble(&mut run);
        run.take();
        assert_eq!(announced(&mut run, 1), REPLAYED);
        run.time(s(40));
        assert_eq!(
            run.take_actions(),
            vec![Action::Subscribe(announcements_hold())]
        );
        assert_eq!(announced(&mut run, 9), REPLAYED);
        run.subscribed(ANNOUNCE, open_with(1), s(40));
        run.take();
        assert_eq!(announced(&mut run, 1), REPLAYED);
        assert_eq!(announced(&mut run, 2), Ok(2));
    }
}

#[test]
fn after_the_first_span_rows_are_judged_by_seen_and_age_alone() {
    let mut run = announcing_asked();
    run.subscribed(ANNOUNCE, open_with(0), s(5));
    run.event(
        Event::SubscriptionDropped {
            channel: ANNOUNCE.to_owned(),
        },
        s(10),
    );
    run.take();
    assert_eq!(announced(&mut run, 1), Ok(1), "read while not held");
    run.time(s(40));
    assert_eq!(
        run.take_actions(),
        vec![Action::Subscribe(announcements_hold())]
    );
    assert_eq!(announced(&mut run, 1), Ok(1), "read before the answer");
    run.subscribed(ANNOUNCE, open_with(2), s(40));
    run.take();
    assert_eq!(
        announced(&mut run, 2),
        Ok(2),
        "a replay row of a later span"
    );
}

#[test]
fn a_resubscribe_after_the_first_span_hands_on_fresh_rows_and_refuses_old_ones() {
    let mut run = announcing_asked();
    run.subscribed(ANNOUNCE, open_with(0), s(1));
    run.take();
    assert_eq!(announced(&mut run, 5), Ok(5));
    run.event(
        Event::Detached {
            detail: "transport closed".to_owned(),
        },
        s(2),
    );
    run.attach(s(3));
    run.event(
        Event::Resubscribed {
            channel: ANNOUNCE.to_owned(),
            replay_count: 2,
            gap: None,
        },
        s(3),
    );
    run.take();
    run.event(
        message(
            ANNOUNCE,
            "old",
            1,
            "Old news.",
            PUBLISHED - 60_000,
            RECEIVED,
        ),
        s(3),
    );
    assert_eq!(one_outcome(&mut run, ANNOUNCE), EXPIRED);
    assert_eq!(announced(&mut run, 2), Ok(2));
    assert_eq!(announced(&mut run, 3), Ok(3));
}

#[test]
fn a_superseded_answer_does_not_set_the_count() {
    let mut run = announcing_asked();
    run.event(
        Event::Resubscribed {
            channel: ANNOUNCE.to_owned(),
            replay_count: 2,
            gap: None,
        },
        s(1),
    );
    run.take();
    run.subscribed(ANNOUNCE, open_with(0), s(2));
    assert_eq!(run.take(), (vec![], vec![]));
    assert_eq!(announced(&mut run, 2), REPLAYED);
    assert_eq!(announced(&mut run, 3), Ok(3));
}

#[test]
fn a_non_text_row_on_the_announcements_channel_is_not_text_at_any_seq() {
    let mut run = announcing_asked();
    let other = || Body::Other {
        content_type: Some("application/octet-stream".to_owned()),
        bytes: vec![1, 2, 3],
    };
    run.event(delivery(ANNOUNCE, other(), 1, 0), s(1));
    run.subscribed(ANNOUNCE, open_with(1), s(1));
    run.event(delivery(ANNOUNCE, other(), 1, 0), s(1));
    run.event(delivery(ANNOUNCE, other(), 2, 0), s(1));
    let reasons: Vec<_> = run
        .take_said()
        .into_iter()
        .filter_map(|said| match said {
            Said::Dropped { reason, .. } => Some(reason),
            _ => None,
        })
        .collect();
    assert_eq!(reasons, vec![DropReason::NotText; 3]);
}

#[test]
fn lifetimes_refuse_a_zero_a_default_above_the_most_and_one_above_the_longest() {
    assert_eq!(
        Lifetimes::new(Duration::ZERO, s(300)),
        Err(InvalidLifetimes::Zero)
    );
    assert_eq!(
        Lifetimes::new(s(30), Duration::ZERO),
        Err(InvalidLifetimes::Zero)
    );
    assert_eq!(
        Lifetimes::new(s(31), s(30)),
        Err(InvalidLifetimes::DefaultAboveMost)
    );
    assert_eq!(
        Lifetimes::new(s(30), Lifetimes::LONGEST + Duration::from_millis(1)),
        Err(InvalidLifetimes::AboveLongest)
    );
    assert_eq!(
        Lifetimes::new(s(u64::MAX), s(u64::MAX)),
        Err(InvalidLifetimes::AboveLongest)
    );
    let longest = Lifetimes::new(Lifetimes::LONGEST, Lifetimes::LONGEST).expect("the longest");
    assert_eq!(longest.most(), s(u64::from(u32::MAX)));
    let equal = Lifetimes::new(s(30), s(30)).expect("equal is allowed");
    assert_eq!((equal.default(), equal.most()), (s(30), s(30)));
}

/// What a reply of `body` published at `published`, released at `released`
/// and read at `received` is said as, on a replies hold past its first span.
fn aged(body: &str, published: i64, released: Option<i64>, received: i64) -> Said {
    let mut run = Run::listening(channels(false, false));
    run.event(
        Event::Delivery(Delivery {
            channel: REPLIES.to_owned(),
            message_id: "aged".to_owned(),
            body: text(body),
            sender: "system:harness".to_owned(),
            published_unix_ms: published,
            released_unix_ms: released,
            received_unix_ms: received,
            seq: 1,
            dropped: 0,
        }),
        s(1),
    );
    let said = run.take_said();
    <[Said; 1]>::try_from(said)
        .unwrap_or_else(|said| panic!("one said: {said:?}"))
        .into_iter()
        .next()
        .expect("one")
}

/// The refusal, age and lifetime of `said`, or `None` with its age and
/// lifetime where it was handed on.
fn verdict(said: &Said) -> (Option<crate::Refusal>, Duration, Duration) {
    match said {
        Said::Reply {
            age,
            lifetime,
            expires_in,
            ..
        } => {
            assert_eq!(*expires_in, *lifetime - *age);
            (None, *age, *lifetime)
        }
        Said::Refused {
            reason,
            age,
            lifetime,
            ..
        } => (Some(*reason), *age, *lifetime),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_message_older_than_its_lifetime_is_refused_expired() {
    let ms = Duration::from_millis;
    assert_eq!(
        verdict(&aged("Yes.", PUBLISHED, None, PUBLISHED + 30_000)),
        (None, s(30), s(30)),
        "an age equal to the lifetime does not exceed it"
    );
    assert_eq!(
        verdict(&aged("Yes.", PUBLISHED, None, PUBLISHED + 30_001)),
        (Some(crate::Refusal::Expired), ms(30_001), s(30))
    );
}

#[test]
fn a_scheduled_message_is_aged_from_its_release() {
    let ms = Duration::from_millis;
    let released = PUBLISHED + 3_600_000;
    assert_eq!(
        verdict(&aged("Yes.", PUBLISHED, Some(released), released + 500)),
        (None, ms(500), s(30))
    );
    assert_eq!(
        verdict(&aged(
            "Yes.",
            PUBLISHED,
            Some(PUBLISHED - 10_000),
            PUBLISHED + 500
        )),
        (None, ms(500), s(30)),
        "a release before the publish leaves the publish the stamp"
    );
}

#[test]
fn a_negative_age_is_zero() {
    assert_eq!(
        verdict(&aged("Yes.", PUBLISHED, None, PUBLISHED - 5_000)),
        (None, Duration::ZERO, s(30))
    );
}

#[test]
fn a_lifetime_mark_is_honoured_and_held_to_the_most() {
    assert_eq!(
        verdict(&aged(
            "<lifetime s=\"120\"/>Yes.",
            PUBLISHED,
            None,
            PUBLISHED + 100_000
        )),
        (None, s(100), s(120))
    );
    assert_eq!(
        verdict(&aged(
            "<lifetime s=\"5\"/>Yes.",
            PUBLISHED,
            None,
            PUBLISHED + 6_000
        )),
        (Some(crate::Refusal::Expired), s(6), s(5))
    );
    assert_eq!(
        verdict(&aged(
            "<lifetime s=\"9000\"/>Yes.",
            PUBLISHED,
            None,
            PUBLISHED + 301_000
        )),
        (Some(crate::Refusal::Expired), s(301), s(300))
    );
}

#[test]
fn an_old_first_span_row_is_refused_replayed_not_expired() {
    let mut run = announcing_asked();
    run.subscribed(ANNOUNCE, open_with(1), s(1));
    run.take();
    run.event(
        message(
            ANNOUNCE,
            "old",
            1,
            "Old news.",
            PUBLISHED - 600_000,
            RECEIVED,
        ),
        s(1),
    );
    let said = run.take_said();
    assert!(
        matches!(
            said.as_slice(),
            [Said::Refused { reason: crate::Refusal::Replayed, age, kind: Kind::Announcement, .. }]
                if *age == Duration::from_millis(600_040)
        ),
        "{said:?}"
    );
}

#[test]
fn a_row_seen_before_is_dropped_seen_in_a_fresh_tail_and_an_epoch_gap() {
    for gap in [None, Some(Gap::EpochChanged)] {
        let mut run = announcing_asked();
        run.subscribed(ANNOUNCE, open_with(0), s(1));
        run.take();
        run.event(
            message(
                ANNOUNCE,
                "a",
                1,
                "<volume hold=\"-6\"/>One.",
                PUBLISHED,
                RECEIVED,
            ),
            s(1),
        );
        assert_eq!(one_outcome(&mut run, ANNOUNCE), Ok(1));
        run.event(
            Event::SubscriptionDropped {
                channel: ANNOUNCE.to_owned(),
            },
            s(2),
        );
        run.time(s(40));
        run.subscribed(
            ANNOUNCE,
            Ok(Subscribed::Open {
                replay_count: 2,
                gap,
            }),
            s(40),
        );
        run.take();
        run.event(
            message(
                ANNOUNCE,
                "a",
                1,
                "<volume hold=\"-6\"/>One.",
                PUBLISHED,
                RECEIVED,
            ),
            s(40),
        );
        let said = run.take_said();
        assert!(
            matches!(
                said.as_slice(),
                [Said::Dropped {
                    reason: DropReason::Seen,
                    seq: 1,
                    ..
                }]
            ),
            "nothing of a seen row is read again, its settings included: {said:?}"
        );
        assert_eq!(announced(&mut run, 2), Ok(2));
    }
}

#[test]
fn the_seventeenth_oldest_id_is_forgotten() {
    let mut run = Run::listening(channels(false, false));
    for n in 0..=SEEN_MESSAGES {
        run.event(
            message(
                REPLIES,
                &format!("m{n}"),
                1 + n as u64,
                "Yes.",
                PUBLISHED,
                RECEIVED,
            ),
            s(1),
        );
    }
    run.take();
    run.event(message(REPLIES, "m1", 1, "Yes.", PUBLISHED, RECEIVED), s(1));
    assert_eq!(one_outcome(&mut run, REPLIES), SEEN);
    run.event(message(REPLIES, "m0", 1, "Yes.", PUBLISHED, RECEIVED), s(1));
    assert_eq!(
        one_outcome(&mut run, REPLIES),
        Ok(1),
        "the oldest of seventeen is no longer among the seen"
    );
}

/// An announcing route whose announcements hold is past its first span:
/// answered open, a row read at `PUBLISHED`, then dropped and asked for
/// again, its answer outstanding.
fn re_asked() -> Run {
    let mut run = announcing_asked();
    run.subscribed(ANNOUNCE, open_with(0), s(1));
    run.event(message(ANNOUNCE, "a", 1, "One.", PUBLISHED, RECEIVED), s(1));
    run.event(
        Event::SubscriptionDropped {
            channel: ANNOUNCE.to_owned(),
        },
        s(2),
    );
    run.time(s(40));
    run.take();
    run
}

fn missed(cause: MissedCause, after: Option<i64>, before: Option<i64>) -> Said {
    Said::Missed {
        route: ROUTE.to_owned(),
        kind: Kind::Announcement,
        channel: ANNOUNCE.to_owned(),
        cause,
        lost: None,
        after,
        before,
    }
}

fn overflow(lost: u64, after: Option<i64>, before: i64) -> Said {
    Said::Missed {
        route: ROUTE.to_owned(),
        kind: Kind::Announcement,
        channel: ANNOUNCE.to_owned(),
        cause: MissedCause::Overflow,
        lost: Some(lost),
        after,
        before: Some(before),
    }
}

/// `event` as a delivery whose `dropped` is `dropped`.
fn with_dropped(event: Event, dropped: u64) -> Event {
    let Event::Delivery(mut delivery) = event else {
        panic!("a delivery");
    };
    delivery.dropped = dropped;
    Event::Delivery(delivery)
}

fn missed_of(said: &[Said]) -> Vec<&Said> {
    said.iter()
        .filter(|s| matches!(s, Said::Missed { .. }))
        .collect()
}

#[test]
fn a_later_span_with_a_stated_gap_says_missed_once_with_and_without_rows() {
    let later = PUBLISHED + 60_000;
    let mut run = re_asked();
    run.subscribed(
        ANNOUNCE,
        Ok(Subscribed::Open {
            replay_count: 2,
            gap: Some(Gap::BeyondRetained),
        }),
        s(40),
    );
    assert!(
        missed_of(&run.take_said()).is_empty(),
        "the first row is awaited"
    );
    run.event(message(ANNOUNCE, "b", 1, "Two.", later, later + 40), s(40));
    run.event(
        message(ANNOUNCE, "c", 2, "Three.", later, later + 40),
        s(40),
    );
    let said = run.take_said();
    assert_eq!(
        missed_of(&said),
        vec![&missed(
            MissedCause::BeyondRetained,
            Some(PUBLISHED),
            Some(later)
        )]
    );

    let mut run = re_asked();
    run.subscribed(
        ANNOUNCE,
        Ok(Subscribed::Open {
            replay_count: 0,
            gap: Some(Gap::EpochChanged),
        }),
        s(40),
    );
    assert_eq!(
        missed_of(&run.take_said()),
        vec![&missed(MissedCause::EpochChanged, Some(PUBLISHED), None)]
    );
}

#[test]
fn a_full_window_whose_first_row_is_unseen_says_missed_read_before_or_after_the_answer() {
    let later = PUBLISHED + 60_000;
    let rows = |run: &mut Run| {
        for seq in 1..=4 {
            run.event(
                message(
                    ANNOUNCE,
                    &format!("n{seq}"),
                    seq,
                    "New.",
                    later + seq as i64,
                    later + 100,
                ),
                s(40),
            );
        }
    };
    let expected = missed(MissedCause::WindowFull, Some(PUBLISHED), Some(later + 1));

    let mut run = re_asked();
    run.subscribed(ANNOUNCE, open_with(4), s(40));
    rows(&mut run);
    assert_eq!(missed_of(&run.take_said()), vec![&expected], "answer first");

    let mut run = re_asked();
    rows(&mut run);
    run.subscribed(ANNOUNCE, open_with(4), s(40));
    assert_eq!(missed_of(&run.take_said()), vec![&expected], "rows first");
}

#[test]
fn a_later_span_whose_first_row_is_not_text_says_missed_after_its_drop() {
    let later = PUBLISHED + 60_000;
    let other_at_1 = Event::Delivery(Delivery {
        channel: ANNOUNCE.to_owned(),
        message_id: "other".to_owned(),
        body: Body::Other {
            content_type: Some("application/octet-stream".to_owned()),
            bytes: vec![1, 2, 3],
        },
        sender: "system:harness".to_owned(),
        published_unix_ms: later,
        released_unix_ms: None,
        received_unix_ms: later + 40,
        seq: 1,
        dropped: 0,
    });
    for (replay_count, gap, cause) in [
        (2, Some(Gap::BeyondRetained), MissedCause::BeyondRetained),
        (4, None, MissedCause::WindowFull),
    ] {
        let mut run = re_asked();
        run.subscribed(ANNOUNCE, Ok(Subscribed::Open { replay_count, gap }), s(40));
        assert!(
            missed_of(&run.take_said()).is_empty(),
            "the first row is awaited"
        );
        run.event(other_at_1.clone(), s(40));
        let said = run.take_said();
        assert!(
            matches!(
                said.as_slice(),
                [
                    Said::Dropped {
                        reason: DropReason::NotText,
                        seq: 1,
                        ..
                    },
                    Said::Missed { .. }
                ]
            ),
            "{said:?}"
        );
        assert_eq!(
            missed_of(&said),
            vec![&missed(cause, Some(PUBLISHED), Some(later))]
        );
        run.event(message(ANNOUNCE, "n2", 2, "New.", later, later + 40), s(40));
        assert!(
            missed_of(&run.take_said()).is_empty(),
            "said once for the span"
        );
    }
}

#[test]
fn no_missed_for_a_seen_first_row_a_short_window_or_the_first_span() {
    // A full window whose first row was read before.
    let mut run = re_asked();
    run.subscribed(ANNOUNCE, open_with(4), s(40));
    run.event(
        message(ANNOUNCE, "a", 1, "One.", PUBLISHED, RECEIVED),
        s(40),
    );
    for seq in 2..=4 {
        run.event(
            message(
                ANNOUNCE,
                &format!("n{seq}"),
                seq,
                "New.",
                PUBLISHED,
                RECEIVED,
            ),
            s(40),
        );
    }
    assert!(missed_of(&run.take_said()).is_empty());

    // A short window, none of it seen, no gap.
    let mut run = re_asked();
    run.subscribed(ANNOUNCE, open_with(3), s(40));
    for seq in 1..=3 {
        run.event(
            message(
                ANNOUNCE,
                &format!("n{seq}"),
                seq,
                "New.",
                PUBLISHED,
                RECEIVED,
            ),
            s(40),
        );
    }
    assert!(missed_of(&run.take_said()).is_empty());

    // The first span, with a gap and a full window.
    let mut run = announcing_asked();
    run.subscribed(
        ANNOUNCE,
        Ok(Subscribed::Open {
            replay_count: 4,
            gap: Some(Gap::BeyondRetained),
        }),
        s(1),
    );
    assert!(missed_of(&run.take_said()).is_empty());
    for seq in 1..=4 {
        assert_eq!(announced(&mut run, seq), REPLAYED);
    }
    assert!(missed_of(&run.take_said()).is_empty());
}

#[test]
fn a_delivery_with_dropped_says_overflow_before_the_row_in_the_first_span() {
    let mut run = announcing_asked();
    run.subscribed(ANNOUNCE, open_with(0), s(1));
    run.event(message(ANNOUNCE, "a", 1, "One.", PUBLISHED, RECEIVED), s(1));
    run.take();
    let at = PUBLISHED + 1_000;
    run.event(
        with_dropped(message(ANNOUNCE, "b", 2, "Two.", at, at + 40), 5),
        s(2),
    );
    let said = run.take_said();
    assert_eq!(said.len(), 2, "{said:?}");
    assert_eq!(said[0], overflow(5, Some(PUBLISHED), at));
    assert!(
        matches!(
            &said[1],
            Said::Announcement {
                seq: 2,
                dropped: 5,
                ..
            }
        ),
        "the row is read as any row is, its count kept: {said:?}"
    );

    run.event(message(ANNOUNCE, "c", 3, "Three.", at, at + 40), s(2));
    assert!(
        missed_of(&run.take_said()).is_empty(),
        "nothing for a dropped of zero"
    );
}

#[test]
fn an_overflow_before_the_first_answer_has_no_after_and_its_row_is_refused() {
    let mut run = announcing_asked();
    run.event(
        with_dropped(message(ANNOUNCE, "a", 1, "One.", PUBLISHED, RECEIVED), 2),
        s(1),
    );
    let said = run.take_said();
    assert_eq!(said.len(), 2, "{said:?}");
    assert_eq!(said[0], overflow(2, None, PUBLISHED));
    assert!(
        matches!(
            &said[1],
            Said::Refused {
                reason: crate::Refusal::Replayed,
                ..
            }
        ),
        "{said:?}"
    );
}

#[test]
fn an_overflow_on_a_row_published_before_after_still_names_the_two() {
    let mut run = announcing_asked();
    run.subscribed(ANNOUNCE, open_with(0), s(1));
    run.event(message(ANNOUNCE, "a", 1, "One.", PUBLISHED, RECEIVED), s(1));
    run.take();
    let early = PUBLISHED - 5_000;
    run.event(
        with_dropped(message(ANNOUNCE, "b", 2, "Two.", early, RECEIVED), 1),
        s(2),
    );
    assert_eq!(
        missed_of(&run.take_said()),
        vec![&overflow(1, Some(PUBLISHED), early)]
    );
}

#[test]
fn an_overflow_on_a_row_not_text_or_seen_comes_before_its_drop() {
    let at = PUBLISHED + 1_000;
    let other = Event::Delivery(Delivery {
        channel: ANNOUNCE.to_owned(),
        message_id: "other".to_owned(),
        body: Body::Other {
            content_type: Some("application/octet-stream".to_owned()),
            bytes: vec![1, 2, 3],
        },
        sender: "system:harness".to_owned(),
        published_unix_ms: at,
        released_unix_ms: None,
        received_unix_ms: at + 40,
        seq: 2,
        dropped: 4,
    });
    let seen = with_dropped(message(ANNOUNCE, "a", 2, "One.", at, at + 40), 4);
    for (event, reason) in [(other, DropReason::NotText), (seen, DropReason::Seen)] {
        let mut run = announcing_asked();
        run.subscribed(ANNOUNCE, open_with(0), s(1));
        run.event(message(ANNOUNCE, "a", 1, "One.", PUBLISHED, RECEIVED), s(1));
        run.take();
        run.event(event, s(2));
        let said = run.take_said();
        assert_eq!(said.len(), 2, "{said:?}");
        assert_eq!(said[0], overflow(4, Some(PUBLISHED), at));
        assert!(
            matches!(&said[1], Said::Dropped { reason: r, dropped: 4, .. } if *r == reason),
            "{said:?}"
        );
    }
}

#[test]
fn a_stated_gap_then_an_overflow_in_the_new_span_says_two() {
    let later = PUBLISHED + 60_000;
    let mut run = re_asked();
    run.subscribed(
        ANNOUNCE,
        Ok(Subscribed::Open {
            replay_count: 1,
            gap: Some(Gap::BeyondRetained),
        }),
        s(40),
    );
    run.event(message(ANNOUNCE, "b", 1, "Two.", later, later + 40), s(40));
    run.event(
        with_dropped(
            message(ANNOUNCE, "c", 2, "Three.", later + 5, later + 45),
            3,
        ),
        s(41),
    );
    assert_eq!(
        missed_of(&run.take_said()),
        vec![
            &missed(MissedCause::BeyondRetained, Some(PUBLISHED), Some(later)),
            &overflow(3, Some(later), later + 5),
        ],
        "the overflow's after is the last row read, not the span's noted after"
    );
}

fn saved_bytes(link: &Link) -> Vec<u8> {
    let mut bytes = Vec::new();
    link.save(&mut saved::Put::new(&mut bytes));
    bytes
}

/// Two routes: the first with a contract and an announcements channel.
fn saving_routes() -> Vec<(&'static str, RouteChannels)> {
    vec![
        (
            ROUTE,
            RouteChannels {
                announcements: Some(ANNOUNCE.to_owned()),
                ..channels(false, true)
            },
        ),
        (OTHER, other_channels()),
    ]
}

/// Attached once: the first route's replies hold answered unavailable, its
/// announcements hold open with two rows replayed and the first of them read,
/// its contract's publish unanswered, and the second route's subscribe
/// unanswered. Gives the contract's purpose.
fn mid_way_link() -> (Run, Purpose) {
    let mut run = Run::new(saving_routes());
    run.attach(s(0));
    let purpose = run
        .take_actions()
        .into_iter()
        .find_map(|action| match action {
            Action::Publish { purpose, .. } => Some(purpose),
            _ => None,
        })
        .expect("the contract's publish");
    run.subscribed(REPLIES, Ok(Subscribed::Unavailable), s(1));
    run.subscribed(
        ANNOUNCE,
        Ok(Subscribed::Open {
            replay_count: 2,
            gap: None,
        }),
        s(1),
    );
    run.event(delivery(ANNOUNCE, text("Replayed first."), 1, 0), s(1));
    run.take();
    (run, purpose)
}

/// Drives `run` on through retries, deliveries, answers and a second
/// attachment, gathering what it asks and says.
fn link_run_on(run: &mut Run, purpose: &Purpose) -> (Vec<Action>, Vec<Said>) {
    run.time(s(30));
    run.event(delivery(ANNOUNCE, text("Replayed."), 2, 0), s(31));
    run.event(delivery(ANNOUNCE, text("Live."), 3, 0), s(31));
    run.published(purpose.clone(), Ok(()));
    run.subscribed(
        OTHER_REPLIES,
        Ok(Subscribed::Open {
            replay_count: 0,
            gap: None,
        }),
        s(32),
    );
    run.event(
        Event::Detached {
            detail: "transport closed".to_owned(),
        },
        s(33),
    );
    run.attach(s(34));
    run.subscribed(REPLIES, Ok(Subscribed::Unavailable), s(35));
    run.time(s(70));
    run.take()
}

#[test]
fn a_restored_link_continues_as_the_saved_one() {
    let (mut original, purpose) = mid_way_link();
    let bytes = saved_bytes(&original.link);
    let mut restored = Run::new(saving_routes());
    let mut take = saved::Take::new(&bytes);
    restored.link.restore(&mut take).unwrap();
    take.finish().unwrap();
    assert_eq!(saved_bytes(&restored.link), bytes);

    let (actions, said) = link_run_on(&mut original, &purpose);
    assert_eq!(
        link_run_on(&mut restored, &purpose),
        (actions.clone(), said.clone())
    );
    assert!(actions.contains(&Action::Subscribe(replies_hold(REPLIES))));
    assert!(
        said.iter()
            .any(|s| matches!(s, Said::Announcement { seq: 3, .. }))
    );
    assert!(
        said.iter()
            .any(|s| matches!(s, Said::ContractPublished { .. }))
    );
}

#[test]
fn a_link_restored_mid_way_through_a_later_span_says_its_missed_as_the_saved_one() {
    let mut original = re_asked();
    let later = PUBLISHED + 60_000;
    original.event(message(ANNOUNCE, "n1", 1, "New.", later, later + 40), s(40));
    original.take();
    let bytes = saved_bytes(&original.link);
    let mut restored = Run::one(announcing());
    let mut take = saved::Take::new(&bytes);
    restored.link.restore(&mut take).unwrap();
    take.finish().unwrap();
    assert_eq!(saved_bytes(&restored.link), bytes);

    let go_on = |run: &mut Run| {
        run.subscribed(
            ANNOUNCE,
            Ok(Subscribed::Open {
                replay_count: 4,
                gap: Some(Gap::BeyondRetained),
            }),
            s(41),
        );
        run.event(
            message(ANNOUNCE, "a", 2, "One.", PUBLISHED, RECEIVED),
            s(41),
        );
        run.take()
    };
    let (actions, said) = go_on(&mut original);
    assert_eq!(go_on(&mut restored), (actions, said.clone()));
    assert_eq!(
        missed_of(&said),
        vec![&missed(
            MissedCause::BeyondRetained,
            Some(PUBLISHED),
            Some(later)
        )]
    );
    assert!(
        said.iter().any(|s| matches!(
            s,
            Said::Dropped {
                reason: DropReason::Seen,
                ..
            }
        )),
        "the seen ids were restored"
    );
}

#[test]
fn a_link_refuses_bytes_of_the_earlier_layout_and_too_many_seen_ids() {
    let (original, _) = mid_way_link();
    let mut bytes = saved_bytes(&original.link);
    bytes[..4].copy_from_slice(b"lnk1");
    let mut fresh = Run::new(saving_routes());
    assert!(matches!(
        fresh.link.restore(&mut saved::Take::new(&bytes)),
        Err(saved::Refused::Mark { .. })
    ));

    let mut put = Vec::new();
    {
        let mut put = saved::Put::new(&mut put);
        put.mark(LINK_MARK);
        put.usize(1);
        put.bool(false);
        put.option(None::<u64>, saved::Put::u64);
        put.option(None::<Duration>, saved::Put::duration);
        put.u8(0);
        put.usize(SEEN_MESSAGES + 1);
    }
    let mut one = Run::listening(channels(false, false));
    assert_eq!(
        one.link.restore(&mut saved::Take::new(&put)),
        Err(saved::Refused::Value { what: "seen ids" })
    );
}

#[test]
fn a_link_refused_changes_nothing() {
    let (original, _) = mid_way_link();
    let bytes = saved_bytes(&original.link);
    let refused = |run: &mut Run, bytes: &[u8]| {
        let before = saved_bytes(&run.link);
        let mut take = saved::Take::new(bytes);
        let refusal = run.link.restore(&mut take).unwrap_err();
        assert_eq!(take.left(), bytes.len());
        assert_eq!(saved_bytes(&run.link), before);
        refusal
    };

    // One route has fewer holds and no contract.
    let mut fewer = Run::one(other_channels());
    assert_eq!(
        refused(&mut fewer, &bytes),
        saved::Refused::Value { what: "holds" }
    );
    fewer.attach(s(0));
    assert_eq!(
        fewer.take_actions(),
        vec![Action::Subscribe(replies_hold(OTHER_REPLIES))]
    );

    // The same holds and no contract.
    let mut uncontracted = Run::new(vec![
        (
            ROUTE,
            RouteChannels {
                announcements: Some(ANNOUNCE.to_owned()),
                ..channels(false, false)
            },
        ),
        (OTHER, other_channels()),
    ]);
    assert_eq!(
        refused(&mut uncontracted, &bytes),
        saved::Refused::Value { what: "contracts" }
    );

    let mut fresh = Run::new(saving_routes());
    let mut wrong = bytes.clone();
    wrong[0] ^= 1;
    assert!(matches!(
        refused(&mut fresh, &wrong),
        saved::Refused::Mark { .. }
    ));
    assert!(matches!(
        refused(&mut fresh, &bytes[..bytes.len() - 1]),
        saved::Refused::Short { .. }
    ));

    // The attachment count, the last u64 before `attached`, below the one a
    // subscribe was asked on.
    let mut earlier = bytes.clone();
    let at = earlier.len() - 9;
    earlier[at..at + 8].copy_from_slice(&0u64.to_le_bytes());
    assert_eq!(
        refused(&mut fresh, &earlier),
        saved::Refused::Value { what: "attachment" }
    );
}
