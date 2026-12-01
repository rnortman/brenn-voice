//! The recording's summary, on series written in memory through the capture
//! stream's writer and its roll.

use serde_json::{Value, json};

use crate::series_walk_tests::{TestWalk, name, open_walk, script};
use crate::{
    FrameLogReader, LogMeta, SeriesSummary, SummaryError, summarize, summarize_series, write_header,
};

fn series(walk: TestWalk<'_>) -> SeriesSummary {
    summarize_series(walk).unwrap()
}

/// The fields a recording's summary shares with a file's, as JSON, segments
/// left out.
fn whole_but_segments(v: &Value) -> Value {
    let keys = [
        "header",
        "record_id",
        "hello",
        "capture",
        "frames_delivered",
        "frames_recorded",
        "duration_frames_s",
        "duration_clock_s",
        "discontinuities",
        "front_end_losses",
        "blocks",
        "short_blocks",
        "late",
        "wall_steps",
        "other_frames",
        "end",
    ];
    Value::Object(
        keys.iter()
            .map(|k| ((*k).to_owned(), v[k].clone()))
            .collect(),
    )
}

#[test]
fn a_rolled_series_sums_to_the_same_items_unrolled_but_for_its_segments() {
    let whole = script(&[]);
    let rolled = script(&[3, 5]);
    let one = summarize(FrameLogReader::new(&whole[0].1[..]).unwrap()).unwrap();
    let s = series(open_walk(&rolled));
    let one_json = serde_json::to_value(&one).unwrap();
    let s_json = serde_json::to_value(&s).unwrap();
    assert_eq!(whole_but_segments(&s_json), whole_but_segments(&one_json));
    assert_eq!(s.figures.frames_recorded, 1920);
    assert_eq!(s.figures.frames_delivered, 2080);
    assert_eq!(
        s.figures.discontinuities.len(),
        2,
        "{:?}",
        s.figures.discontinuities
    );
    assert_eq!(s.figures.front_end_losses.len(), 1);

    // The roll inside a segment leaves it open, as recorded; the later file
    // opens its own.
    assert_eq!(
        one.segments.len() + 1,
        s.figures.segments.len(),
        "{:?}",
        s.figures.segments
    );
    assert_eq!(s.figures.segments[0].end, None);
    assert_eq!(s.figures.segments[1].base_frame, 960);

    let closed: Vec<_> = s.files.iter().map(|f| f.closed).collect();
    assert_eq!(closed, ["rolled", "rolled", "ended"]);
    assert_eq!(s.files[0].first_frame, Some(0));
    assert_eq!(s.files[0].end_frame, Some(960));
    assert_eq!(s.files[1].rolled_from, Some(name(0)));
    assert_eq!(s.files[2].created_epoch_us, 9001);
    assert!(s.files[0].tail.is_none());
    assert!(s.files[1].tail.is_none());
    assert_eq!(s.files[2].tail.as_ref().unwrap().verdict, "ended");
    assert_eq!(s.missing.prefix, None);
    assert!(s.missing.between.is_empty());
    assert_eq!(s.tail.file, name(2));
    assert_eq!(s.tail.end, "ended");
    assert!(s.tail.unread.is_empty());

    assert_eq!(s_json["files"][0]["closed"], "rolled");
    assert_eq!(s_json["missing"], json!({"prefix": null, "between": []}));
    assert_eq!(s_json["tail"]["end"], "ended");
}

#[test]
fn a_missing_prefix_is_named_and_counted_from_the_first_surviving_index() {
    let files = script(&[3, 5]);
    let rest = files[1..].to_vec();
    let s = series(open_walk(&rest));
    let prefix = s.missing.prefix.as_ref().unwrap();
    assert_eq!(prefix.rolled_from, name(0));
    assert_eq!(prefix.files, Some(1));
    assert_eq!(s.files[0].first_frame, Some(960));
    assert_eq!(s.figures.frames_delivered, 2080 - 960);
    assert_eq!(s.figures.frames_recorded, 1920 - 960);
    assert_eq!(s.header["rolled_from"], Value::String(name(0)));
    let v = serde_json::to_value(&s).unwrap();
    assert_eq!(
        v["missing"]["prefix"],
        json!({"rolled_from": name(0), "files": 1})
    );
}

#[test]
fn a_missing_middle_is_named_with_its_indices_and_counted_in_what_was_delivered() {
    let files = script(&[3, 5]);
    let kept = vec![files[0].clone(), files[2].clone()];
    let s = series(open_walk(&kept));
    assert_eq!(s.missing.prefix, None);
    assert_eq!(s.missing.between.len(), 1);
    let between = &s.missing.between[0];
    assert_eq!(
        (
            between.after.as_str(),
            between.before.as_str(),
            between.files
        ),
        (name(0).as_str(), name(2).as_str(), 1)
    );
    assert_eq!(
        (between.from_frame, between.to_frame),
        (Some(960), Some(1280))
    );
    // The absent file's indices are delivered, not recorded.
    assert_eq!(s.figures.frames_delivered, 2080);
    assert_eq!(s.figures.frames_recorded, 1920 - 320);
    assert_eq!(s.files[0].closed, "rolled");
    assert_eq!(s.tail.end, "ended");
}

#[test]
fn a_refusal_ends_the_summary_and_is_its_tail() {
    let mut files = script(&[3, 5]);
    let file = files.iter_mut().find(|f| f.0 == name(1)).unwrap();
    let reader = FrameLogReader::new(&file.1[..]).unwrap();
    let mut meta: LogMeta = reader.meta().clone();
    let offset = reader.offset() as usize;
    meta.rolled_from = Some(name(7));
    let mut bytes = Vec::new();
    write_header(&mut bytes, &meta).unwrap();
    bytes.extend_from_slice(&file.1[offset..]);
    file.1 = bytes;

    let s = series(open_walk(&files));
    assert_eq!(s.tail.file, name(1));
    assert_eq!(s.tail.end, "refused");
    assert!(s.tail.reason.contains("rolled_from"), "{}", s.tail.reason);
    assert_eq!(s.tail.unread, [name(2)]);
    let closed: Vec<_> = s.files.iter().map(|f| f.closed).collect();
    assert_eq!(closed, ["rolled", "refused"]);
    assert!(s.files[1].tail.is_none());
    assert_eq!(s.figures.frames_recorded, 960);
    assert_eq!(s.figures.end, None);
}

#[test]
fn a_torn_last_file_is_the_tail_and_the_files_before_it_rolled() {
    let mut files = script(&[3, 5]);
    let last = &mut files[2].1;
    last.truncate(last.len() - 3);
    let s = series(open_walk(&files));
    assert_eq!(s.tail.end, "torn");
    assert_eq!(s.tail.reason, "end of file inside a record");
    let closed: Vec<_> = s.files.iter().map(|f| f.closed).collect();
    assert_eq!(closed, ["rolled", "rolled", "torn"]);
    assert_eq!(s.files[2].tail.as_ref().unwrap().verdict, "torn");
    assert_eq!(s.figures.end, None);
}

#[test]
fn a_last_file_that_ends_inside_its_header_is_a_torn_tail_of_no_file_read() {
    let mut files = script(&[3, 5]);
    files[2].1.clear();
    let s = series(open_walk(&files));
    assert_eq!(
        (s.tail.file.as_str(), s.tail.end),
        (name(2).as_str(), "torn")
    );
    let closed: Vec<_> = s.files.iter().map(|f| f.closed).collect();
    assert_eq!(closed, ["rolled", "rolled"]);
    assert!(s.files.iter().all(|f| f.tail.is_none()), "{:?}", s.files);
}

#[test]
fn a_first_file_with_no_hello_is_an_error_stating_the_tail() {
    let files = script(&[]);
    let reader = FrameLogReader::new(&files[0].1[..]).unwrap();
    let offset = reader.offset() as usize;
    let head_only = vec![(files[0].0.clone(), files[0].1[..offset].to_vec())];
    match summarize_series(open_walk(&head_only)) {
        Err(SummaryError::RecordingNoHello(t)) => {
            assert_eq!(t.file, name(0));
            assert_eq!(t.end, "unterminated");
        }
        other => panic!("{other:?}"),
    }
}
