use brain_codec::read_reply;
use brenn_stage::{EpochId, Span};

use super::*;

const ROUTE: &str = "kitchen";

const IDLE: Engaged = Engaged {
    listening: false,
    deciding: false,
    turn: false,
};

/// The figures every stage here is built with.
const QUIET: u64 = 1_600;
const WAIT: Duration = Duration::from_secs(2);

/// The reading every call is handed unless a test says otherwise.
const NOW: Duration = Duration::from_secs(100);

const REFERENCE: StreamKey = StreamKey(7);
const EPOCH: EpochId = EpochId(3);

const BEAMS: StreamKey = StreamKey(2);

/// Beam `channel` of the beams' stream.
fn place(channel: usize) -> Place {
    Place {
        stream: BEAMS,
        channel,
        direction: Direction::FixedBeam {
            angle: channel as f32 * 0.5,
        },
    }
}

fn id(count: u64) -> Id {
    Id::new(NonZeroU64::new(count).unwrap())
}

fn stage(most_waiting: usize) -> Announcements {
    Announcements::new(Config::new(most_waiting, QUIET, WAIT).unwrap())
}

/// The reference's frames `start..end`, in its one epoch.
fn at(start: u64, end: u64) -> Address {
    Address {
        stream: REFERENCE,
        epoch: EPOCH,
        span: Span::new(start, end).unwrap(),
    }
}

fn reference(stage: &mut Announcements, at: Address, active: bool, engaged: Engaged) -> Vec<Said> {
    collect(|said| stage.reference(at, active, engaged, &mut |s| said(s)))
}

/// Everything one call says.
fn collect(call: impl FnOnce(&mut dyn FnMut(Said))) -> Vec<Said> {
    let mut out = Vec::new();
    call(&mut |s| out.push(s));
    out
}

/// The lifetime every announcement here is given.
const LIFETIME: Duration = Duration::from_secs(30);

/// A life that ends `LIFETIME` after `NOW`.
fn life() -> Life {
    life_until(NOW + LIFETIME)
}

fn life_until(expires_at: Duration) -> Life {
    Life {
        lifetime: LIFETIME,
        expires_at,
    }
}

/// The message `body` came in, its id the body's.
fn origin(body: &str) -> Origin {
    Origin {
        channel: "ephemeral:pod.announcements".to_owned(),
        message_id: format!("id-{body}"),
        published_unix_ms: 1_800_000_000_000,
        released_unix_ms: None,
        body: body.to_owned(),
    }
}

fn take(stage: &mut Announcements, body: &str) -> Vec<Said> {
    take_living(stage, body, life())
}

fn take_living(stage: &mut Announcements, body: &str, life: Life) -> Vec<Said> {
    collect(|said| {
        stage.taken(ROUTE, read_reply(body), origin(body), life, &mut |s| {
            said(s)
        })
    })
}

fn offer(stage: &mut Announcements, engaged: Engaged) -> Vec<Said> {
    offer_at(stage, engaged, NOW)
}

fn offer_at(stage: &mut Announcements, engaged: Engaged, now: Duration) -> Vec<Said> {
    collect(|said| stage.offer(engaged, now, &mut |s| said(s)))
}

fn voice(
    stage: &mut Announcements,
    announcement: Id,
    fate: Fate,
) -> (Result<(), Misuse>, Vec<Said>) {
    let mut out = Vec::new();
    let result = stage.voice(announcement, fate, NOW, &mut |s| out.push(s));
    (result, out)
}

fn turn_began(stage: &mut Announcements) -> Vec<Said> {
    collect(|said| stage.turn_began(&mut |s| said(s)))
}

fn interrupted(stage: &mut Announcements, announcement: Id) -> Vec<Said> {
    collect(|said| stage.interrupted(announcement, &mut |s| said(s)))
}

fn began(count: u64) -> Said {
    Said::Began {
        announcement: id(count),
    }
}

fn say(count: u64, text: &str) -> Said {
    Said::Say {
        announcement: id(count),
        text: text.to_owned(),
        db: None,
    }
}

fn ended(count: u64, how: How) -> Said {
    Said::Ended {
        announcement: id(count),
        how,
    }
}

#[test]
fn config_refuses_a_bound_of_zero() {
    assert_eq!(Config::new(0, QUIET, WAIT), Err(InvalidConfig::NoneWaiting));
    assert!(Config::new(1, QUIET, WAIT).is_ok());
    assert!(Config::new(PORTED_WAITING, QUIET, WAIT).is_ok());
}

#[test]
fn config_refuses_zero_quiet_frames_and_zero_audible_wait() {
    assert_eq!(Config::new(1, 0, WAIT), Err(InvalidConfig::QuietFrames));
    assert_eq!(
        Config::new(1, QUIET, Duration::ZERO),
        Err(InvalidConfig::AudibleWait)
    );
    assert!(Config::new(1, 1, Duration::from_nanos(1)).is_ok());
}

#[test]
fn taken_waits_and_says_nothing_of_it() {
    let mut s = stage(PORTED_WAITING);
    assert_eq!(
        take(&mut s, "Dinner is ready."),
        vec![Said::Taken {
            announcement: id(1),
            route: ROUTE.to_owned(),
            reply: read_reply("Dinner is ready."),
        }]
    );
    assert_eq!(s.in_progress(), None);
    assert_eq!(
        take(&mut s, "Timer done."),
        vec![Said::Taken {
            announcement: id(2),
            route: ROUTE.to_owned(),
            reply: read_reply("Timer done."),
        }]
    );
    assert_eq!(s.in_progress(), None);
}

#[test]
fn taken_keeps_every_mark() {
    let mut s = stage(1);
    let body = "<reply/>Hi<listen/><continued/><pose name=\"nod\"/>";
    let said = take(&mut s, body);
    let [Said::Taken { reply, .. }] = said.as_slice() else {
        panic!("{said:?}");
    };
    assert_eq!(*reply, read_reply(body));
    assert!(reply.listen());
    assert!(reply.continued());
}

#[test]
fn backlogged_at_the_bound_with_the_one_in_progress_not_counted() {
    let mut s = stage(2);
    take(&mut s, "one");
    assert_eq!(offer(&mut s, IDLE), vec![began(1), say(1, "one")]);
    take(&mut s, "two");
    take(&mut s, "three");
    assert_eq!(
        take(&mut s, "four"),
        vec![Said::Dropped {
            route: ROUTE.to_owned(),
            reply: read_reply("four"),
            origin: origin("four"),
            life: life(),
            reason: DropReason::Backlogged,
        }]
    );
    // The dropped one minted nothing: the next taken after room is made is 4.
    voice(&mut s, id(1), Fate::Played).0.unwrap();
    assert_eq!(offer(&mut s, IDLE), vec![began(2), say(2, "two")]);
    let said = take(&mut s, "five");
    assert!(matches!(
        said.as_slice(),
        [Said::Taken { announcement, .. }] if *announcement == id(4)
    ));
}

fn expired(count: u64, body: &str, life: Life) -> [Said; 2] {
    [
        Said::Expired {
            announcement: id(count),
            route: ROUTE.to_owned(),
            reply: read_reply(body),
            origin: origin(body),
            life,
        },
        ended(count, How::Expired),
    ]
}

#[test]
fn one_waiting_past_its_life_expires_at_the_next_offer_while_engaged() {
    let mut s = stage(PORTED_WAITING);
    let short = life_until(NOW + Duration::from_secs(5));
    take_living(&mut s, "Short.", short);
    take(&mut s, "Long.");
    let engaged = Engaged { turn: true, ..IDLE };
    assert_eq!(
        offer_at(&mut s, engaged, NOW + Duration::from_secs(4)),
        vec![]
    );
    // At its expiry exactly, it goes; the other waits on.
    assert_eq!(
        offer_at(&mut s, engaged, NOW + Duration::from_secs(5)),
        expired(1, "Short.", short).to_vec()
    );
    assert_eq!(
        offer_at(&mut s, IDLE, NOW + Duration::from_secs(6)),
        vec![began(2), say(2, "Long.")]
    );
}

#[test]
fn expiry_drops_those_waiting_behind_one_in_progress_and_ahead_of_one_that_comes_up() {
    let mut s = stage(PORTED_WAITING);
    take(&mut s, "Now.");
    assert_eq!(offer(&mut s, IDLE), vec![began(1), say(1, "Now.")]);
    let short = life_until(NOW + Duration::from_secs(1));
    take_living(&mut s, "Second.", short);
    take(&mut s, "Third.");
    take_living(&mut s, "Fourth.", short);
    let later = NOW + Duration::from_secs(2);
    // With one in progress: both short ones expire, oldest first, and the
    // one in progress does not.
    let mut want = expired(2, "Second.", short).to_vec();
    want.extend(expired(4, "Fourth.", short));
    assert_eq!(offer_at(&mut s, IDLE, later), want);
    assert_eq!(s.in_progress(), Some(id(1)));
    s.voice(id(1), Fate::Played, later, &mut |_| {}).unwrap();

    // One expires ahead of one that then comes up, in the same call.
    take_living(&mut s, "Fifth.", life_until(later));
    let mut want = expired(5, "Fifth.", life_until(later)).to_vec();
    want.extend([began(3), say(3, "Third.")]);
    assert_eq!(offer_at(&mut s, IDLE, later), want);
}

#[test]
fn one_in_progress_does_not_expire() {
    let mut s = stage(PORTED_WAITING);
    let short = life_until(NOW + Duration::from_secs(1));
    take_living(&mut s, "Said.", short);
    assert_eq!(offer(&mut s, IDLE), vec![began(1), say(1, "Said.")]);
    assert_eq!(
        offer_at(&mut s, IDLE, NOW + Duration::from_secs(60)),
        vec![]
    );
    assert_eq!(s.in_progress(), Some(id(1)));
}

#[test]
fn offer_says_nothing_and_changes_nothing_while_engaged() {
    for engaged in [
        Engaged {
            listening: true,
            ..IDLE
        },
        Engaged {
            deciding: true,
            ..IDLE
        },
        Engaged { turn: true, ..IDLE },
    ] {
        let mut s = stage(PORTED_WAITING);
        take(&mut s, "Dinner is ready.");
        let before = s.clone();
        assert_eq!(offer(&mut s, engaged), vec![], "{engaged:?}");
        assert_eq!(s, before, "{engaged:?}");
    }
}

#[test]
fn offer_says_nothing_with_none_waiting() {
    let mut s = stage(PORTED_WAITING);
    let before = s.clone();
    assert_eq!(offer(&mut s, IDLE), vec![]);
    assert_eq!(s, before);
}

#[test]
fn offer_says_nothing_with_one_in_progress() {
    let mut s = stage(PORTED_WAITING);
    take(&mut s, "one");
    take(&mut s, "two");
    offer(&mut s, IDLE);
    let before = s.clone();
    assert_eq!(offer(&mut s, IDLE), vec![]);
    assert_eq!(s, before);
    assert_eq!(s.in_progress(), Some(id(1)));
}

#[test]
fn the_oldest_comes_up_first_and_the_next_after_it_ends() {
    let mut s = stage(PORTED_WAITING);
    take(&mut s, "one");
    take(&mut s, "two");
    assert_eq!(offer(&mut s, IDLE), vec![began(1), say(1, "one")]);
    assert_eq!(s.in_progress(), Some(id(1)));
    let (result, said) = voice(&mut s, id(1), Fate::Played);
    assert_eq!(result, Ok(()));
    assert_eq!(said, vec![ended(1, How::Played)]);
    assert_eq!(s.in_progress(), None);
    assert_eq!(offer(&mut s, IDLE), vec![began(2), say(2, "two")]);
}

#[test]
fn say_carries_the_speech_untrimmed() {
    let mut s = stage(1);
    take(&mut s, "  Dinner <pose name=\"nod\"/>is ready.  ");
    let said = offer(&mut s, IDLE);
    assert_eq!(said[1], say(1, "  Dinner is ready.  "));
}

#[test]
fn began_carries_no_mark_and_say_carries_its_db() {
    let mut s = stage(1);
    take(&mut s, "<volume db=\"-3\" hold=\"-10\"/>Dinner is ready.");
    assert_eq!(
        offer(&mut s, IDLE),
        vec![
            began(1),
            Said::Say {
                announcement: id(1),
                text: "Dinner is ready.".to_owned(),
                db: Some(-3.0),
            },
        ]
    );
}

#[test]
fn a_mark_with_no_db_asks_for_no_gain() {
    let mut s = stage(1);
    take(&mut s, "<volume hold=\"-10\"/>Dinner.");
    let said = offer(&mut s, IDLE);
    assert!(matches!(said[1], Said::Say { db: None, .. }), "{said:?}");
}

#[test]
fn a_silent_body_ends_silent_and_the_next_comes_up_in_the_same_call() {
    let mut s = stage(PORTED_WAITING);
    take(&mut s, "<volume hold=\"-10\"/>");
    take(&mut s, "  <frobnicate/>  ");
    take(&mut s, "Dinner.");
    assert_eq!(
        offer(&mut s, IDLE),
        vec![
            began(1),
            ended(1, How::Silent),
            began(2),
            ended(2, How::Silent),
            began(3),
            say(3, "Dinner."),
        ]
    );
    assert_eq!(s.in_progress(), Some(id(3)));
}

#[test]
fn silent_bodies_alone_leave_none_in_progress() {
    let mut s = stage(PORTED_WAITING);
    take(&mut s, "   ");
    assert_eq!(offer(&mut s, IDLE), vec![began(1), ended(1, How::Silent)]);
    assert_eq!(s.in_progress(), None);
    assert_eq!(offer(&mut s, IDLE), vec![]);
}

#[test]
fn turn_began_cuts_the_one_in_progress_once_and_leaves_those_waiting() {
    let mut s = stage(PORTED_WAITING);
    take(&mut s, "one");
    take(&mut s, "two");
    offer(&mut s, IDLE);
    assert_eq!(
        turn_began(&mut s),
        vec![
            Said::Cut {
                announcement: id(1)
            },
            Said::Interrupted {
                announcement: id(1),
                by: By::Turn,
            },
        ]
    );
    assert_eq!(turn_began(&mut s), vec![]);
    assert_eq!(s.in_progress(), Some(id(1)));
    let (result, said) = voice(&mut s, id(1), Fate::Cut);
    assert_eq!(result, Ok(()));
    assert_eq!(said, vec![ended(1, How::Cut)]);
    // The one waiting is still there, and waits out the turn.
    assert_eq!(offer(&mut s, Engaged { turn: true, ..IDLE }), vec![]);
    assert_eq!(offer(&mut s, IDLE), vec![began(2), say(2, "two")]);
}

#[test]
fn turn_began_with_none_in_progress_says_nothing() {
    let mut s = stage(PORTED_WAITING);
    take(&mut s, "one");
    let before = s.clone();
    assert_eq!(turn_began(&mut s), vec![]);
    assert_eq!(s, before);
}

#[test]
fn interrupted_for_the_one_in_progress() {
    let mut s = stage(PORTED_WAITING);
    take(&mut s, "one");
    offer(&mut s, IDLE);
    assert_eq!(
        interrupted(&mut s, id(1)),
        vec![Said::Interrupted {
            announcement: id(1),
            by: By::Wake,
        }]
    );
    assert_eq!(s.in_progress(), Some(id(1)));
    let (result, said) = voice(&mut s, id(1), Fate::Cut);
    assert_eq!(result, Ok(()));
    assert_eq!(said, vec![ended(1, How::Cut)]);
}

#[test]
fn interrupted_twice_says_once_and_a_turn_after_it_cuts_nothing() {
    let mut s = stage(PORTED_WAITING);
    take(&mut s, "one");
    offer(&mut s, IDLE);
    interrupted(&mut s, id(1));
    let before = s.clone();
    assert_eq!(interrupted(&mut s, id(1)), vec![]);
    assert_eq!(turn_began(&mut s), vec![]);
    assert_eq!(s, before);
}

#[test]
fn interrupted_naming_another_changes_nothing() {
    let mut s = stage(PORTED_WAITING);
    take(&mut s, "one");
    take(&mut s, "two");
    let before = s.clone();
    assert_eq!(interrupted(&mut s, id(1)), vec![]);
    assert_eq!(s, before);
    offer(&mut s, IDLE);
    let before = s.clone();
    assert_eq!(interrupted(&mut s, id(2)), vec![]);
    assert_eq!(interrupted(&mut s, id(7)), vec![]);
    assert_eq!(s, before);
}

#[test]
fn each_fate_ends_it() {
    for (fate, how) in [
        (Fate::Played, How::Played),
        (Fate::Cut, How::Cut),
        (Fate::Lost, How::Lost),
    ] {
        let mut s = stage(1);
        take(&mut s, "one");
        offer(&mut s, IDLE);
        let (result, said) = voice(&mut s, id(1), fate);
        assert_eq!(result, Ok(()));
        assert_eq!(said, vec![ended(1, how)]);
        assert_eq!(s.in_progress(), None);
    }
}

#[test]
fn an_interrupted_one_whose_play_had_finished_ends_played() {
    let mut s = stage(1);
    take(&mut s, "one");
    offer(&mut s, IDLE);
    interrupted(&mut s, id(1));
    let (result, said) = voice(&mut s, id(1), Fate::Played);
    assert_eq!(result, Ok(()));
    assert_eq!(said, vec![ended(1, How::Played)]);
}

#[test]
fn voice_refused_for_one_not_in_progress_changing_nothing() {
    let mut s = stage(PORTED_WAITING);
    take(&mut s, "one");
    take(&mut s, "two");
    let before = s.clone();
    assert_eq!(
        voice(&mut s, id(1), Fate::Played),
        (Err(Misuse::Unasked), vec![])
    );
    assert_eq!(s, before);
    offer(&mut s, IDLE);
    let before = s.clone();
    for other in [id(2), id(9)] {
        assert_eq!(
            voice(&mut s, other, Fate::Lost),
            (Err(Misuse::Unasked), vec![])
        );
    }
    assert_eq!(s, before);
    voice(&mut s, id(1), Fate::Played).0.unwrap();
    assert_eq!(
        voice(&mut s, id(1), Fate::Played),
        (Err(Misuse::Unasked), vec![])
    );
}

#[test]
fn a_clone_continues_as_the_original() {
    let mut s = stage(PORTED_WAITING);
    take(&mut s, "one");
    take(&mut s, "two");
    offer(&mut s, IDLE);
    let mut copy = s.clone();
    let steps = |stage: &mut Announcements| {
        let mut out = turn_began(stage);
        out.extend(voice(stage, id(1), Fate::Cut).1);
        out.extend(take(stage, "three"));
        out.extend(offer(stage, IDLE));
        out
    };
    assert_eq!(steps(&mut s), steps(&mut copy));
    assert_eq!(s, copy);
}

#[test]
fn owners_compare_by_kind_and_name() {
    let turn = Owner::Turn(TurnRef::new("41").unwrap());
    assert_eq!(turn, Owner::Turn(TurnRef::new("41").unwrap()));
    assert_ne!(turn, Owner::Turn(TurnRef::new("041").unwrap()));
    assert_ne!(turn, Owner::Announcement(id(41)));
    assert_eq!(Owner::Announcement(id(2)), Owner::Announcement(id(2)));
    assert_ne!(Owner::Announcement(id(2)), Owner::Announcement(id(3)));
    assert_eq!(id(41).get(), 41);
}

fn saved_bytes(stage: &Announcements) -> Vec<u8> {
    let mut bytes = Vec::new();
    stage.save(&mut saved::Put::new(&mut bytes));
    bytes
}

/// A stage of bound 2 with announcement 1 in progress and cut by a turn, 2
/// waiting with a volume mark and 3 waiting.
fn mid_way() -> Announcements {
    let mut stage = stage(2);
    take(&mut stage, "First.");
    offer(&mut stage, IDLE);
    take(&mut stage, "<volume db=\"-6\"/>Second.");
    take(&mut stage, "Third.");
    turn_began(&mut stage);
    stage
}

/// Drives `stage` on through every kind of call, gathering what it says.
fn run_on(stage: &mut Announcements) -> Vec<Said> {
    let mut out = Vec::new();
    out.extend(take(stage, "Dropped, the bound is full."));
    out.extend(offer(stage, IDLE));
    let (result, said) = voice(stage, id(1), Fate::Cut);
    result.unwrap();
    out.extend(said);
    out.extend(offer(stage, IDLE));
    out.extend(interrupted(stage, id(2)));
    let (result, said) = voice(stage, id(2), Fate::Played);
    result.unwrap();
    out.extend(said);
    out.extend(take(stage, "Fourth."));
    out.extend(offer(stage, IDLE));
    out
}

#[test]
fn a_restored_stage_continues_as_the_saved_one() {
    let original = mid_way();
    let bytes = saved_bytes(&original);
    let mut restored = stage(2);
    let mut take = saved::Take::new(&bytes);
    restored.restore(&mut take).unwrap();
    take.finish().unwrap();
    assert_eq!(restored, original);
    assert_eq!(saved_bytes(&restored), bytes);

    let mut original = original;
    let said = run_on(&mut original);
    assert_eq!(run_on(&mut restored), said);
    assert!(said.contains(&began(2)));
    assert!(said.contains(&Said::Say {
        announcement: id(2),
        text: "Second.".to_owned(),
        db: Some(-6.0),
    }));
    assert!(said.contains(&say(3, "Third.")));

    // A bound above the two waiting takes them.
    let mut wider = stage(3);
    let mut take = saved::Take::new(&bytes);
    wider.restore(&mut take).unwrap();
    take.finish().unwrap();
    assert_eq!(saved_bytes(&wider), bytes);
}

#[test]
fn a_restore_refused_changes_nothing() {
    let bytes = saved_bytes(&mid_way());
    let refused = |into: &mut Announcements, bytes: &[u8]| {
        let before = into.clone();
        let mut take = saved::Take::new(bytes);
        let refusal = into.restore(&mut take).unwrap_err();
        assert_eq!(take.left(), bytes.len());
        assert_eq!(*into, before);
        refusal
    };

    // Two waiting are more than a bound of one.
    let mut narrow = stage(1);
    assert_eq!(
        refused(&mut narrow, &bytes),
        saved::Refused::Value {
            what: "announcements waiting"
        }
    );
    assert_eq!(
        take(&mut narrow, "Still new."),
        vec![Said::Taken {
            announcement: id(1),
            route: ROUTE.to_owned(),
            reply: read_reply("Still new."),
        }]
    );

    let mut fresh = stage(2);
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

    // An announcement above the count minted.
    let mut unminted = Vec::new();
    let mut put = saved::Put::new(&mut unminted);
    put.mark(ANNOUNCEMENTS_MARK);
    put.u64(1);
    put.usize(0);
    put.bool(false);
    put.bool(true);
    put.u64(2);
    put.bool(false);
    assert_eq!(
        refused(&mut fresh, &unminted),
        saved::Refused::Value {
            what: "announcement"
        }
    );
}

#[test]
fn a_restored_waiting_announcement_keeps_its_deadline_and_ann2_bytes_are_refused() {
    let mut original = stage(2);
    let short = life_until(NOW + Duration::from_secs(3));
    take_living(&mut original, "Soon gone.", short);
    let bytes = saved_bytes(&original);
    let mut restored = stage(2);
    let mut take = saved::Take::new(&bytes);
    restored.restore(&mut take).unwrap();
    take.finish().unwrap();
    assert_eq!(
        offer_at(&mut restored, IDLE, NOW + Duration::from_secs(3)),
        expired(1, "Soon gone.", short).to_vec()
    );

    let mut old = bytes.clone();
    old[..4].copy_from_slice(b"ann2");
    let mut fresh = stage(2);
    let mut take = saved::Take::new(&old);
    assert!(matches!(
        fresh.restore(&mut take),
        Err(saved::Refused::Mark { .. })
    ));
}

#[test]
fn owners_read_back_equal_and_a_count_of_zero_is_refused() {
    for owner in [
        Owner::Turn(TurnRef::new("t-3").unwrap()),
        Owner::Announcement(id(7)),
    ] {
        let mut bytes = Vec::new();
        owner.save(&mut saved::Put::new(&mut bytes));
        let mut take = saved::Take::new(&bytes);
        assert_eq!(Owner::restore(&mut take).unwrap(), owner);
        take.finish().unwrap();
    }
    let zero = [1, 0, 0, 0, 0, 0, 0, 0, 0];
    let mut take = saved::Take::new(&zero);
    assert_eq!(
        Owner::restore(&mut take),
        Err(saved::Refused::Value {
            what: "announcement"
        })
    );
    assert_eq!(take.left(), zero.len());
}

const ASKS: &str = "<listen/>Your timer is done. Shall I set another?";
const ASKS_SPEECH: &str = "Your timer is done. Shall I set another?";

/// A stage told of beam 3, with an announcement that asks to listen in
/// progress as announcement 1.
fn asking() -> Announcements {
    let mut s = stage(PORTED_WAITING);
    s.heard(place(3));
    take(&mut s, ASKS);
    assert_eq!(offer(&mut s, IDLE), vec![began(1), say(1, ASKS_SPEECH)]);
    s
}

fn listen(count: u64, place: Place, after: Option<Address>) -> Said {
    Said::Listen {
        announcement: id(count),
        route: ROUTE.to_owned(),
        place,
        after,
    }
}

fn forgone(count: u64, why: Forgone) -> Said {
    Said::Forgone {
        announcement: id(count),
        why,
    }
}

#[test]
fn a_played_announcement_that_asks_listens_once_the_reference_is_quiet() {
    let mut s = asking();
    assert_eq!(reference(&mut s, at(0, 800), true, IDLE), vec![]);
    assert_eq!(reference(&mut s, at(800, 1_600), true, IDLE), vec![]);
    let (result, said) = voice(&mut s, id(1), Fate::Played);
    assert_eq!(result, Ok(()));
    assert_eq!(said, vec![ended(1, How::Played)]);
    assert_eq!(s.in_progress(), None);
    assert_eq!(reference(&mut s, at(1_600, 2_400), false, IDLE), vec![]);
    // One frame short of the figure.
    assert_eq!(reference(&mut s, at(2_400, 3_199), false, IDLE), vec![]);
    assert_eq!(
        reference(&mut s, at(3_199, 3_200), false, IDLE),
        vec![listen(1, place(3), Some(at(0, 1_600)))]
    );
    // Said once.
    assert_eq!(reference(&mut s, at(3_200, 6_400), false, IDLE), vec![]);
    assert_eq!(offer_at(&mut s, IDLE, NOW + WAIT), vec![]);
}

#[test]
fn the_span_runs_across_the_fate_and_an_active_block_puts_the_request_off() {
    let mut s = asking();
    // Inactive blocks before the fate are not counted, however many.
    assert_eq!(reference(&mut s, at(0, 2_000), false, IDLE), vec![]);
    reference(&mut s, at(2_000, 2_400), true, IDLE);
    voice(&mut s, id(1), Fate::Played).0.unwrap();
    assert_eq!(reference(&mut s, at(2_400, 3_200), false, IDLE), vec![]);
    // The last of the announcement's audio, after its fate was told.
    assert_eq!(reference(&mut s, at(3_200, 3_600), true, IDLE), vec![]);
    assert_eq!(reference(&mut s, at(3_600, 5_199), false, IDLE), vec![]);
    assert_eq!(
        reference(&mut s, at(5_199, 5_200), false, IDLE),
        vec![listen(1, place(3), Some(at(2_000, 3_600)))]
    );
}

#[test]
fn with_no_active_block_the_request_has_no_after() {
    let mut s = asking();
    voice(&mut s, id(1), Fate::Played).0.unwrap();
    assert_eq!(
        reference(&mut s, at(0, QUIET), false, IDLE),
        vec![listen(1, place(3), None)]
    );
}

#[test]
fn the_audible_wait_settles_the_request_at_an_offer_that_brings_nothing_up() {
    let mut s = asking();
    take(&mut s, "Next.");
    voice(&mut s, id(1), Fate::Played).0.unwrap();
    // While the request waits nothing comes up, the device idle.
    let before = s.clone();
    assert_eq!(offer(&mut s, IDLE), vec![]);
    assert_eq!(
        offer_at(&mut s, IDLE, NOW + WAIT - Duration::from_nanos(1)),
        vec![]
    );
    assert_eq!(s, before);
    assert_eq!(
        offer_at(&mut s, IDLE, NOW + WAIT),
        vec![listen(1, place(3), None)]
    );
    assert_eq!(
        offer_at(&mut s, IDLE, NOW + WAIT),
        vec![began(2), say(2, "Next.")]
    );
}

#[test]
fn with_no_place_told_the_request_is_forgone_at_the_fate() {
    let mut s = stage(PORTED_WAITING);
    take(&mut s, ASKS);
    take(&mut s, "Next.");
    offer(&mut s, IDLE);
    let (result, said) = voice(&mut s, id(1), Fate::Played);
    assert_eq!(result, Ok(()));
    assert_eq!(
        said,
        vec![ended(1, How::Played), forgone(1, Forgone::Nowhere)]
    );
    assert_eq!(reference(&mut s, at(0, QUIET), false, IDLE), vec![]);
    assert_eq!(offer(&mut s, IDLE), vec![began(2), say(2, "Next.")]);
}

#[test]
fn engaged_when_the_audio_is_over_the_request_is_forgone() {
    for engaged in [
        Engaged {
            listening: true,
            ..IDLE
        },
        Engaged {
            deciding: true,
            ..IDLE
        },
        Engaged { turn: true, ..IDLE },
    ] {
        let mut s = asking();
        voice(&mut s, id(1), Fate::Played).0.unwrap();
        assert_eq!(
            reference(&mut s, at(0, QUIET), false, engaged),
            vec![forgone(1, Forgone::Engaged)],
            "{engaged:?}"
        );
        assert_eq!(reference(&mut s, at(QUIET, 2 * QUIET), false, IDLE), vec![]);

        let mut s = asking();
        voice(&mut s, id(1), Fate::Played).0.unwrap();
        assert_eq!(
            offer_at(&mut s, engaged, NOW + WAIT),
            vec![forgone(1, Forgone::Engaged)],
            "{engaged:?}"
        );
    }
}

#[test]
fn the_request_names_the_place_held_when_it_is_settled() {
    assert_eq!(stage(PORTED_WAITING).place(), None);
    let mut s = asking();
    assert_eq!(s.place(), Some(place(3)));
    s.heard(place(1));
    assert_eq!(s.place(), Some(place(1)));
    voice(&mut s, id(1), Fate::Played).0.unwrap();
    s.heard(place(4));
    assert_eq!(s.place(), Some(place(4)));
    assert_eq!(
        reference(&mut s, at(0, QUIET), false, IDLE),
        vec![listen(1, place(4), None)]
    );
}

#[test]
fn a_body_cut_lost_interrupted_or_silent_never_listens() {
    let quiet_after = |s: &mut Announcements| {
        let mut out = reference(s, at(0, 2 * QUIET), false, IDLE);
        out.extend(offer_at(s, IDLE, NOW + 2 * WAIT));
        out
    };
    for fate in [Fate::Cut, Fate::Lost] {
        let mut s = asking();
        let (_, said) = voice(&mut s, id(1), fate);
        assert_eq!(said, vec![ended(1, fate.into())]);
        assert_eq!(quiet_after(&mut s), vec![], "{fate:?}");
    }

    let mut s = asking();
    interrupted(&mut s, id(1));
    let (_, said) = voice(&mut s, id(1), Fate::Played);
    assert_eq!(said, vec![ended(1, How::Played)]);
    assert_eq!(quiet_after(&mut s), vec![]);

    let mut s = asking();
    turn_began(&mut s);
    let (_, said) = voice(&mut s, id(1), Fate::Played);
    assert_eq!(said, vec![ended(1, How::Played)]);
    assert_eq!(quiet_after(&mut s), vec![]);

    let mut s = stage(PORTED_WAITING);
    s.heard(place(3));
    take(&mut s, "<listen/>  ");
    assert_eq!(offer(&mut s, IDLE), vec![began(1), ended(1, How::Silent)]);
    assert_eq!(quiet_after(&mut s), vec![]);
}

#[test]
fn a_body_without_listen_asks_nothing_whatever_the_reference_shows() {
    for blocks in [false, true] {
        let mut s = stage(PORTED_WAITING);
        s.heard(place(3));
        take(&mut s, "Dinner is ready.");
        take(&mut s, "Next.");
        offer(&mut s, IDLE);
        if blocks {
            reference(&mut s, at(0, 800), true, IDLE);
        }
        let (_, said) = voice(&mut s, id(1), Fate::Played);
        assert_eq!(said, vec![ended(1, How::Played)]);
        if blocks {
            assert_eq!(reference(&mut s, at(800, 800 + QUIET), false, IDLE), vec![]);
        }
        assert_eq!(offer(&mut s, IDLE), vec![began(2), say(2, "Next.")]);
    }
}

#[test]
fn a_lost_reference_starts_the_count_again_and_keeps_the_span() {
    let mut s = asking();
    reference(&mut s, at(0, 400), true, IDLE);
    voice(&mut s, id(1), Fate::Played).0.unwrap();
    assert_eq!(reference(&mut s, at(400, 1_400), false, IDLE), vec![]);
    s.reference_lost();
    assert_eq!(reference(&mut s, at(9_000, 10_599), false, IDLE), vec![]);
    assert_eq!(
        reference(&mut s, at(10_599, 10_600), false, IDLE),
        vec![listen(1, place(3), Some(at(0, 400)))]
    );
}

/// [`asking`], with announcement 2 waiting, its audio active over 0..800 and
/// its fate told: its request waits with 800 inactive frames counted.
fn in_the_wait() -> Announcements {
    let mut s = asking();
    take(&mut s, "Next.");
    reference(&mut s, at(0, 800), true, IDLE);
    voice(&mut s, id(1), Fate::Played).0.unwrap();
    reference(&mut s, at(800, 1_600), false, IDLE);
    s
}

fn restored(bytes: &[u8]) -> Announcements {
    let mut s = stage(PORTED_WAITING);
    let mut take = saved::Take::new(bytes);
    s.restore(&mut take).unwrap();
    take.finish().unwrap();
    s
}

#[test]
fn a_stage_saved_while_a_request_waits_continues_as_the_saved_one() {
    let run = |s: &mut Announcements| {
        let mut out = offer(s, IDLE);
        out.extend(reference(s, at(1_600, 2_399), false, IDLE));
        out.extend(reference(s, at(2_399, 2_400), false, IDLE));
        out.extend(offer(s, IDLE));
        out
    };
    let mut original = in_the_wait();
    let bytes = saved_bytes(&original);
    let mut copy = restored(&bytes);
    assert_eq!(copy, original);
    assert_eq!(saved_bytes(&copy), bytes);
    let said = run(&mut original);
    assert_eq!(
        said,
        vec![
            listen(1, place(3), Some(at(0, 800))),
            began(2),
            say(2, "Next.")
        ]
    );
    assert_eq!(run(&mut copy), said);

    // In progress, asking, with audio counted, and one waiting that also
    // asks, on another route.
    let mut original = asking();
    collect(|said| {
        original.taken("hall", read_reply(ASKS), origin(ASKS), life(), &mut |s| {
            said(s)
        })
    });
    reference(&mut original, at(0, 800), true, IDLE);
    let mut copy = restored(&saved_bytes(&original));
    assert_eq!(copy, original);
    let run = |s: &mut Announcements| {
        let (_, mut out) = voice(s, id(1), Fate::Played);
        out.extend(reference(s, at(800, 800 + QUIET), false, IDLE));
        out.extend(offer(s, IDLE));
        out.extend(voice(s, id(2), Fate::Played).1);
        out.extend(reference(s, at(800 + QUIET, 800 + 2 * QUIET), false, IDLE));
        out
    };
    let said = run(&mut original);
    assert_eq!(
        said,
        vec![
            ended(1, How::Played),
            listen(1, place(3), Some(at(0, 800))),
            began(2),
            say(2, ASKS_SPEECH),
            ended(2, How::Played),
            Said::Listen {
                announcement: id(2),
                route: "hall".to_owned(),
                place: place(3),
                after: None,
            },
        ]
    );
    assert_eq!(run(&mut copy), said);
}

#[test]
fn the_old_mark_and_a_request_with_no_place_or_beside_one_in_progress_are_refused() {
    let refused = |bytes: &[u8]| {
        let mut into = in_the_wait();
        let before = into.clone();
        let mut take = saved::Take::new(bytes);
        let refusal = into.restore(&mut take).unwrap_err();
        assert_eq!(take.left(), bytes.len());
        assert_eq!(into, before);
        refusal
    };

    let mut old = saved_bytes(&stage(1));
    old[..4].copy_from_slice(b"ann1");
    assert!(matches!(refused(&old), saved::Refused::Mark { .. }));

    let mut nowhere = Vec::new();
    let mut put = saved::Put::new(&mut nowhere);
    put.mark(ANNOUNCEMENTS_MARK);
    put.u64(1);
    put.usize(0);
    put.bool(false);
    put.bool(false);
    put.bool(true);
    put.u64(1);
    put.str(ROUTE);
    AudibleEnd::new().save(&mut put);
    assert_eq!(
        refused(&nowhere),
        saved::Refused::Value {
            what: "listen request"
        }
    );

    let mut beside = Vec::new();
    let mut put = saved::Put::new(&mut beside);
    put.mark(ANNOUNCEMENTS_MARK);
    put.u64(2);
    put.usize(0);
    put.bool(true);
    put.stream(place(3).stream);
    put.usize(place(3).channel);
    save_direction(&mut put, place(3).direction);
    put.bool(true);
    put.u64(2);
    put.bool(false);
    put.bool(true);
    put.str(ROUTE);
    AudibleEnd::new().save(&mut put);
    put.bool(true);
    put.u64(1);
    put.str(ROUTE);
    AudibleEnd::new().save(&mut put);
    assert_eq!(
        refused(&beside),
        saved::Refused::Value {
            what: "listen request"
        }
    );

    let bytes = saved_bytes(&in_the_wait());
    assert!(matches!(
        refused(&bytes[..bytes.len() - 1]),
        saved::Refused::Short { .. }
    ));
}
