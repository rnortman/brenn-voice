use brain_codec::read_reply;

use super::*;

const ROUTE: &str = "kitchen";

const IDLE: Engaged = Engaged {
    listening: false,
    deciding: false,
    turn: false,
};

fn id(count: u64) -> Id {
    Id::new(NonZeroU64::new(count).unwrap())
}

fn stage(most_waiting: usize) -> Announcements {
    Announcements::new(Config::new(most_waiting).unwrap())
}

/// Everything one call says.
fn collect(call: impl FnOnce(&mut dyn FnMut(Said))) -> Vec<Said> {
    let mut out = Vec::new();
    call(&mut |s| out.push(s));
    out
}

fn take(stage: &mut Announcements, body: &str) -> Vec<Said> {
    collect(|said| stage.taken(ROUTE, read_reply(body), &mut |s| said(s)))
}

fn offer(stage: &mut Announcements, engaged: Engaged) -> Vec<Said> {
    collect(|said| stage.offer(engaged, &mut |s| said(s)))
}

fn voice(
    stage: &mut Announcements,
    announcement: Id,
    fate: Fate,
) -> (Result<(), Misuse>, Vec<Said>) {
    let mut out = Vec::new();
    let result = stage.voice(announcement, fate, &mut |s| out.push(s));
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
        volume: None,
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
    assert_eq!(Config::new(0), Err(InvalidConfig::NoneWaiting));
    assert!(Config::new(1).is_ok());
    assert!(Config::new(PORTED_WAITING).is_ok());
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
fn began_carries_the_volume_mark_and_say_its_db() {
    let mut s = stage(1);
    take(&mut s, "<volume db=\"-3\" hold=\"-10\"/>Dinner is ready.");
    let mark = VolumeMark {
        db: Some(-3.0),
        hold_db: Some(-10.0),
        ..VolumeMark::default()
    };
    assert_eq!(
        offer(&mut s, IDLE),
        vec![
            Said::Began {
                announcement: id(1),
                volume: Some(mark),
            },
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
    let hold = VolumeMark {
        hold_db: Some(-10.0),
        ..VolumeMark::default()
    };
    assert_eq!(
        offer(&mut s, IDLE),
        vec![
            Said::Began {
                announcement: id(1),
                volume: Some(hold),
            },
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
    assert!(said.contains(&Said::Began {
        announcement: id(2),
        volume: Some(VolumeMark {
            db: Some(-6.0),
            ..VolumeMark::default()
        }),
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
