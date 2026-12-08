//! The process's tests, in-process through [`main_with`], on recordings and
//! turn records written into a temporary directory.
//!
//! **Clocks.** Every recording here is of `recorded_series`' stream, clock
//! and epoch, which are `turn_script`'s stream key and clock; the live run is
//! told that epoch, and its readings are the `Duration`s it keeps from zero.

use std::cell::RefCell;
use std::ffi::OsString;
use std::path::Path;
use std::rc::Rc;
use std::sync::OnceLock;

use brenn_stage::EpochId;
use bus::{End, Event, Facts};
use line_series::{Limits, LineSeries, Name};
use recorded_series::{
    Capture, ROLES, from_checkpoint, of, parsed, without_checkpoints, without_ts,
};
use serde_json::Value;
use settings::{Statement, quoted};
use statement_text::{restated, written};
use turn_front_end::{Record, Settings};
use turn_lines::{CHECKPOINT_EVENT, RECORD_KIND, Started};
use turn_script::{BLOCK, Rec, Taken, s};

use super::*;

/// The pod the recording's hello names.
const POD: &str = "flex-bench";
/// The live run's ledger tag, which its record's header states.
const TAG: &str = "t";

/// The statement of the live run and of every replay: `turn_script`'s
/// configuration, its retention at `retain_frames`.
fn statement_at(retain_frames: usize) -> String {
    turn_script::statement(retain_frames)
}

/// The pipeline `turn_front_end::build` builds from `text` over
/// `turn_script`'s stream, for the recording's pod with `turn_script`'s
/// block as its longest.
fn built(text: &str) -> turn_pipeline::Pipeline {
    turn_front_end::build(
        &settings_of(text),
        turn_script::CAPTURED,
        turn_script::CLOCK,
        turn_script::spec(),
        turn_script::models(),
        &Run {
            longest_block: BLOCK as u64,
            pod: POD,
            tag: TAG,
            resume: None,
        },
    )
    .unwrap()
}

/// The least retention the statement's pipeline takes over `turn_script`'s
/// stream, measured on a pipeline built once for the whole binary.
fn least() -> usize {
    static LEAST: OnceLock<usize> = OnceLock::new();
    *LEAST.get_or_init(|| {
        let least = built(&statement_at(2_000_000)).least_retain_frames();
        usize::try_from(least).unwrap()
    })
}

fn statement() -> String {
    statement_at(least())
}

fn settings_of(text: &str) -> Settings {
    let mut statement = Statement::parse(text).unwrap();
    let settings = Settings::read(&mut statement).unwrap();
    statement.finish().unwrap();
    settings
}

/// The header of the live run's record.
fn header() -> Started {
    turn_script::recorded_header(turn_lines::Detail::Decisions, TAG, 5_000_000)
}

/// What a process run gave: its status, stdout's lines and stderr.
struct Exit {
    code: u8,
    out: Vec<Value>,
    err: String,
}

impl Exit {
    fn shows_usage(&self) -> bool {
        self.err.contains(&cli::usage())
    }
}

/// The process run on `text` as its statement, with `flags` after
/// `--settings <FILE>`.
fn run_with(text: &str, flags: &[&OsString]) -> Exit {
    let line = written(text).with(flags.iter().copied().cloned());
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = main_with(&line.line, &mut out, &mut err);
    Exit {
        code,
        out: parsed(&out),
        err: String::from_utf8(err).unwrap(),
    }
}

fn word(s: &str) -> OsString {
    OsString::from(s)
}

/// The process run on `text` over the directory `dir`, its record to
/// `record_out`, with `extra` flags.
fn replay_in(text: &str, dir: &Path, record_out: &Path, extra: &[&OsString]) -> Exit {
    let mut flags = vec![
        word("--recording"),
        dir.as_os_str().to_owned(),
        word("--record-out"),
        record_out.as_os_str().to_owned(),
    ];
    flags.extend(extra.iter().copied().cloned());
    run_with(text, &flags.iter().collect::<Vec<_>>())
}

/// The bus attached.
fn attached() -> Taken {
    Taken::BusEvent(Event::Attached(Facts {
        session: "s-1".to_owned(),
        protocol: 6,
        max_body_bytes: 65_536,
        alert_granted: false,
    }))
}

/// The publish of the turn the run last started, accepted.
fn published(run: &turn_script::Run) -> Taken {
    Taken::Published {
        purpose: brain_link::Purpose::Utterance {
            route: turn_script::ROUTE.to_owned(),
            turn: run.turn(),
        },
        outcome: Ok(()),
    }
}

/// A whole turn, with the bus attached before the first block and ended
/// after the last: wake, a granted address, the utterance, said again after
/// a pause so that its first request is forgone, the forgone request's
/// stale answer, the longer one's transcript in hand and dropped when it is
/// said again, the longest's transcript in hand and decided on at the
/// reading after its settling, the publish and its outcome, a reply, the
/// play's start and end, the turn's end.
fn whole_turn(run: &mut turn_script::Run) {
    run.now = s(1);
    run.taken(attached());
    run.phrase_and_command();
    run.until(Rec::is_transcribe);
    let forgone = run.lent().address;
    run.say(2_000, oww_test_data::command_s16());
    run.until(|r| matches!(r, Rec::Forgo(a) if *a == forgone));
    run.until(Rec::is_transcribe);
    run.taken(Taken::Transcript {
        utterance: forgone,
        heard: Ok(turn_script::spoken("what time")),
    });
    run.transcript("what time");
    run.say(2_000, oww_test_data::command_s16());
    run.until(Rec::is_transcribe);
    run.now = s(2);
    run.transcript("what time is it");
    run.decided();
    let turn = run.turn();
    run.taken(published(run));
    run.taken(Taken::BusEvent(turn_script::reply(format!(
        "<reply to=\"{turn}\"/>It is noon."
    ))));
    run.voice(turn_script::started(1));
    run.sound(3_200);
    run.feed(3_200);
    run.now = s(3);
    run.voice(turn_ledger::Voice::Played);
    run.until(|r| matches!(r.turn(), Some(turn_ledger::Said::Ended { .. })));
    run.now = s(4);
    run.taken(Taken::BusEnded(End::Closed));
}

/// `files` written into `dir`.
fn write_files(dir: &Path, files: &[(String, Vec<u8>)]) {
    for (name, bytes) in files {
        std::fs::write(dir.join(name), bytes).unwrap();
    }
}

/// The turn record of run 1 of the recording in `dir`, rolled at 2 KiB.
fn record_series(dir: &Path) -> LineSeries {
    LineSeries::open(
        dir,
        Name::first(RECORD_KIND, 1, recorded_series::ID).unwrap(),
        Limits::new(2_048, 1 << 30).unwrap(),
        |_: &Name, _| {},
    )
    .unwrap()
}

/// Every line of run 1's turn record in `dir`, parsed.
fn record_in(dir: &Path) -> Vec<Value> {
    let selected = line_series::select(dir, RECORD_KIND, 1, recorded_series::ID).unwrap();
    assert_eq!(selected.first_seq, 0);
    line_series::lines(&selected)
        .map(|l| serde_json::from_str(&l.unwrap()).unwrap())
        .collect()
}

/// A live run of a whole turn on the pipeline [`built`] from
/// [`statement`]: its messages written as run 1's turn record into `dir`
/// and its calls as run 1's recording, both rolled into several files. The
/// record's lines.
fn live_run(dir: &Path) -> Vec<Value> {
    let pipeline = built(&statement());
    let record = Rc::new(RefCell::new(
        Record::start(Lines::new("test", record_series(dir)), &header()).unwrap(),
    ));
    let tee = record.clone();
    let mut run = turn_script::Run::of(
        pipeline,
        EpochId(recorded_series::EPOCH),
        Some(Box::new(move |said| tee.borrow_mut().said(said))),
    );
    whole_turn(&mut run);
    assert!(!record.borrow().failed());
    let files = write_recording(dir, &run.calls);
    assert!(files > 2, "{files}");
    let lines = record_in(dir);
    let selected = line_series::select(dir, RECORD_KIND, 1, recorded_series::ID).unwrap();
    assert!(selected.files.len() > 2, "{selected:?}");
    lines
}

/// `calls` written as run 1's recording into `dir`, rolled every 40 calls:
/// the count of its files.
///
/// **Clocks.** The calls are a run's in order from frame 0 of
/// `recorded_series`' epoch, as `turn_script::recording_of` takes them.
fn write_recording(dir: &Path, calls: &[turn_script::Call]) -> usize {
    let files = turn_script::recording_of(capture(), calls, |i, capture| {
        if i > 0 && i % 40 == 0 {
            capture.roll();
        }
    });
    write_files(dir, &files);
    save_heads(dir, 1);
    files.len()
}

/// The heads of [`statement`]'s words as a replay reads them.
fn scoring() -> Vec<run_heads::Head> {
    let settings = settings_of(&statement());
    let words = &settings.wake.words;
    run_heads::stated(
        &names_and_models(words),
        read_heads(words).unwrap().sha256(),
    )
    .unwrap()
}

/// [`scoring`] saved as run `run`'s heads file beside the recording in
/// `dir`, as `flex_assistant` saves it.
fn save_heads(dir: &Path, run: u32) {
    run_heads::save(dir, run, recorded_series::ID, &scoring()).unwrap();
}

/// A capture of `recorded_series`' stream in `turn_script`'s blocks.
fn capture() -> Capture {
    Capture::with_block(&ROLES, BLOCK as u64)
}

/// A short run in `dir`: a recording of `blocks` silent blocks, rolled
/// before each of `rolls`, and a turn record of [`header`] alone.
fn short_run(dir: &Path, blocks: u64, rolls: &[u64]) {
    let mut c = capture();
    for i in 0..blocks {
        if rolls.contains(&i) {
            c.roll();
        }
        c.blocks(1);
    }
    write_files(dir, &c.end());
    save_heads(dir, 1);
    let record = Record::start(Lines::new("test", record_series(dir)), &header()).unwrap();
    assert!(!record.failed());
}

/// `lines` appended, each with a newline, to file `name` in `dir`.
fn append_lines(dir: &Path, name: &Name, lines: &[&str]) {
    use std::io::Write as _;
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(dir.join(name.to_string()))
        .unwrap();
    for line in lines {
        writeln!(file, "{line}").unwrap();
    }
}

fn reproducible(lines: &[Value]) -> Vec<Value> {
    lines.iter().map(without_ts).collect()
}

/// `text` as a live statement: `flex_assistant`'s example's `[card]`,
/// `[recording]` and `[relay]` before it.
fn live(text: &str) -> String {
    let example = crate::cli::tests::EXAMPLE;
    let from = example.find("[card]\n").unwrap();
    let to = example.find("[front_end]\n").unwrap();
    format!("{}\n{text}", &example[from..to])
}

/// `text` saved as run `run`'s settings beside the recording in `dir`.
fn save_copy(dir: &Path, run: u32, text: &str) {
    run_settings::save(dir, run, recorded_series::ID, text).unwrap();
}

/// The process run on the words `line`, no `--settings` before them.
fn run_line(line: &[OsString]) -> Exit {
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = main_with(line, &mut out, &mut err);
    Exit {
        code,
        out: parsed(&out),
        err: String::from_utf8(err).unwrap(),
    }
}

/// The process run with no `--settings` over the directory `dir`, its
/// record to `record_out`, with `extra` flags.
fn replay_saved(dir: &Path, record_out: &Path, extra: &[&str]) -> Exit {
    let mut line = vec![
        word("--recording"),
        dir.as_os_str().to_owned(),
        word("--record-out"),
        record_out.as_os_str().to_owned(),
    ];
    line.extend(extra.iter().map(|w| word(w)));
    run_line(&line)
}

/// The lines of the record at `path`.
fn replayed_record(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn a_live_run_s_record_and_its_replay_under_its_saved_settings_are_the_same_lines() {
    let dir = tempfile::tempdir().unwrap();
    let wrote = live_run(dir.path());
    save_copy(dir.path(), 1, &live(&statement()));
    let out_dir = tempfile::tempdir().unwrap();
    let record_out = out_dir.path().join("replayed.jsonl");

    let exit = replay_saved(dir.path(), &record_out, &[]);
    assert_eq!(exit.code, EXIT_OK, "{}", exit.err);
    assert_eq!(exit.err, "");
    let replayed = replayed_record(&record_out);
    assert_eq!(reproducible(&replayed), reproducible(&wrote));
    assert_eq!(
        of(&exit.out, "turn_replay_started")[0]["detail"],
        "decisions"
    );
}

#[test]
fn a_live_run_s_record_and_its_replay_s_are_the_same_lines() {
    let dir = tempfile::tempdir().unwrap();
    let wrote = live_run(dir.path());
    let out_dir = tempfile::tempdir().unwrap();
    let record_out = out_dir.path().join("replayed.jsonl");

    let exit = replay_in(&live(&statement()), dir.path(), &record_out, &[]);
    assert_eq!(exit.code, EXIT_OK, "{}", exit.err);
    assert_eq!(exit.err, "");
    let replayed = replayed_record(&record_out);
    assert_eq!(reproducible(&replayed), reproducible(&wrote));

    // The pod came from the recording: the statement names none, and the pod
    // is in what the turn published.
    let asked = of(&wrote, "publish_asked");
    assert!(!asked.is_empty());
    assert!(
        asked.iter().any(|l| l.to_string().contains(POD)),
        "{asked:?}"
    );
    for event in [
        "transcribe_forgo_asked",
        "transcript_forgone",
        "transcript_stale",
        "transcript_in_hand",
        "transcript_dropped",
        "transcript_ready",
        "turn_started",
        "turn_say",
        "turn_ended",
    ] {
        assert!(!of(&wrote, event).is_empty(), "{event}");
    }

    assert_eq!(of(&exit.out, "replay_started").len(), 1);
    let started = of(&exit.out, "turn_replay_started");
    assert_eq!(started.len(), 1);
    assert_eq!(started[0]["record_id"], recorded_series::ID);
    assert_eq!(started[0]["turn_tag"], TAG);
    assert_eq!(started[0]["detail"], "decisions");
    let ended = of(&exit.out, "replay_ended");
    assert_eq!(ended.len(), 1);
    assert_eq!(ended[0]["end"], "recording_end");
}

#[test]
fn the_longest_block_is_the_recording_s_granted_period() {
    // A recording granted a longer period than `turn_script`'s block: the
    // least retention for `turn_script`'s block is below the least for the
    // recording's, which the statement does not state.
    let dir = tempfile::tempdir().unwrap();
    let mut c = Capture::with_block(&ROLES, 2 * BLOCK as u64);
    c.blocks(2);
    write_files(dir.path(), &c.end());
    save_heads(dir.path(), 1);
    Record::start(Lines::new("test", record_series(dir.path())), &header()).unwrap();
    let record_out = dir.path().join("out.jsonl");
    let exit = replay_in(&statement(), dir.path(), &record_out, &[]);
    assert_eq!(exit.code, EXIT_USAGE, "{}", exit.err);
    assert!(
        exit.err.contains(&format!(
            "front_end.retain_frames {} is below the least that would do",
            least()
        )),
        "{}",
        exit.err
    );
    assert!(!record_out.exists());
}

#[test]
fn a_torn_last_recording_file_is_replayed_to_its_tear_and_exits_0() {
    let dir = tempfile::tempdir().unwrap();
    short_run(dir.path(), 4, &[2]);
    let last = dir.path().join(recorded_series::name(1));
    let mut bytes = std::fs::read(&last).unwrap();
    bytes.truncate(bytes.len() - 3);
    std::fs::write(&last, bytes).unwrap();
    let record_out = dir.path().join("out.jsonl");
    let exit = replay_in(&statement(), dir.path(), &record_out, &[]);
    assert_eq!(exit.code, EXIT_OK, "{}", exit.err);
    let ended = of(&exit.out, "replay_ended");
    assert_eq!(ended.len(), 1);
    assert_eq!(ended[0]["end"], "recording_end");
    assert_eq!(ended[0]["tail"]["end"], "torn");
}

/// A writer that refuses every write.
struct Refusing;

impl std::io::Write for Refusing {
    fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
        Err(std::io::Error::other("refused"))
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_failed_write_on_stdout_runs_the_replay_on_and_exits_1() {
    let dir = tempfile::tempdir().unwrap();
    short_run(dir.path(), 2, &[]);
    let record_out = dir.path().join("out.jsonl");
    let line = written(&statement()).with([
        word("--recording"),
        dir.path().as_os_str().to_owned(),
        word("--record-out"),
        record_out.as_os_str().to_owned(),
    ]);
    let mut err = Vec::new();
    let code = main_with(&line.line, Refusing, &mut err);
    let err = String::from_utf8(err).unwrap();
    assert_eq!(code, EXIT_FAILED, "{err}");
    assert_eq!(
        err,
        format!("{PROGRAM}: the replay is not whole: a write of the lines failed\n")
    );
    // The record's own file was written whole.
    let replayed = std::fs::read_to_string(&record_out).unwrap();
    assert!(
        replayed.starts_with("{") && replayed.contains(turn_lines::STARTED_EVENT),
        "{replayed}"
    );
}

#[test]
fn a_command_line_not_understood_is_exit_2_with_the_usage_line() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a-file");
    std::fs::write(&file, "").unwrap();
    let exit = replay_in(&statement(), &file, &dir.path().join("out.jsonl"), &[]);
    assert_eq!(exit.code, EXIT_USAGE);
    assert!(exit.shows_usage(), "{}", exit.err);
    assert!(exit.err.contains("is not a directory"), "{}", exit.err);
    assert!(exit.out.is_empty());

    let exit = run_with(&statement(), &[&word("--recording")]);
    assert_eq!(exit.code, EXIT_USAGE);
    assert!(exit.shows_usage(), "{}", exit.err);
}

#[test]
fn a_word_whose_head_cannot_be_read_or_is_refused_is_exit_1_naming_it() {
    let dir = tempfile::tempdir().unwrap();
    short_run(dir.path(), 2, &[]);
    let heads = tempfile::tempdir().unwrap();
    let missing = heads.path().join("no such head.onnx");
    let wrong = heads.path().join("identity.onnx");
    std::fs::write(&wrong, oww_test_graphs::IDENTITY_OVER_A_WINDOW).unwrap();
    for head in [&missing, &wrong] {
        let path = head.to_str().unwrap();
        let text = restated(&statement(), "[[word]]", "model", &quoted(path));
        let record_out = dir.path().join("out.jsonl");
        let exit = replay_in(&text, dir.path(), &record_out, &[]);
        assert_eq!(exit.code, EXIT_FAILED, "{}", exit.err);
        assert!(
            exit.err
                .starts_with(&format!("{PROGRAM}: word[0].model: {path}: ")),
            "{}",
            exit.err
        );
        assert!(!exit.shows_usage(), "{}", exit.err);
        assert!(exit.out.is_empty());
        assert!(!record_out.exists());
    }
}

#[test]
fn a_pipeline_the_recorded_stream_refuses_is_exit_2_and_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    short_run(dir.path(), 2, &[]);
    let record_out = dir.path().join("out.jsonl");
    let exit = replay_in(&statement_at(least() - 1), dir.path(), &record_out, &[]);
    assert_eq!(exit.code, EXIT_USAGE, "{}", exit.err);
    assert!(
        exit.err.contains("is below the least that would do"),
        "{}",
        exit.err
    );
    assert!(exit.shows_usage(), "{}", exit.err);
    assert!(exit.out.is_empty());
    assert!(!record_out.exists());
}

#[test]
fn a_record_out_that_exists_is_exit_1_and_left_as_it_is() {
    let dir = tempfile::tempdir().unwrap();
    short_run(dir.path(), 2, &[]);
    let record_out = dir.path().join("out.jsonl");
    std::fs::write(&record_out, "kept\n").unwrap();
    let exit = replay_in(&statement(), dir.path(), &record_out, &[]);
    assert_eq!(exit.code, EXIT_FAILED, "{}", exit.err);
    assert!(
        exit.err
            .starts_with(&format!("{PROGRAM}: {}: ", record_out.display())),
        "{}",
        exit.err
    );
    assert!(!exit.shows_usage(), "{}", exit.err);
    assert!(exit.out.is_empty());
    assert_eq!(std::fs::read(&record_out).unwrap(), b"kept\n");
}

#[test]
fn a_record_whose_rate_is_not_the_recording_s_is_exit_1_and_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = capture();
    c.blocks(2);
    write_files(dir.path(), &c.end());
    save_heads(dir.path(), 1);
    let other_rate = Started {
        nominal_rate_hz: 16_001,
        ..header()
    };
    Record::start(Lines::new("test", record_series(dir.path())), &other_rate).unwrap();
    let record_out = dir.path().join("out.jsonl");
    let exit = replay_in(&statement(), dir.path(), &record_out, &[]);
    assert_eq!(exit.code, EXIT_FAILED, "{}", exit.err);
    assert_eq!(
        exit.err,
        format!(
            "{PROGRAM}: the turn record states a rate of 16001 Hz and the recording 16000 Hz\n"
        )
    );
    assert!(exit.out.is_empty());
    assert!(!record_out.exists());
}

#[test]
fn a_record_whose_tag_no_ledger_takes_is_exit_1_and_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    short_run(dir.path(), 2, &[]);
    let first = dir.path().join(
        Name::first(RECORD_KIND, 1, recorded_series::ID)
            .unwrap()
            .to_string(),
    );
    let text = std::fs::read_to_string(&first).unwrap();
    let edited = text.replace(r#""turn_tag":"t""#, r#""turn_tag":"ninebytes""#);
    assert_ne!(edited, text);
    std::fs::write(&first, edited).unwrap();
    let record_out = dir.path().join("out.jsonl");
    let exit = replay_in(&statement(), dir.path(), &record_out, &[]);
    assert_eq!(exit.code, EXIT_FAILED, "{}", exit.err);
    assert!(
        exit.err
            .contains(r#"turn_tag "ninebytes", which is not a turn ledger's tag"#),
        "{}",
        exit.err
    );
    assert!(!exit.shows_usage(), "{}", exit.err);
    assert!(exit.out.is_empty());
    assert!(!record_out.exists());
}

#[test]
fn a_missing_record_or_a_missing_first_file_is_exit_1_and_writes_nothing() {
    let first = Name::first(RECORD_KIND, 1, recorded_series::ID).unwrap();
    let refused = |dir: &Path, reason: &str| {
        let record_out = dir.join("out.jsonl");
        let exit = replay_in(&statement(), dir, &record_out, &[]);
        assert_eq!(exit.code, EXIT_FAILED, "{}", exit.err);
        assert!(exit.err.contains(reason), "{reason}: {}", exit.err);
        assert!(!exit.shows_usage(), "{}", exit.err);
        assert!(!record_out.exists());
    };

    // No turn record beside the recording.
    let dir = tempfile::tempdir().unwrap();
    let mut c = capture();
    c.blocks(2);
    write_files(dir.path(), &c.end());
    refused(
        dir.path(),
        &format!(
            "the turn record: no file of run 1 of {} of kind turn is in the directory",
            recorded_series::ID
        ),
    );

    // The record's first file removed, and no checkpoint to start at.
    let dir = tempfile::tempdir().unwrap();
    short_run(dir.path(), 2, &[]);
    let second = first.next().unwrap();
    std::fs::rename(
        dir.path().join(first.to_string()),
        dir.path().join(second.to_string()),
    )
    .unwrap();
    refused(
        dir.path(),
        "nothing to start a replay at: the run's start is gone, the recording's first surviving \
         index is frame 0, and no checkpoint is usable",
    );

    // The recording's first file removed, and no checkpoint to start at.
    let dir = tempfile::tempdir().unwrap();
    short_run(dir.path(), 4, &[2]);
    std::fs::remove_file(dir.path().join(recorded_series::name(0))).unwrap();
    refused(
        dir.path(),
        &format!(
            "nothing to start a replay at: the run's start is gone, the recording's first \
             surviving index is frame {}, and no checkpoint is usable",
            2 * BLOCK
        ),
    );
}

/// Run 1's turn record in `dir`, one line to a file, so that deleting its
/// first file deletes its header alone.
fn record_by_line(dir: &Path) -> LineSeries {
    LineSeries::open(
        dir,
        Name::first(RECORD_KIND, 1, recorded_series::ID).unwrap(),
        Limits::new(1, 1 << 30).unwrap(),
        |_: &Name, _| {},
    )
    .unwrap()
}

/// The blocks of silence before each checkpoint of [`checkpointed_run`].
const BETWEEN: usize = 50;

/// A live run on the pipeline [`built`] from [`statement`]: silence, with
/// checkpoint 0 after [`BETWEEN`] blocks and checkpoint 1 after as many
/// more, then a whole turn. Its record is run 1's turn record in `dir`, one
/// line to a file, each checkpoint's line written into it and its state
/// under its series name; its calls are run 1's recording, rolled every 40
/// calls, so that the recording's first file ends before checkpoint 0. The
/// record's lines and the checkpoints' frames.
fn checkpointed_run(dir: &Path) -> (Vec<Value>, [u64; 2]) {
    let record = Rc::new(RefCell::new(
        Record::start(Lines::new("test", record_by_line(dir)), &header()).unwrap(),
    ));
    let tee = record.clone();
    let mut run = turn_script::Run::of(
        built(&statement()),
        EpochId(recorded_series::EPOCH),
        Some(Box::new(move |said| tee.borrow_mut().said(said))),
    );
    let mut name =
        state_series::Name::first(turn_front_end::CHECKPOINT_KIND, 1, recorded_series::ID).unwrap();
    let mut frames = [0; 2];
    for (seq, frame) in frames.iter_mut().enumerate() {
        run.feed(BETWEEN * BLOCK);
        let mut state = Vec::new();
        run.pipeline.save(&mut state).unwrap();
        *frame = run.pipeline.front().expected().unwrap();
        std::fs::write(dir.join(name.to_string()), &state).unwrap();
        record.borrow_mut().checkpoint(&Checkpoint {
            started: header(),
            seq: seq as u32,
            file: name.to_string(),
            at_frame: *frame,
            discontinuities: 0,
            state_bytes: state.len() as u64,
        });
        name = name.next().unwrap();
    }
    whole_turn(&mut run);
    assert!(!record.borrow().failed());
    write_recording(dir, &run.calls);
    let lines = record_in(dir);
    // Each checkpoint states no discontinuity, and none is said before it.
    let last = lines
        .iter()
        .rposition(|l| l["event"] == turn_lines::CHECKPOINT_EVENT)
        .unwrap();
    assert!(of(&lines[..last], front_end_lines::DISCONTINUITY_EVENT).is_empty());
    (lines, frames)
}

/// Run 1's first recording file and first record file deleted from `dir`.
fn delete_first_files(dir: &Path) {
    std::fs::remove_file(dir.join(recorded_series::name(0))).unwrap();
    let first = Name::first(RECORD_KIND, 1, recorded_series::ID).unwrap();
    std::fs::remove_file(dir.join(first.to_string())).unwrap();
}

/// The lines of the record a replay wrote at `path`, parsed.
fn written_record(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn a_run_is_replayed_from_its_start_or_from_the_checkpoint_chosen() {
    let dir = tempfile::tempdir().unwrap();
    let (wrote, [first, second]) = checkpointed_run(dir.path());
    let out_dir = tempfile::tempdir().unwrap();
    let replayed = |name: &str, extra: &[&OsString]| {
        let record_out = out_dir.path().join(name);
        let exit = replay_in(&statement(), dir.path(), &record_out, extra);
        (exit, record_out)
    };

    // Both first files present and no frame asked: the run's start.
    let (exit, record_out) = replayed("start.jsonl", &[]);
    assert_eq!(exit.code, EXIT_OK, "{}", exit.err);
    assert_eq!(
        reproducible(&written_record(&record_out)),
        without_checkpoints(&wrote, CHECKPOINT_EVENT)
    );
    let started = of(&exit.out, "turn_replay_started");
    assert!(started[0].get("from_frame").is_none(), "{started:?}");
    assert!(started[0].get("checkpoint").is_none(), "{started:?}");

    let frame = |n: u64| word(&n.to_string());
    // Both first files present and a frame asked: the latest checkpoint at
    // or before it, and the run's start before every checkpoint.
    let (exit, record_out) = replayed("present.jsonl", &[&word("--from-frame"), &frame(second)]);
    assert_eq!(exit.code, EXIT_OK, "{}", exit.err);
    assert_eq!(
        reproducible(&written_record(&record_out)),
        from_checkpoint(&wrote, CHECKPOINT_EVENT, 1)
    );
    let started = of(&exit.out, "turn_replay_started");
    assert_eq!(started[0]["from_frame"], second, "{started:?}");
    assert_eq!(started[0]["checkpoint"]["seq"], 1, "{started:?}");
    let (exit, record_out) = replayed(
        "present-before.jsonl",
        &[&word("--from-frame"), &frame(first - 1)],
    );
    assert_eq!(exit.code, EXIT_OK, "{}", exit.err);
    assert_eq!(
        reproducible(&written_record(&record_out)),
        without_checkpoints(&wrote, CHECKPOINT_EVENT)
    );
    let started = of(&exit.out, "turn_replay_started");
    assert!(started[0].get("from_frame").is_none(), "{started:?}");
    assert!(started[0].get("checkpoint").is_none(), "{started:?}");

    delete_first_files(dir.path());
    for (name, extra, seq, at) in [
        ("earliest.jsonl", vec![], 0, first),
        (
            "between.jsonl",
            vec![word("--from-frame"), frame(second - 1)],
            0,
            first,
        ),
        (
            "second.jsonl",
            vec![word("--from-frame"), frame(second)],
            1,
            second,
        ),
    ] {
        let (exit, record_out) = replayed(name, &extra.iter().collect::<Vec<_>>());
        assert_eq!(exit.code, EXIT_OK, "{name}: {}", exit.err);
        assert_eq!(
            reproducible(&written_record(&record_out)),
            from_checkpoint(&wrote, CHECKPOINT_EVENT, seq),
            "{name}"
        );
        let started = of(&exit.out, "turn_replay_started");
        assert_eq!(started[0]["from_frame"], at, "{name}");
        assert_eq!(started[0]["checkpoint"]["seq"], seq, "{name}");
        let file =
            state_series::Name::first(turn_front_end::CHECKPOINT_KIND, 1, recorded_series::ID)
                .unwrap();
        let file = if seq == 0 { file } else { file.next().unwrap() };
        assert_eq!(started[0]["checkpoint"]["file"], file.to_string(), "{name}");
        assert_eq!(of(&exit.out, "replay_started")[0]["from_frame"], at);
    }
    // The turn, after both checkpoints, is in a replay from either.
    for event in ["turn_started", "publish_asked", "turn_ended"] {
        assert!(
            !of(&from_checkpoint(&wrote, CHECKPOINT_EVENT, 1), event).is_empty(),
            "{event}"
        );
    }

    // A frame before every usable checkpoint, the run's start gone.
    let (exit, record_out) = replayed("before.jsonl", &[&word("--from-frame"), &frame(first - 1)]);
    assert_eq!(exit.code, EXIT_FAILED, "{}", exit.err);
    assert!(
        exit.err.contains(&format!(
            "nothing to start a replay at at or before frame {}: the run's start is gone, the \
             recording's first surviving index is frame {}, and the earliest usable checkpoint \
             is at frame {first}",
            first - 1,
            40 * BLOCK
        )),
        "{}",
        exit.err
    );
    assert!(!exit.shows_usage(), "{}", exit.err);
    assert!(!record_out.exists());
}

#[test]
fn a_statement_the_checkpoint_does_not_suit_is_exit_2_and_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    checkpointed_run(dir.path());
    delete_first_files(dir.path());
    let record_out = dir.path().join("out.jsonl");
    let exit = replay_in(&statement_at(least() + 1), dir.path(), &record_out, &[]);
    assert_eq!(exit.code, EXIT_USAGE, "{}", exit.err);
    assert!(
        exit.err
            .contains("the saved state does not suit the statement: "),
        "{}",
        exit.err
    );
    assert!(exit.shows_usage(), "{}", exit.err);
    assert!(!record_out.exists());

    let exit = replay_in(
        &statement(),
        dir.path(),
        &record_out,
        &[&word("--from-frame"), &word("-1")],
    );
    assert_eq!(exit.code, EXIT_USAGE, "{}", exit.err);
    assert!(exit.shows_usage(), "{}", exit.err);
    assert!(!record_out.exists());
}

#[test]
fn two_runs_need_a_run_and_the_other_run_s_record_is_unread() {
    let dir = tempfile::tempdir().unwrap();
    short_run(dir.path(), 2, &[]);
    // Run 2: the first file of run 1's recording under run 2's name, and a
    // turn record no reader could read.
    let run_2 = frame_log::capture_stream::SeriesName {
        run: 2,
        record_id: recorded_series::ID.to_owned(),
        seq: 0,
    };
    std::fs::copy(
        dir.path().join(recorded_series::name(0)),
        dir.path().join(run_2.to_string()),
    )
    .unwrap();
    let record_2 = Name::first(RECORD_KIND, 2, recorded_series::ID).unwrap();
    std::fs::write(dir.path().join(record_2.to_string()), "not a line\n").unwrap();

    let record_out = dir.path().join("out.jsonl");
    let exit = replay_in(&statement(), dir.path(), &record_out, &[]);
    assert_eq!(exit.code, EXIT_USAGE, "{}", exit.err);
    assert!(exit.err.contains("holds several runs"), "{}", exit.err);
    assert!(!exit.shows_usage(), "{}", exit.err);
    let id = recorded_series::ID;
    for run in [1, 2] {
        assert!(
            exit.err.contains(&format!("run {run} record {id}")),
            "{}",
            exit.err
        );
    }
    assert!(!record_out.exists());

    let exit = replay_in(
        &statement(),
        dir.path(),
        &record_out,
        &[&word("--run"), &word("1")],
    );
    assert_eq!(exit.code, EXIT_OK, "{}", exit.err);
    let replayed = std::fs::read_to_string(&record_out).unwrap();
    assert!(!replayed.contains("not a line"));
}

#[test]
fn a_record_line_that_cannot_be_read_ends_the_replay_refused() {
    let dir = tempfile::tempdir().unwrap();
    short_run(dir.path(), 2, &[]);
    let first = Name::first(RECORD_KIND, 1, recorded_series::ID).unwrap();
    append_lines(dir.path(), &first, &["{"]);
    let record_out = dir.path().join("out.jsonl");
    let exit = replay_in(&statement(), dir.path(), &record_out, &[]);
    assert_eq!(exit.code, EXIT_FAILED, "{}", exit.err);
    assert!(
        exit.err
            .starts_with(&format!("{PROGRAM}: the replay is not whole: ")),
        "{}",
        exit.err
    );
    let ended = of(&exit.out, "replay_ended");
    assert_eq!(ended.len(), 1);
    assert_eq!(ended[0]["end"], "refused");
}

#[test]
fn a_set_changes_one_key_of_the_saved_settings_or_of_the_file_given() {
    let dir = tempfile::tempdir().unwrap();
    short_run(dir.path(), 2, &[]);
    save_copy(dir.path(), 1, &live(&statement()));
    let set = ["--set", "turn_record.detail=\"everything\""];
    let record_out = dir.path().join("saved.jsonl");
    let exit = replay_saved(dir.path(), &record_out, &set);
    assert_eq!(exit.code, EXIT_OK, "{}", exit.err);
    assert_eq!(
        of(&exit.out, "turn_replay_started")[0]["detail"],
        "everything"
    );
    let header = &replayed_record(&record_out)[0];
    assert_eq!(header["detail"], "everything", "{header}");

    let record_out = dir.path().join("given.jsonl");
    let set: Vec<OsString> = set.iter().map(|w| word(w)).collect();
    let exit = replay_in(
        &live(&statement()),
        dir.path(),
        &record_out,
        &set.iter().collect::<Vec<_>>(),
    );
    assert_eq!(exit.code, EXIT_OK, "{}", exit.err);
    assert_eq!(
        of(&exit.out, "turn_replay_started")[0]["detail"],
        "everything"
    );
}

#[test]
fn a_key_missing_from_the_saved_settings_is_refused_naming_the_copy_and_given_by_a_set() {
    let dir = tempfile::tempdir().unwrap();
    short_run(dir.path(), 2, &[]);
    let text = statement_text::without(&live(&statement()), "[turn]", "listen_wait_frames");
    save_copy(dir.path(), 1, &text);
    let copy = dir.path().join(
        run_settings::Name::first(run_settings::KIND, 1, recorded_series::ID)
            .unwrap()
            .to_string(),
    );
    let record_out = dir.path().join("out.jsonl");
    let exit = replay_saved(dir.path(), &record_out, &[]);
    assert_eq!(exit.code, EXIT_USAGE, "{}", exit.err);
    assert!(
        exit.err.starts_with(&format!(
            "{PROGRAM}: {}: turn.listen_wait_frames is required\n",
            copy.display()
        )),
        "{}",
        exit.err
    );
    assert!(exit.shows_usage(), "{}", exit.err);
    assert!(exit.out.is_empty());
    assert!(!record_out.exists());

    let exit = replay_saved(
        dir.path(),
        &record_out,
        &["--set", "turn.listen_wait_frames=128000"],
    );
    assert_eq!(exit.code, EXIT_OK, "{}", exit.err);
}

#[test]
fn a_set_refused_is_exit_2_with_the_usage_line_and_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    short_run(dir.path(), 2, &[]);
    save_copy(dir.path(), 1, &live(&statement()));
    let record_out = dir.path().join("out.jsonl");
    for (set, said) in [
        (
            "card.name=\"x\"",
            "--set card.name: [card] is not read by a replay",
        ),
        ("turn.room", "--set \"turn.room\" is not <KEY>=<VALUE>"),
        ("turn.room=bench", "--set turn.room: "),
        ("turn.stray=1", "turn.stray is not a key this understands"),
    ] {
        let exit = replay_saved(dir.path(), &record_out, &["--set", set]);
        assert_eq!(exit.code, EXIT_USAGE, "{set}: {}", exit.err);
        assert!(exit.err.contains(said), "{set}: {}", exit.err);
        assert!(exit.shows_usage(), "{set}: {}", exit.err);
        assert!(exit.out.is_empty(), "{set}");
        assert!(!record_out.exists(), "{set}");
    }
}

#[test]
fn no_settings_and_no_saved_copy_is_exit_2_naming_the_run_and_settings() {
    let dir = tempfile::tempdir().unwrap();
    short_run(dir.path(), 2, &[]);
    let record_out = dir.path().join("out.jsonl");
    let exit = replay_saved(dir.path(), &record_out, &[]);
    assert_eq!(exit.code, EXIT_USAGE, "{}", exit.err);
    let name = run_settings::Name::first(run_settings::KIND, 1, recorded_series::ID).unwrap();
    assert!(
        exit.err.starts_with(&format!(
            "{PROGRAM}: run 1 of {} has no saved settings ({name} is not there): give \
             --settings <FILE>\n",
            dir.path().display()
        )),
        "{}",
        exit.err
    );
    assert!(exit.shows_usage(), "{}", exit.err);
    assert!(exit.out.is_empty());
    assert!(!record_out.exists());
}

#[test]
fn a_saved_copy_that_is_not_utf8_is_exit_1_naming_it() {
    let dir = tempfile::tempdir().unwrap();
    short_run(dir.path(), 2, &[]);
    let copy = copy_path(dir.path());
    std::fs::write(&copy, b"[turn]\nroom = \"\xff\"\n").unwrap();
    let record_out = dir.path().join("out.jsonl");
    let exit = replay_saved(dir.path(), &record_out, &[]);
    assert_eq!(exit.code, EXIT_FAILED, "{}", exit.err);
    assert_eq!(
        exit.err,
        format!("{PROGRAM}: {} is not UTF-8\n", copy.display())
    );
    assert!(!record_out.exists());
}

/// The path of run 1's saved copy in `dir`.
fn copy_path(dir: &Path) -> std::path::PathBuf {
    dir.join(
        run_settings::Name::first(run_settings::KIND, 1, recorded_series::ID)
            .unwrap()
            .to_string(),
    )
}

#[test]
fn a_saved_copy_that_is_not_toml_is_exit_2_behind_its_path() {
    let dir = tempfile::tempdir().unwrap();
    short_run(dir.path(), 2, &[]);
    let copy = copy_path(dir.path());
    std::fs::write(&copy, "[turn\n").unwrap();
    let record_out = dir.path().join("out.jsonl");
    let exit = replay_saved(dir.path(), &record_out, &[]);
    assert_eq!(exit.code, EXIT_USAGE, "{}", exit.err);
    assert!(
        exit.err
            .starts_with(&format!("{PROGRAM}: {}: ", copy.display())),
        "{}",
        exit.err
    );
    assert!(exit.shows_usage(), "{}", exit.err);
    assert!(exit.out.is_empty());
    assert!(!record_out.exists());
}

#[test]
fn a_saved_copy_that_cannot_be_read_is_exit_1_naming_it() {
    let dir = tempfile::tempdir().unwrap();
    short_run(dir.path(), 2, &[]);
    let copy = copy_path(dir.path());
    std::fs::create_dir(&copy).unwrap();
    let record_out = dir.path().join("out.jsonl");
    let exit = replay_saved(dir.path(), &record_out, &[]);
    assert_eq!(exit.code, EXIT_FAILED, "{}", exit.err);
    assert!(
        exit.err
            .starts_with(&format!("{PROGRAM}: {}: ", copy.display())),
        "{}",
        exit.err
    );
    assert!(!exit.shows_usage(), "{}", exit.err);
    assert!(exit.out.is_empty());
    assert!(!record_out.exists());
}

/// A recording with no turn record, as a `flex_capture` run leaves, is
/// refused for its turn record and not for its missing copy.
#[test]
fn no_settings_and_no_turn_record_is_exit_1_for_the_turn_record() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = capture();
    c.blocks(2);
    write_files(dir.path(), &c.end());
    let record_out = dir.path().join("out.jsonl");
    let exit = replay_saved(dir.path(), &record_out, &[]);
    assert_eq!(exit.code, EXIT_FAILED, "{}", exit.err);
    assert_eq!(
        exit.err,
        format!(
            "{PROGRAM}: the turn record: no file of run 1 of {} of kind turn is in the \
             directory\n",
            recorded_series::ID
        )
    );
    assert!(!record_out.exists());
}

#[test]
fn a_replay_from_a_checkpoint_takes_the_run_s_saved_copy_and_holds_a_set_to_its_state() {
    let dir = tempfile::tempdir().unwrap();
    let (wrote, [_, second]) = checkpointed_run(dir.path());
    save_copy(dir.path(), 1, &live(&statement()));
    delete_first_files(dir.path());
    let from = second.to_string();

    let record_out = dir.path().join("out.jsonl");
    let exit = replay_saved(dir.path(), &record_out, &["--from-frame", &from]);
    assert_eq!(exit.code, EXIT_OK, "{}", exit.err);
    assert_eq!(
        reproducible(&written_record(&record_out)),
        from_checkpoint(&wrote, CHECKPOINT_EVENT, 1)
    );
    assert_eq!(
        of(&exit.out, "turn_replay_started")[0]["checkpoint"]["seq"],
        1
    );

    let record_out = dir.path().join("refused.jsonl");
    let retain = format!("front_end.retain_frames={}", least() + 1);
    let exit = replay_saved(
        dir.path(),
        &record_out,
        &["--from-frame", &from, "--set", &retain],
    );
    assert_eq!(exit.code, EXIT_USAGE, "{}", exit.err);
    assert!(
        exit.err
            .contains("the saved state does not suit the statement: "),
        "{}",
        exit.err
    );
    assert!(exit.shows_usage(), "{}", exit.err);
    assert!(!record_out.exists());
}

#[test]
fn each_run_is_replayed_under_its_own_saved_settings() {
    let dir = tempfile::tempdir().unwrap();
    short_run(dir.path(), 2, &[]);
    // Run 2: run 1's recording and turn record under run 2's names.
    let run_2 = frame_log::capture_stream::SeriesName {
        run: 2,
        record_id: recorded_series::ID.to_owned(),
        seq: 0,
    };
    std::fs::copy(
        dir.path().join(recorded_series::name(0)),
        dir.path().join(run_2.to_string()),
    )
    .unwrap();
    let record_1 = Name::first(RECORD_KIND, 1, recorded_series::ID).unwrap();
    let record_2 = Name::first(RECORD_KIND, 2, recorded_series::ID).unwrap();
    std::fs::copy(
        dir.path().join(record_1.to_string()),
        dir.path().join(record_2.to_string()),
    )
    .unwrap();
    save_copy(dir.path(), 1, &live(&statement()));
    save_heads(dir.path(), 2);
    let everything = restated(
        &live(&statement()),
        "[turn_record]",
        "detail",
        "\"everything\"",
    );
    save_copy(dir.path(), 2, &everything);
    for (run, detail) in [("1", "decisions"), ("2", "everything")] {
        let record_out = dir.path().join(format!("out-{run}.jsonl"));
        let exit = replay_saved(dir.path(), &record_out, &["--run", run]);
        assert_eq!(exit.code, EXIT_OK, "{run}: {}", exit.err);
        assert_eq!(
            of(&exit.out, "turn_replay_started")[0]["detail"],
            detail,
            "{run}"
        );
    }
}

/// The path of run 1's heads file in `dir`.
fn heads_path(dir: &Path) -> std::path::PathBuf {
    dir.join(
        run_heads::Name::first(run_heads::KIND, 1, recorded_series::ID)
            .unwrap()
            .to_string(),
    )
}

/// Run 1's heads file in `dir` replaced by one stating `heads`.
fn restate_heads(dir: &Path, heads: &[run_heads::Head]) {
    std::fs::remove_file(heads_path(dir)).unwrap();
    run_heads::save(dir, 1, recorded_series::ID, heads).unwrap();
}

/// The replay of a short run in `dir` under [`statement`], refused for its
/// heads: exit `code`, nothing on stdout and no `--record-out`; then the
/// same replay with `--unchecked-heads`, exit 0. The refusal's text.
fn refused_for_heads(dir: &Path, code: u8) -> String {
    let record_out = dir.join("refused.jsonl");
    let exit = replay_in(&statement(), dir, &record_out, &[]);
    assert_eq!(exit.code, code, "{}", exit.err);
    assert_eq!(exit.shows_usage(), code == EXIT_USAGE, "{}", exit.err);
    assert!(exit.out.is_empty(), "{:?}", exit.out);
    assert!(!record_out.exists());

    let record_out = dir.join("unchecked.jsonl");
    let _ = std::fs::remove_file(&record_out);
    let unchecked = replay_in(
        &statement(),
        dir,
        &record_out,
        &[&word("--unchecked-heads")],
    );
    assert_eq!(unchecked.code, EXIT_OK, "{}", unchecked.err);
    assert_eq!(unchecked.err, "");
    exit.err
}

#[test]
fn a_recording_with_no_heads_file_is_exit_2_naming_the_run_the_file_and_the_flag() {
    let dir = tempfile::tempdir().unwrap();
    short_run(dir.path(), 2, &[]);
    std::fs::remove_file(heads_path(dir.path())).unwrap();
    let why = refused_for_heads(dir.path(), EXIT_USAGE);
    let name = run_heads::Name::first(run_heads::KIND, 1, recorded_series::ID).unwrap();
    assert!(
        why.starts_with(&format!(
            "{PROGRAM}: run 1 of {}: no {name} beside the recording: the recording has no \
             statement of its heads: give --unchecked-heads to replay with the heads the \
             statement names\n",
            dir.path().display()
        )),
        "{why}"
    );
}

#[test]
fn heads_that_differ_from_the_run_s_are_exit_2_naming_where_they_part() {
    let dir = tempfile::tempdir().unwrap();
    short_run(dir.path(), 2, &[]);
    let ours = scoring();
    let mut theirs = ours.clone();
    theirs[0].sha256 = "0".repeat(64);
    theirs[0].path = "/elsewhere/hey_jarvis.onnx".to_owned();
    restate_heads(dir.path(), &theirs);
    let why = refused_for_heads(dir.path(), EXIT_USAGE);
    assert!(
        why.starts_with(&format!(
            "{PROGRAM}: {}: word 0: the run scored hey_jarvis with the head read from \
             /elsewhere/hey_jarvis.onnx, SHA-256 {}, and this scoring has hey_jarvis with the \
             head read from {}, SHA-256 {}: give --unchecked-heads to replay with the heads \
             the statement names\n",
            heads_path(dir.path()).display(),
            theirs[0].sha256,
            ours[0].path,
            ours[0].sha256
        )),
        "{why}"
    );

    let mut renamed = ours.clone();
    renamed[0].name = "alexa".to_owned();
    restate_heads(dir.path(), &renamed);
    let why = refused_for_heads(dir.path(), EXIT_USAGE);
    assert!(why.contains("word 0: the run scored alexa "), "{why}");

    let two = [ours.clone(), ours.clone()].concat();
    restate_heads(dir.path(), &two);
    let why = refused_for_heads(dir.path(), EXIT_USAGE);
    assert!(
        why.contains("the run scored 2 word(s) and this scoring has 1"),
        "{why}"
    );
}

#[test]
fn the_same_head_read_from_another_path_is_the_run_s() {
    let dir = tempfile::tempdir().unwrap();
    short_run(dir.path(), 2, &[]);
    let mut moved = scoring();
    moved[0].model = "models/hey_jarvis_v0.1.onnx".to_owned();
    moved[0].path = "/home/pod/voice/models/hey_jarvis_v0.1.onnx".to_owned();
    restate_heads(dir.path(), &moved);
    let record_out = dir.path().join("out.jsonl");
    let exit = replay_in(&statement(), dir.path(), &record_out, &[]);
    assert_eq!(exit.code, EXIT_OK, "{}", exit.err);
    assert_eq!(exit.err, "");
}

#[test]
fn a_run_that_scored_no_wake_word_is_replayed_with_one_line_on_stderr() {
    let dir = tempfile::tempdir().unwrap();
    short_run(dir.path(), 2, &[]);
    restate_heads(dir.path(), &[]);
    let record_out = dir.path().join("out.jsonl");
    let exit = replay_in(&statement(), dir.path(), &record_out, &[]);
    assert_eq!(exit.code, EXIT_OK, "{}", exit.err);
    assert_eq!(
        exit.err,
        format!(
            "{PROGRAM}: {} states that the run scored no wake word: this replay's heads are \
             compared with nothing\n",
            heads_path(dir.path()).display()
        )
    );
    assert!(record_out.exists());
}

#[test]
fn a_malformed_heads_file_is_exit_1_naming_it() {
    let dir = tempfile::tempdir().unwrap();
    short_run(dir.path(), 2, &[]);
    std::fs::write(heads_path(dir.path()), "{\"heads\": [}\n").unwrap();
    let why = refused_for_heads(dir.path(), EXIT_FAILED);
    assert!(
        why.starts_with(&format!(
            "{PROGRAM}: {} is not a heads file: ",
            heads_path(dir.path()).display()
        )),
        "{why}"
    );
}

#[test]
fn a_replay_from_a_checkpoint_is_checked_against_the_run_s_heads() {
    let dir = tempfile::tempdir().unwrap();
    let (_, [_, second]) = checkpointed_run(dir.path());
    delete_first_files(dir.path());
    let from = second.to_string();
    let mut theirs = scoring();
    theirs[0].sha256 = "0".repeat(64);
    restate_heads(dir.path(), &theirs);

    let record_out = dir.path().join("refused.jsonl");
    let from_frame = [&word("--from-frame"), &word(&from)];
    let exit = replay_in(&statement(), dir.path(), &record_out, &from_frame);
    assert_eq!(exit.code, EXIT_USAGE, "{}", exit.err);
    assert!(exit.err.contains("word 0: "), "{}", exit.err);
    assert!(!record_out.exists());

    let record_out = dir.path().join("unchecked.jsonl");
    let exit = replay_in(
        &statement(),
        dir.path(),
        &record_out,
        &[from_frame[0], from_frame[1], &word("--unchecked-heads")],
    );
    assert_eq!(exit.code, EXIT_OK, "{}", exit.err);
    assert_eq!(
        of(&exit.out, "turn_replay_started")[0]["checkpoint"]["seq"],
        1
    );
}

#[test]
fn unchecked_heads_twice_or_with_a_value_is_exit_2_with_the_usage_line() {
    let dir = tempfile::tempdir().unwrap();
    short_run(dir.path(), 2, &[]);
    let record_out = dir.path().join("out.jsonl");
    let flag = word("--unchecked-heads");
    for extra in [vec![&flag, &flag], vec![&flag, &word("yes")]] {
        let exit = replay_in(&statement(), dir.path(), &record_out, &extra);
        assert_eq!(exit.code, EXIT_USAGE, "{}", exit.err);
        assert!(exit.shows_usage(), "{}", exit.err);
        assert!(!record_out.exists());
    }
}
