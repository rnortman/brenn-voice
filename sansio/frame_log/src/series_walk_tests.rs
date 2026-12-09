//! The series walk's tests, on series written in memory through the capture
//! stream's own writer and its roll.

use wire_frames::wide::{FrontEndDropCause, LossCause, StreamEndReason};

use crate::capture_stream::{
    Block, End, Event, FrameWriter, Gap, Granted, Listing, Recording, SampleFormat, SeriesName,
};
use crate::test_logs::Cap;
use crate::{
    BuildSource, Closed, Device, DeviceControl, Epoch, FrameLogError, FrameLogReader, HostMicros,
    LogMeta, MissingBetween, MissingPrefix, Refusal, Run, SelectError, Selection, SeriesEnd,
    SeriesWalk, Step, Verdict, WriterBuild, WriterInfo, runs, series_walk, write_header,
    write_record,
};

const ID: &str = "0123456789abcdef0123456789abcdef";
const OTHER_ID: &str = "fedcba9876543210fedcba9876543210";

fn recording() -> Recording {
    Recording {
        record_id: ID.to_owned(),
        pod_id: "flex-bench".to_owned(),
        writer: WriterInfo {
            program: "flex_capture".to_owned(),
            build: WriterBuild {
                commit: "a".repeat(40),
                dirty: None,
                source: BuildSource::Caller,
            },
        },
        device: Device {
            selector: "L16K6Ch".to_owned(),
            card_index: 2,
            card_name: "L16K6Ch".to_owned(),
            card_long_name: "reSpeaker".to_owned(),
            pcm: "hw:2,0".to_owned(),
            usb_id: None,
            usb: None,
        },
        granted: Granted {
            rate_hz: 16_000,
            channels: 2,
            sample_format: SampleFormat::S16Le,
            period_frames: 320,
            buffer_frames: 5120,
        },
        layout: vec!["mic0".to_owned(), "mic1".to_owned()],
        device_control: DeviceControl { performed: true },
        device_state: None,
        timebase: crate::header::tests::timebase(),
    }
}

pub(crate) fn name(seq: u32) -> String {
    SeriesName {
        run: 1,
        record_id: ID.to_owned(),
        seq,
    }
    .to_string()
}

/// A capture written through the writer, rolled where the test says.
struct Series {
    rec: Recording,
    w: FrameWriter<Vec<u8>>,
    files: Vec<Vec<u8>>,
    mono: u64,
}

impl Series {
    fn new() -> Series {
        let rec = recording();
        let w = rec.open(Vec::new(), 77, HostMicros(1234)).unwrap();
        Series {
            rec,
            w,
            files: Vec::new(),
            mono: 77,
        }
    }

    fn block(&mut self, frames: u64) {
        self.block_with(frames, None);
    }

    fn dropped_block(&mut self, frames: u64) {
        self.block_with(frames, Some(FrontEndDropCause::QueueFull));
    }

    fn block_with(&mut self, frames: u64, front_end_dropped: Option<FrontEndDropCause>) {
        let first = self.w.position();
        self.mono += frames * 1_000_000 / 16_000;
        self.w
            .block(Block {
                mono_us: self.mono,
                wall_us: HostMicros(2000 + first),
                first_frame: first,
                backlog_frames: 0,
                pcm: (0..frames * 4).map(|i| (first * 4 + i) as u8).collect(),
                front_end_dropped,
            })
            .unwrap();
    }

    fn gap(&mut self, cause: LossCause, frames: Option<u64>) {
        let at = self.w.position();
        self.w
            .event(
                self.mono,
                Event::Gap(Gap {
                    cause,
                    at_frame: at,
                    frames,
                    wall_us: HostMicros(3000 + at),
                    detail: "lost".to_owned(),
                }),
            )
            .unwrap();
    }

    fn roll(&mut self) {
        let rec = self.rec.clone();
        self.roll_as(&rec);
    }

    /// Roll to a file whose header and head `rec` states.
    fn roll_as(&mut self, rec: &Recording) {
        let from = name(self.files.len() as u32);
        let created = HostMicros(9000 + self.files.len() as u64);
        let old = rec
            .roll(
                &mut self.w,
                Vec::new(),
                77,
                HostMicros(1234),
                created,
                &from,
            )
            .unwrap();
        self.files.push(old);
    }

    /// Write the capture's end and name the files.
    fn end(mut self) -> Vec<(String, Vec<u8>)> {
        let at = self.w.position();
        self.w
            .event(
                self.mono,
                Event::End(End {
                    reason: StreamEndReason::Stopped,
                    at_frame: at,
                    wall_us: HostMicros(4000 + at),
                    detail: String::new(),
                }),
            )
            .unwrap();
        self.stop()
    }

    /// Name the files, the last as far as it was written.
    fn stop(mut self) -> Vec<(String, Vec<u8>)> {
        self.files.push(self.w.get_ref().clone());
        self.files
            .into_iter()
            .enumerate()
            .map(|(i, bytes)| (name(i as u32), bytes))
            .collect()
    }
}

/// A rolled series' script, rolled before each item
/// `rolls` names: blocks, an overrun, a measured loss, a block the front end
/// did not take, and an end.
pub(crate) fn script(rolls: &[usize]) -> Vec<(String, Vec<u8>)> {
    let mut s = Series::new();
    for item in 0..8 {
        if rolls.contains(&item) {
            s.roll();
        }
        match item {
            0..=3 | 7 => s.block(320),
            4 => s.gap(LossCause::Overrun, None),
            5 => s.gap(LossCause::WriterBacklog, Some(160)),
            6 => s.dropped_block(320),
            _ => unreachable!(),
        }
    }
    s.end()
}

pub(crate) type Opener<'a> =
    Box<dyn FnMut(usize) -> Result<FrameLogReader<&'a [u8]>, FrameLogError> + 'a>;
pub(crate) type TestWalk<'a> = SeriesWalk<&'a [u8], Opener<'a>>;

/// A walk, not yet started, of `files`, given by name in any order, as one
/// recording.
pub(crate) fn open_walk<'a>(files: &'a [(String, Vec<u8>)]) -> TestWalk<'a> {
    let names: Vec<String> = files.iter().map(|f| f.0.clone()).collect();
    let selection = Selection::of_names(&names).unwrap();
    let ordered: Vec<&'a [u8]> = selection
        .names()
        .iter()
        .map(|n| files.iter().find(|f| &f.0 == n).unwrap().1.as_slice())
        .collect();
    let open: Opener<'a> = Box::new(move |i| FrameLogReader::new(ordered[i]));
    series_walk(selection, open).unwrap()
}

/// Walk `files`, given by name in any order, as one recording.
fn read<'a>(files: &'a [(String, Vec<u8>)]) -> (Vec<Step>, TestWalk<'a>) {
    let mut walk = open_walk(files);
    let steps = walk.by_ref().map(Result::unwrap).collect();
    (steps, walk)
}

/// A step with what a roll changes taken out: segment boundaries, and the
/// segment ids audio and losses carry.
fn essence(step: &Step) -> Option<String> {
    match step {
        Step::SegmentOpened { .. } | Step::SegmentClosed { .. } | Step::SegmentReplaced { .. } => {
            None
        }
        Step::Audio(a) => Some(format!(
            "audio {:?} {} {} {} {:?} {:?}",
            a.stamp, a.first_frame, a.frames, a.device_ts_us, a.jump, a.pcm
        )),
        Step::Loss {
            stamp,
            cause,
            at_frame,
            samples,
            mono_us,
            detail,
            ..
        } => Some(format!(
            "loss {stamp:?} {cause:?} {at_frame} {samples:?} {mono_us} {detail}"
        )),
        other => Some(format!("{other:?}")),
    }
}

fn essences(steps: &[Step]) -> Vec<String> {
    steps.iter().filter_map(essence).collect()
}

/// `files` with the header of the one named `seq` edited.
fn rehead(files: &mut [(String, Vec<u8>)], seq: u32, edit: impl FnOnce(&mut LogMeta)) {
    let file = files.iter_mut().find(|f| f.0 == name(seq)).unwrap();
    let reader = FrameLogReader::new(&file.1[..]).unwrap();
    let mut meta = reader.meta().clone();
    let offset = reader.offset() as usize;
    edit(&mut meta);
    let mut bytes = Vec::new();
    write_header(&mut bytes, &meta).unwrap();
    bytes.extend_from_slice(&file.1[offset..]);
    file.1 = bytes;
}

/// Assert the walk of `files` stopped at the file named `seq` with a refusal
/// `check` accepts, every earlier file's steps yielded and every later file
/// unread.
fn refused_at(files: &[(String, Vec<u8>)], seq: u32, check: impl FnOnce(&Refusal)) {
    let (steps, walk) = read(files);
    let tail = walk.tail().unwrap();
    assert_eq!(tail.file, name(seq));
    let SeriesEnd::Refused(refusal) = &tail.end else {
        panic!("not refused: {tail:?}")
    };
    check(refusal);
    assert_eq!(tail.name(), "refused");
    let names: Vec<String> = files.iter().map(|f| f.0.clone()).collect();
    let at = names.iter().position(|n| *n == name(seq)).unwrap();
    assert_eq!(tail.unread, names[at + 1..].to_vec());
    let read_files = walk.files();
    assert_eq!(read_files.len(), at + 1);
    assert_eq!(read_files[at].closed, Some(Closed::Refused));
    if at > 0 {
        let (before, _) = read(&files[..at]);
        assert_eq!(
            essences(&steps)[..essences(&before).len()],
            essences(&before)[..]
        );
    }
}

#[test]
fn a_rolled_series_reads_as_the_same_items_unrolled() {
    let whole = script(&[]);
    let rolled = script(&[3, 5]);
    assert_eq!(whole.len(), 1);
    assert_eq!(rolled.len(), 3);
    let (whole_steps, whole_walk) = read(&whole);
    let (steps, walk) = read(&rolled);
    assert_eq!(essences(&steps), essences(&whole_steps));
    assert_eq!(
        steps
            .iter()
            .filter(|s| matches!(s, Step::Hello { .. }))
            .count(),
        1
    );
    assert_eq!(
        steps
            .iter()
            .filter(|s| matches!(s, Step::Describe { .. }))
            .count(),
        1
    );
    assert_eq!(walk.meta(), whole_walk.meta());
    assert_eq!(walk.missing_prefix(), None);

    let files = walk.files();
    assert_eq!(files.len(), 3);
    let closed: Vec<_> = files.iter().map(|f| f.closed.unwrap().name()).collect();
    assert_eq!(closed, ["rolled", "rolled", "ended"]);
    // The roll inside a segment: the later file opens a segment where the
    // earlier one ended.
    assert_eq!(files[0].first_frame, Some(0));
    assert_eq!(files[0].end_frame, Some(960));
    assert_eq!(files[1].first_frame, Some(960));
    // The roll directly after a loss: the later file's first index is its
    // measured loss's.
    assert_eq!(files[1].end_frame, Some(1280));
    assert_eq!(files[2].first_frame, Some(1280));
    assert_eq!(files[2].end_frame, Some(1280 + 160 + 640));
    assert_eq!(
        files.iter().map(|f| f.frames_recorded).collect::<Vec<_>>(),
        [960, 320, 640]
    );
    assert_eq!(files[0].rolled_from, None);
    assert_eq!(files[1].rolled_from, Some(name(0)));
    assert_eq!(files[2].rolled_from, Some(name(1)));
    assert_eq!(files[1].created_epoch_us, HostMicros(9000));
    assert_eq!(files[2].created_epoch_us, HostMicros(9001));
    assert_eq!(
        files[0].tail.as_ref().unwrap().verdict,
        Verdict::Unterminated
    );

    let tail = walk.tail().unwrap();
    assert_eq!(tail.file, name(2));
    assert_eq!(tail.name(), "ended");
    assert!(tail.unread.is_empty());
    let SeriesEnd::Tail(t) = &tail.end else {
        panic!("{tail:?}")
    };
    assert_eq!(t.verdict, Verdict::Ended);
}

#[test]
fn a_first_file_absent_is_a_missing_prefix_and_the_walk_starts_at_the_first_surviving_index() {
    let files = script(&[3, 5]);
    let rest = files[1..].to_vec();
    let (steps, walk) = read(&rest);
    assert_eq!(walk.selection().missing_before(), Some(1));
    assert_eq!(
        walk.missing_prefix(),
        Some(&MissingPrefix {
            rolled_from: name(0),
            files: Some(1),
        })
    );
    assert!(matches!(steps[0], Step::Hello { .. }), "{:?}", steps[0]);
    assert!(matches!(steps[1], Step::Describe { .. }), "{:?}", steps[1]);
    let Step::SegmentOpened { start, .. } = &steps[2] else {
        panic!("{:?}", steps[2])
    };
    assert_eq!(start.base_sample_index, 960);
    assert_eq!(walk.files()[0].first_frame, Some(960));
    assert_eq!(walk.tail().unwrap().name(), "ended");
}

#[test]
fn a_whole_recording_states_no_missing_prefix() {
    let files = script(&[3]);
    let (_, walk) = read(&files);
    assert_eq!(walk.selection().missing_before(), Some(0));
    assert_eq!(walk.missing_prefix(), None);
}

#[test]
fn a_middle_file_absent_is_named_and_the_walk_reads_on() {
    let files = script(&[3, 5]);
    let kept = vec![files[2].clone(), files[0].clone()];
    let (steps, walk) = read(&kept);
    assert_eq!(walk.selection().names(), [name(0), name(2)]);
    assert_eq!(
        walk.selection().missing_between(),
        [MissingBetween {
            after: name(0),
            before: name(2),
            files: 1,
        }]
    );
    let read_files = walk.files();
    assert_eq!(read_files[0].closed, Some(Closed::Rolled));
    assert_eq!(read_files[0].end_frame, Some(960));
    assert_eq!(read_files[1].first_frame, Some(1280));
    assert_eq!(walk.tail().unwrap().name(), "ended");
    assert!(steps.iter().any(|s| matches!(s, Step::End { .. })));
}

#[test]
fn a_record_id_that_is_not_the_name_s_is_refused() {
    let mut s = Series::new();
    s.block(320);
    let other = Recording {
        record_id: OTHER_ID.to_owned(),
        ..s.rec.clone()
    };
    s.roll_as(&other);
    s.block(320);
    s.roll();
    s.block(320);
    let files = s.end();
    refused_at(&files, 1, |r| {
        assert_eq!(
            r,
            &Refusal::RecordId {
                expected: ID.to_owned(),
                found: OTHER_ID.to_owned(),
            }
        );
    });
}

#[test]
fn a_first_of_its_run_with_a_rolled_from_is_refused_at_once() {
    let files = script(&[3]);
    let lone = vec![(name(0), files[1].1.clone())];
    let (steps, walk) = read(&lone);
    assert!(steps.is_empty());
    assert_eq!(walk.files().len(), 1);
    let tail = walk.tail().unwrap();
    assert_eq!(
        tail.end,
        SeriesEnd::Refused(Refusal::RolledFrom {
            expected: None,
            found: Some(name(0)),
        })
    );
    assert!(tail.unread.is_empty());
}

#[test]
fn a_later_file_naming_no_file_before_it_is_refused() {
    let files = script(&[3]);
    let mut files = vec![files[0].clone(), (name(1), files[1].1.clone())];
    rehead(&mut files, 1, |m| m.rolled_from = None);
    refused_at(&files, 1, |r| {
        assert_eq!(
            r,
            &Refusal::RolledFrom {
                expected: Some(name(0)),
                found: None,
            }
        );
    });
}

#[test]
fn a_rolled_from_that_is_not_the_file_before_is_refused() {
    let mut files = script(&[3, 5]);
    rehead(&mut files, 2, |m| {
        m.rolled_from = Some("elsewhere.flog".to_owned())
    });
    refused_at(&files, 2, |r| {
        assert_eq!(
            r,
            &Refusal::RolledFrom {
                expected: Some(name(1)),
                found: Some("elsewhere.flog".to_owned()),
            }
        );
    });
}

#[test]
fn a_timebase_not_the_first_file_s_is_refused() {
    let mut files = script(&[3, 5]);
    rehead(&mut files, 1, |m| {
        let tb = m.capture.as_mut().unwrap().timebase.as_mut().unwrap();
        tb.epoch = Epoch::new(1, tb.epoch.first_seen_wall_us);
    });
    refused_at(&files, 1, |r| {
        let Refusal::Timebase { expected, found } = r else {
            panic!("{r:?}")
        };
        assert_eq!(expected.as_ref().unwrap().epoch.id, "0123456789abcdef");
        assert_eq!(found.as_ref().unwrap().epoch.id, "0000000000000001");
        assert!(r.to_string().contains("timebase"), "{r}");
    });
}

#[test]
fn a_hello_not_the_first_file_s_is_refused() {
    let mut s = Series::new();
    s.block(320);
    s.roll();
    s.block(320);
    let other = Recording {
        pod_id: "another-pod".to_owned(),
        ..s.rec.clone()
    };
    s.roll_as(&other);
    s.block(320);
    let files = s.end();
    refused_at(&files, 2, |r| {
        let Refusal::Hello { expected, found } = r else {
            panic!("{r:?}")
        };
        assert_eq!(expected.as_ref().unwrap().pod_id.as_str(), "flex-bench");
        assert_eq!(found.as_ref().unwrap().pod_id.as_str(), "another-pod");
    });
}

#[test]
fn a_describe_not_the_first_file_s_is_refused() {
    let mut s = Series::new();
    s.block(320);
    let other = Recording {
        layout: vec!["mic0".to_owned(), "mic9".to_owned()],
        ..s.rec.clone()
    };
    s.roll_as(&other);
    s.block(320);
    let files = s.end();
    refused_at(&files, 1, |r| {
        let Refusal::Describe { expected, found } = r else {
            panic!("{r:?}")
        };
        assert_eq!(expected.as_ref().unwrap().channel_names, ["mic0", "mic1"]);
        assert_eq!(found.as_ref().unwrap().channel_names, ["mic0", "mic9"]);
    });
}

/// A series of blocks of 320 frames rolled after `before` of them, the later
/// file holding one more.
fn rolled_after(before: usize) -> Vec<(String, Vec<u8>)> {
    let mut s = Series::new();
    for _ in 0..before {
        s.block(320);
    }
    s.roll();
    s.block(320);
    s.end()
}

#[test]
fn a_first_index_after_the_earlier_file_s_position_is_refused() {
    let a = rolled_after(3);
    let b = rolled_after(4);
    let files = vec![a[0].clone(), b[1].clone()];
    refused_at(&files, 1, |r| {
        assert_eq!(
            r,
            &Refusal::Join {
                expected: 960,
                found: 1280
            }
        );
    });
}

#[test]
fn a_first_index_before_the_earlier_file_s_position_is_refused() {
    let a = rolled_after(3);
    let c = rolled_after(2);
    let files = vec![a[0].clone(), c[1].clone()];
    refused_at(&files, 1, |r| {
        assert_eq!(
            r,
            &Refusal::Join {
                expected: 960,
                found: 640
            }
        );
    });
}

#[test]
fn across_absent_files_a_first_index_before_the_position_is_refused() {
    let a = rolled_after(3);
    let c = rolled_after(2);
    let mut files = vec![a[0].clone(), (name(2), c[1].1.clone())];
    rehead(&mut files, 2, |m| m.rolled_from = Some(name(1)));
    refused_at(&files, 2, |r| {
        assert_eq!(
            r,
            &Refusal::JoinBehind {
                position: 960,
                found: 640
            }
        );
    });
}

/// A non-last file whose own tail is `verdict`, followed by a later file.
fn not_rolled(edit: impl FnOnce(&mut Vec<u8>), verdict: &str) {
    let mut s = Series::new();
    s.block(320);
    let mut first = s.end().remove(0);
    edit(&mut first.1);
    let later = rolled_after(1).remove(1);
    let files = vec![first, later];
    refused_at(&files, 0, |r| {
        let Refusal::NotRolled { tail } = r else {
            panic!("{r:?}")
        };
        assert_eq!(tail.verdict.name(), verdict);
    });
}

#[test]
fn a_non_last_file_that_ended_is_refused() {
    not_rolled(|_| {}, "ended");
}

#[test]
fn a_non_last_file_that_tore_is_refused() {
    not_rolled(
        |bytes| {
            bytes.truncate(bytes.len() - 3);
        },
        "torn",
    );
}

#[test]
fn a_non_last_corrupt_file_is_refused() {
    not_rolled(
        |bytes| {
            write_record(bytes, HostMicros(1), &[0xff, 0xff, 0xff]).unwrap();
        },
        "corrupt",
    );
}

#[test]
fn the_last_file_s_tail_is_as_it_is() {
    let ended = script(&[3]);
    let (_, walk) = read(&ended);
    assert_eq!(walk.tail().unwrap().name(), "ended");

    let mut s = Series::new();
    s.block(320);
    s.roll();
    s.block(320);
    let files = s.stop();
    {
        let (_, walk) = read(&files);
        assert_eq!(walk.tail().unwrap().name(), "unterminated");
        assert_eq!(walk.files()[1].closed, Some(Closed::Unterminated));
    }

    let mut files = files;
    let last = &mut files[1].1;
    last.truncate(last.len() - 3);
    let (_, walk) = read(&files);
    let tail = walk.tail().unwrap();
    assert_eq!(tail.name(), "torn");
    assert_eq!(tail.reason(), "end of file inside a record");
    assert_eq!(walk.files()[1].closed, Some(Closed::Torn));
    assert_eq!(walk.files()[0].closed, Some(Closed::Rolled));
}

#[test]
fn a_last_file_that_ends_inside_its_header_is_the_torn_end() {
    let mut s = Series::new();
    s.block(320);
    s.roll();
    s.block(320);
    s.roll();
    let whole = s.stop();
    let header = FrameLogReader::new(&whole[2].1[..]).unwrap().offset() as usize;
    // Created and not yet written to, and cut inside the magic, the fixed
    // part and the metadata.
    for cut in [0, 2, 6, header - 1] {
        let mut files = whole.clone();
        files[2].1.truncate(cut);
        let (steps, walk) = read(&files);
        assert_eq!(
            steps.iter().filter(|s| matches!(s, Step::Audio(_))).count(),
            2
        );
        let tail = walk.tail().unwrap();
        assert_eq!(tail.file, name(2));
        assert_eq!(tail.name(), "torn", "cut at {cut}");
        assert!(tail.unread.is_empty());
        let SeriesEnd::Tail(t) = &tail.end else {
            panic!("{tail:?}")
        };
        assert_eq!((t.offset, t.open_segment), (0, None));
        let closed: Vec<_> = walk.files().iter().map(|f| f.closed).collect();
        assert_eq!(closed, [Some(Closed::Rolled), Some(Closed::Rolled)]);
        assert_eq!(walk.position(), Some(640));
    }

    // Not the last: a file that would not open.
    let mut files = whole.clone();
    files[1].1.clear();
    let mut walk = open_walk(&files);
    let mut failed = None;
    for step in walk.by_ref() {
        if let Err(e) = step {
            failed = Some(e.to_string());
        }
    }
    let failed = failed.unwrap();
    assert!(failed.starts_with(&name(1)), "{failed}");
    assert!(walk.tail().is_none());
}

#[test]
fn a_front_end_drop_and_its_audio_open_a_later_file() {
    let mut s = Series::new();
    s.block(320);
    s.roll();
    s.dropped_block(320);
    s.block(320);
    let files = s.end();
    let mut w = Series::new();
    w.block(320);
    w.dropped_block(320);
    w.block(320);
    let whole = w.end();
    let (steps, walk) = read(&files);
    let (whole_steps, _) = read(&whole);
    assert_eq!(essences(&steps), essences(&whole_steps));
    let later: Vec<&Step> = steps
        .iter()
        .skip_while(|s| !matches!(s, Step::Read { .. }))
        .skip(1)
        .take(2)
        .collect();
    assert!(matches!(later[0], Step::SegmentOpened { .. }), "{later:?}");
    assert!(
        matches!(
            later[1],
            Step::FrontEndDropped {
                first_frame: 320,
                frames: 320,
                cause: Some(FrontEndDropCause::QueueFull),
                ..
            }
        ),
        "{later:?}"
    );
    assert_eq!(walk.files()[1].first_frame, Some(320));
    assert_eq!(walk.tail().unwrap().name(), "ended");
}

#[test]
fn a_later_file_holding_only_its_head_carries_the_position() {
    // Last.
    let mut s = Series::new();
    s.block(320);
    s.roll();
    let files = s.stop();
    let (_, walk) = read(&files);
    let f = &walk.files()[1];
    assert_eq!((f.first_frame, f.end_frame), (None, None));
    assert_eq!(f.closed, Some(Closed::Unterminated));

    // In the middle: the file after it joins where the file before it ended.
    let mut s = Series::new();
    s.block(320);
    s.roll();
    s.roll();
    s.block(320);
    let files = s.end();
    let (_, walk) = read(&files);
    let f = walk.files();
    assert_eq!(f[1].first_frame, None);
    assert_eq!(f[1].closed, Some(Closed::Rolled));
    assert_eq!(f[2].first_frame, Some(320));
    assert_eq!(walk.tail().unwrap().name(), "ended");

    // And a file after it that does not join is refused.
    let mut s = Series::new();
    s.block(320);
    s.roll();
    s.roll();
    s.block(320);
    let mut files = s.end();
    let b = rolled_after(2);
    files[2].1 = b[1].1.clone();
    rehead(&mut files, 2, |m| m.rolled_from = Some(name(1)));
    refused_at(&files, 2, |r| {
        assert_eq!(
            r,
            &Refusal::Join {
                expected: 320,
                found: 640
            }
        );
    });
}

#[test]
fn a_series_whose_describe_states_schema_1_is_read() {
    let rec = recording();
    let mut first = Cap::with_schema(2, 16, 1);
    first.block(320, 0);
    first.block(320, 0);
    let mut second = Cap::with_schema(2, 16, 1);
    second.pos = first.pos;
    second.mono = first.mono;
    second.next_id = first.next_id;
    second.block(320, 0);
    let second = second.end(StreamEndReason::Stopped);
    let mut files = vec![(name(0), first.log.bytes), (name(1), second.bytes)];
    rehead(&mut files, 0, |m| *m = rec.meta(HostMicros(1), None));
    rehead(&mut files, 1, |m| {
        *m = rec.meta(HostMicros(2), Some(&name(0)))
    });
    let (steps, walk) = read(&files);
    let describes: Vec<u8> = steps
        .iter()
        .filter_map(|s| match s {
            Step::Describe { description, .. } => Some(description.schema),
            _ => None,
        })
        .collect();
    assert_eq!(describes, [1]);
    assert_eq!(walk.files()[1].first_frame, Some(640));
    assert_eq!(walk.tail().unwrap().name(), "ended");
}

#[test]
fn several_files_with_no_capture_in_a_header_are_refused() {
    let mut files = script(&[3]);
    rehead(&mut files, 1, |m| m.capture = None);
    refused_at(&files, 1, |r| assert_eq!(r, &Refusal::NoCapture));
}

#[test]
fn a_file_that_will_not_open_is_an_error_naming_it() {
    let files = script(&[3]);
    let names: Vec<String> = files.iter().map(|f| f.0.clone()).collect();
    let selection = Selection::of_names(&names).unwrap();
    let mut walk = series_walk(selection, |i| match i {
        0 => FrameLogReader::new(&files[0].1[..]),
        _ => FrameLogReader::new(&b"not a frame log"[..]),
    })
    .unwrap();
    let err = walk.find_map(Result::err).unwrap();
    assert!(err.to_string().starts_with(&name(1)), "{err}");
    assert!(walk.next().is_none());
    assert!(walk.tail().is_none());
}

#[test]
fn runs_are_found_by_run_and_record_id_with_their_files_by_seq() {
    let n = |run, id: &str, seq| {
        SeriesName {
            run,
            record_id: id.to_owned(),
            seq,
        }
        .to_string()
    };
    let listing = Listing::new([
        (n(2, ID, 1), Some(10)),
        (n(1, ID, 3), Some(10)),
        ("notes.txt".to_owned(), Some(10)),
        (n(2, ID, 0), Some(10)),
        (n(1, OTHER_ID, 0), Some(10)),
        (n(1, ID, 2), Some(10)),
    ]);
    let found = runs(&listing);
    let parsed = |run, id: &str, seq| SeriesName {
        run,
        record_id: id.to_owned(),
        seq,
    };
    assert_eq!(
        found,
        [
            Run {
                run: 1,
                record_id: ID.to_owned(),
                files: vec![parsed(1, ID, 2), parsed(1, ID, 3)],
            },
            Run {
                run: 1,
                record_id: OTHER_ID.to_owned(),
                files: vec![parsed(1, OTHER_ID, 0)],
            },
            Run {
                run: 2,
                record_id: ID.to_owned(),
                files: vec![parsed(2, ID, 0), parsed(2, ID, 1)],
            },
        ]
    );
    let s = Selection::of_run(&found[0]);
    assert_eq!(s.names(), [n(1, ID, 2), n(1, ID, 3)]);
    assert_eq!(s.missing_before(), Some(2));
    assert_eq!(s.run(), Some((1, ID)));
    assert_eq!(Selection::of_run(&found[1]).run(), Some((1, OTHER_ID)));
    assert!(s.missing_between().is_empty());
}

#[test]
fn every_selection_refusal() {
    let n = |run, id: &str, seq| {
        SeriesName {
            run,
            record_id: id.to_owned(),
            seq,
        }
        .to_string()
    };
    assert_eq!(Selection::of_names(&[]), Err(SelectError::NoName));
    assert_eq!(
        Selection::of_names(&[n(1, ID, 0), "other.flog".to_owned()]),
        Err(SelectError::NotSeries {
            name: "other.flog".to_owned()
        })
    );
    assert_eq!(
        Selection::of_names(&[n(1, ID, 0), n(2, ID, 1)]),
        Err(SelectError::TwoRuns {
            first: n(1, ID, 0),
            second: n(2, ID, 1)
        })
    );
    assert_eq!(
        Selection::of_names(&[n(1, ID, 0), n(1, OTHER_ID, 1)]),
        Err(SelectError::TwoRecordIds {
            first: n(1, ID, 0),
            second: n(1, OTHER_ID, 1)
        })
    );
    assert_eq!(
        Selection::of_names(&[n(1, ID, 4), n(1, ID, 0), n(1, ID, 4)]),
        Err(SelectError::Twice { name: n(1, ID, 4) })
    );

    // One name of any form is a recording; order is by seq.
    let one = Selection::of_names(&["take.flog".to_owned()]).unwrap();
    assert_eq!(one.names(), ["take.flog"]);
    assert_eq!(one.missing_before(), None);
    assert_eq!(one.run(), None);
    let s = Selection::of_names(&[n(1, ID, 5), n(1, ID, 1), n(1, ID, 2)]).unwrap();
    assert_eq!(s.names(), [n(1, ID, 1), n(1, ID, 2), n(1, ID, 5)]);
    assert_eq!(s.missing_before(), Some(1));
    assert_eq!(s.run(), Some((1, ID)));
    assert_eq!(
        s.missing_between(),
        [MissingBetween {
            after: n(1, ID, 2),
            before: n(1, ID, 5),
            files: 2,
        }]
    );
}

#[test]
fn one_file_of_any_name_with_a_rolled_from_is_a_missing_prefix() {
    let files = script(&[3]);
    let lone = vec![("take.flog".to_owned(), files[1].1.clone())];
    let (steps, walk) = read(&lone);
    assert_eq!(
        walk.missing_prefix(),
        Some(&MissingPrefix {
            rolled_from: name(0),
            files: None,
        })
    );
    assert!(!steps.is_empty());
    assert_eq!(walk.tail().unwrap().name(), "ended");
}
