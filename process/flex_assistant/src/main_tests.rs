//! The process's start, up to the card: the command line and its statement,
//! the configuration checked, and the bus attached.

use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::time::Instant;

use recorded_series::parsed;
use statement_text::{Written, cut, restated, without, written};

use super::*;
use crate::cli::tests::{EXAMPLE, REACHY_EXAMPLE, example, whole};

/// A record directory and a token file only its owner can read.
struct Dirs {
    record: tempfile::TempDir,
    token: tempfile::TempDir,
}

impl Dirs {
    fn new() -> Dirs {
        let token = tempfile::tempdir().unwrap();
        let path = token.path().join("token");
        std::fs::write(&path, "t0ken\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        Dirs {
            record: tempfile::tempdir().unwrap(),
            token,
        }
    }

    /// A whole statement over these directories, attaching to `bus_url`.
    fn statement(&self, bus_url: &str) -> String {
        whole(
            self.record.path().to_str().unwrap(),
            bus_url,
            self.token.path().join("token").to_str().unwrap(),
        )
    }

    /// [`Dirs::statement`] written, and the command line naming it.
    fn line(&self, bus_url: &str) -> Written {
        written(&self.statement(bus_url))
    }

    /// Whether the record directory is as it was made: empty.
    fn untouched(&self) -> bool {
        std::fs::read_dir(self.record.path()).unwrap().count() == 0
    }
}

/// A bus URL on a port the test holds open and never answers, and the
/// listener, which says whether anything dialled it.
fn unanswered_bus() -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("ws://{}/remote/loopback/ws", listener.local_addr().unwrap());
    (listener, url)
}

fn dialled(listener: &TcpListener) -> bool {
    match listener.accept() {
        Ok(_) => true,
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => false,
        Err(e) => panic!("{e}"),
    }
}

fn never_stopped() -> &'static AtomicBool {
    static NEVER: AtomicBool = AtomicBool::new(false);
    &NEVER
}

fn stopped() -> &'static AtomicBool {
    static RAISED: AtomicBool = AtomicBool::new(true);
    &RAISED
}

/// The process run over `args` with the stop flag `stop`: its exit status
/// and what it wrote on its lines.
fn run_stopping(args: &[OsString], stop: fn() -> &'static AtomicBool) -> (u8, Vec<u8>) {
    let mut out = Vec::new();
    let status = main_with(args, &mut out, Path::new(PROC), &Flag::new(), stop);
    (status, out)
}

/// The detail of the one line `out` holds, `assistant_not_started` with
/// `reason` and `status`; panics unless `out` is that line alone.
fn not_started_alone(out: &[u8], reason: &str, status: u8) -> String {
    let lines = parsed(out);
    assert_eq!(lines.len(), 1, "{lines:#?}");
    let line = &lines[0];
    assert_eq!(line["event"], "assistant_not_started", "{line}");
    assert_eq!(line["reason"], reason, "{line}");
    assert_eq!(line["status"], status, "{line}");
    line["detail"].as_str().unwrap().to_owned()
}

/// The process run over `args`, never stopped: its exit status and what it
/// wrote on its lines.
fn run_with(args: &[OsString]) -> (u8, Vec<u8>) {
    run_stopping(args, never_stopped)
}

/// The files of `args`' words' heads, read.
pub(crate) fn pinned_heads(args: &Args) -> Heads {
    read_heads(&args.settings.wake.words).unwrap()
}

/// The scorers' models for `args`' words, each word's head read from the
/// file its `model` names.
pub(crate) fn pinned_models(args: &Args) -> Models {
    models(&pinned_heads(args)).unwrap()
}

/// The reason the process gives for the heads of `args`' words, which fail
/// to read or to load.
fn head_failure(args: &Args) -> String {
    match read_heads(&args.settings.wake.words) {
        Err(why) => why,
        Ok(heads) => match models(&heads) {
            Err((refused, why)) => {
                assert_eq!(refused, NotStarted::Head, "{why}");
                why
            }
            Ok(_) => panic!("the heads loaded"),
        },
    }
}

#[test]
fn a_command_line_or_a_statement_it_does_not_understand_exits_2_before_anything_is_opened() {
    let dirs = Dirs::new();
    let (listener, url) = unanswered_bus();
    let statement = dirs.statement(&url);
    let line = written(&statement);
    let mut texts = vec![
        "not = [TOML".to_owned(),
        format!("{statement}\n[front_end_lines]\ndetail = \"summary\"\n"),
        restated(
            &statement,
            "[front_end]",
            "retain_frames",
            "1\nretane_frames = 1",
        ),
        without(&statement, "[card]", "playback_mixer"),
        without(&statement, "[[word]]", "model"),
        restated(&statement, "[[word]]", "model", "\"\""),
    ];
    // Each section missing in turn.
    for header in [
        "[card]",
        "[recording]",
        "[relay]",
        "[front_end]",
        "[wake]",
        "[[word]]",
        "[deciding]",
        "[listening]",
        "[transcription]",
        "[gate]",
        "[turn]",
        "[own_playback]",
        "[[route]]",
        "[bus]",
        "[speech]",
        "[volume]",
        "[turn_record]",
        "[alerts]",
    ] {
        texts.push(cut(&statement, header));
    }
    let written: Vec<Written> = texts.iter().map(|text| written(text)).collect();
    let missing = dirs.record.path().join("no such statement");
    let mut lines = vec![
        Vec::new(),
        vec![OsString::from("--bogus"), "x".into()],
        [&line.line[..], &line.line[..]].concat(),
        [
            &line.line[..],
            &[OsString::from("--play"), "reply.wav".into()],
        ]
        .concat(),
        vec![OsString::from("--settings"), missing.clone().into()],
    ];
    lines.extend(written.iter().map(|w| w.line.clone()));
    for args in &lines {
        let (status, out) = run_with(args);
        assert_eq!(status, USAGE_ERROR, "{args:?}");
        let detail = not_started_alone(&out, "usage", USAGE_ERROR);
        assert!(!detail.is_empty(), "{args:?}");
    }
    let (_, out) = run_with(&[OsString::from("--settings"), missing.clone().into()]);
    let detail = not_started_alone(&out, "usage", USAGE_ERROR);
    assert!(detail.contains(&missing.display().to_string()), "{detail}");
    assert!(dirs.untouched());
    assert!(!dialled(&listener));
}

/// A second `[[word]]`, an address on the statement's route, named `name`
/// and scored by the head in the file `model`.
fn second_word(name: &str, model: &Path) -> String {
    format!(
        "\n[[word]]\nname = \"{name}\"\nmodel = {}\nphrase = \"alexa\"\n\
         threshold = 0.5\nlevel_floor_db = \"none\"\nmeaning = \"address\"\n\
         route = \"brain\"\n",
        settings::quoted(model.to_str().unwrap())
    )
}

#[test]
fn a_word_whose_head_cannot_be_read_or_is_refused_exits_1_naming_its_key_before_the_bus_is_dialled()
{
    let heads = tempfile::tempdir().unwrap();
    let missing = heads.path().join("no such head.onnx");
    let wrong = heads.path().join("identity.onnx");
    std::fs::write(&wrong, oww_test_graphs::IDENTITY_OVER_A_WINDOW).unwrap();
    for head in [&missing, &wrong] {
        let dirs = Dirs::new();
        let (listener, url) = unanswered_bus();
        let statement = format!("{}{}", dirs.statement(&url), second_word("alexa", head));
        let line = written(&statement);
        let (status, out) = run_with(&line.line);
        assert_eq!(status, flex_card::FAILED, "{head:?}");
        assert!(dirs.untouched(), "{head:?}");
        assert!(!dialled(&listener), "{head:?}");

        let why = head_failure(&cli::parse(&line.line).unwrap());
        assert!(why.starts_with("word[1].model: "), "{why}");
        assert!(why.contains(head.to_str().unwrap()), "{why}");
        assert_eq!(
            not_started_alone(&out, "head", flex_card::FAILED),
            why,
            "{head:?}"
        );
    }
}

#[test]
fn each_word_is_scored_by_the_head_its_model_names() {
    let dirs = Dirs::new();
    let statement = format!(
        "{}{}",
        dirs.statement("ws://127.0.0.1:9/bus"),
        second_word("alexa", &oww_test_data::head_path("alexa"))
    );
    let line = written(&statement);
    let args = cli::parse(&line.line).unwrap();
    let models = pinned_models(&args);
    assert_eq!(models.wake.heads.heads(), 2);
    check(&args, models).unwrap();
}

#[test]
fn graphs_that_will_not_load_exit_1_before_the_bus_is_dialled() {
    let dirs = Dirs::new();
    let (listener, url) = unanswered_bus();
    let heads = tempfile::tempdir().unwrap();
    let head = heads.path().join("head.onnx");
    std::fs::write(&head, "not a graph").unwrap();
    let statement = restated(
        &dirs.statement(&url),
        "[[word]]",
        "model",
        &settings::quoted(head.to_str().unwrap()),
    );
    let (status, out) = run_with(&written(&statement).line);
    assert_eq!(status, flex_card::FAILED);
    // The graph that does not load is a word's head.
    let why = not_started_alone(&out, "head", flex_card::FAILED);
    assert!(why.starts_with("word[0].model: "), "{why}");
    assert!(dirs.untouched());
    assert!(!dialled(&listener));
}

#[test]
fn a_configuration_the_pipeline_refuses_exits_2_before_the_bus_is_dialled() {
    let dirs = Dirs::new();
    let (listener, url) = unanswered_bus();
    let statement = dirs.statement(&url);
    for (header, key, value) in [
        ("[turn]", "continuation_wait_s", "0"),
        ("[front_end]", "retain_frames", "1"),
        ("[[word]]", "route", "\"elsewhere\""),
        ("[[route]]", "utterances", "\"not a channel\""),
        ("[transcription]", "url", "\"https://127.0.0.1:9\""),
        ("[speech]", "url", "\"https://127.0.0.1:9\""),
    ] {
        let line = written(&restated(&statement, header, key, value));
        let (status, out) = run_with(&line.line);
        assert_eq!(status, USAGE_ERROR, "{key} {value}");
        not_started_alone(&out, "usage", USAGE_ERROR);
    }
    assert!(dirs.untouched());
    assert!(!dialled(&listener));
}

#[test]
fn the_whole_statement_s_configuration_is_one_the_pipeline_takes() {
    let dirs = Dirs::new();
    let line = dirs.line("ws://127.0.0.1:9/bus");
    let args = cli::parse(&line.line).unwrap();
    check(&args, pinned_models(&args)).unwrap();
}

#[test]
fn the_example_statement_is_read_and_its_configuration_is_one_the_pipeline_takes() {
    let line = written(&example(EXAMPLE));
    let args = cli::parse(&line.line).unwrap();
    check(&args, pinned_models(&args)).unwrap();
    assert_eq!(args.card.record.dir, "recordings");
}

#[test]
fn the_reachy_example_statement_is_read_and_its_configuration_is_one_the_pipeline_takes() {
    let line = written(&example(REACHY_EXAMPLE));
    let args = cli::parse(&line.line).unwrap();
    check(&args, pinned_models(&args)).unwrap();
}

/// The reference is the played signal times 4, so a reply at `volume.max_db`
/// from full scale reaches the reference at `max_db + 20·log10(4)` dBFS.
#[test]
fn the_reachy_example_s_loudest_reply_leaves_its_reference_unclipped() {
    let args = cli::parse(&written(&example(REACHY_EXAMPLE)).line).unwrap();
    let max_db = f64::from(args.settings.volume.bounds.max_db);
    assert!(max_db + 20.0 * 4f64.log10() < 0.0, "{max_db}");
}

/// The pipeline `args` configure, as [`check`] builds it.
fn built(args: &Args) -> turn_pipeline::Pipeline {
    let card = &args.card;
    turn_front_end::build(
        &args.settings,
        card.stream_key(),
        card.clock(),
        card.spec(),
        pinned_models(args),
        &run(card, CHECK_TAG),
    )
    .unwrap()
}

#[test]
fn checkpoints_a_budget_cannot_hold_exit_2_naming_their_keys_before_the_bus_is_dialled() {
    let dirs = Dirs::new();
    let (listener, url) = unanswered_bus();
    let statement = dirs.statement(&url);
    let args = cli::parse(&written(&statement).line).unwrap();
    let least = 2 * checkpoint_room(&built(&args));
    // Six channels of s16_le are 12 bytes a frame.
    let most = args.card.record.limits.budget_bytes() / 12;
    for (key, value, taken, why) in [
        (
            "checkpoint_budget_bytes",
            least - 1,
            least,
            format!(
                "turn_record.checkpoint_budget_bytes {} is below the least that holds two \
                 checkpoints of this pipeline, {least}",
                least - 1
            ),
        ),
        (
            "checkpoint_every_frames",
            most + 1,
            most,
            format!(
                "turn_record.checkpoint_every_frames {} is more frames than \
                 recording.budget_bytes {} holds at 12 bytes a frame, {most} at most",
                most + 1,
                args.card.record.limits.budget_bytes()
            ),
        ),
    ] {
        let refused = restated(&statement, "[turn_record]", key, &value.to_string());
        let line = written(&refused);
        let args = cli::parse(&line.line).unwrap();
        assert_eq!(check(&args, pinned_models(&args)).unwrap_err(), why);
        let (status, out) = run_with(&line.line);
        assert_eq!(status, USAGE_ERROR, "{key}");
        assert_eq!(not_started_alone(&out, "usage", USAGE_ERROR), why, "{key}");

        let taken = restated(&statement, "[turn_record]", key, &taken.to_string());
        let args = cli::parse(&written(&taken).line).unwrap();
        check(&args, pinned_models(&args)).unwrap();
    }
    assert!(dirs.untouched());
    assert!(!dialled(&listener));
}

#[test]
fn the_example_s_checkpoints_lie_well_inside_its_recording_and_its_budget_holds_them() {
    for text in [EXAMPLE, REACHY_EXAMPLE] {
        let args = cli::parse(&written(&example(text)).line).unwrap();
        let record = &args.settings.record;
        let limits = &args.card.record.limits;
        let frame_bytes = args.card.spec().frame_bytes() as u64;
        // The frames the recording is sure to hold: its budget less two files.
        let sure = (limits.budget_bytes() - 2 * limits.file_bytes()) / frame_bytes;
        assert!(
            4 * record.checkpoint_every_frames < sure,
            "{} {sure}",
            record.checkpoint_every_frames
        );
        let room = checkpoint_room(&built(&args));
        let span = sure.div_ceil(record.checkpoint_every_frames);
        assert!(
            (span + 1) * room <= record.checkpoint_budget_bytes,
            "{span} {room} {}",
            record.checkpoint_budget_bytes
        );
    }
}

#[test]
fn a_bus_nothing_answers_exits_1_after_the_first_attach_wait_and_no_card_is_looked_for() {
    let dirs = Dirs::new();
    let url = {
        let (listener, url) = unanswered_bus();
        drop(listener);
        url
    };
    let started = Instant::now();
    let (status, out) = run_with(&dirs.line(&url).line);
    assert_eq!(status, flex_card::FAILED);
    assert!(started.elapsed() >= Duration::from_millis(300));
    // The card's name matches none, and no `capture_failed` is written: the
    // card was not looked for.
    let why = not_started_alone(&out, "bus", flex_card::FAILED);
    assert!(why.starts_with(&format!("attaching to {url}: ")), "{why}");
    assert!(dirs.untouched());
}

#[test]
fn a_stop_during_the_attach_wait_is_a_stop_and_not_a_failure() {
    let dirs = Dirs::new();
    let (_listener, url) = unanswered_bus();
    let statement = restated(&dirs.statement(&url), "[bus]", "first_attach_ms", "60000");
    let args = cli::parse(&written(&statement).line).unwrap();
    let started = Instant::now();
    let unattached = attach(&args.settings, &AtomicBool::new(true)).err();
    assert_eq!(unattached, Some(Unattached::Stopped));
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn a_stop_during_the_attach_wait_exits_0_with_nothing_opened() {
    let dirs = Dirs::new();
    let (_listener, url) = unanswered_bus();
    let statement = restated(&dirs.statement(&url), "[bus]", "first_attach_ms", "60000");
    let started = Instant::now();
    let (status, out) = run_stopping(&written(&statement).line, stopped);
    assert_eq!(status, flex_card::STOPPED);
    assert_eq!(
        not_started_alone(&out, "stopped", flex_card::STOPPED),
        format!("stopped while attaching to {url}")
    );
    assert!(dirs.untouched());
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
}

/// The run's settings saved as the open closure saves them, into a
/// directory holding the run's first recording file.
#[test]
fn the_run_s_settings_are_saved_beside_its_recording_as_the_file_s_text() {
    let dir = tempfile::tempdir().unwrap();
    let recording = format!("0000000004-{}-0000000000.flog", scripted_card::RECORD_ID);
    std::fs::write(dir.path().join(&recording), b"frames").unwrap();
    let text = format!("# kept as written\n\n{}", example(EXAMPLE));
    let args = cli::parse(&written(&text).line).unwrap();
    save_settings(dir.path(), 4, scripted_card::RECORD_ID, &args.statement).unwrap();
    let name = format!(
        "0000000004-{}-0000000000.settings.toml",
        scripted_card::RECORD_ID
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join(&name)).unwrap(),
        text
    );
    let mut names: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, [recording, name]);
}

#[test]
fn settings_that_cannot_be_saved_are_refused_naming_them() {
    let dir = tempfile::tempdir().unwrap();
    let not_a_dir = dir.path().join("file");
    std::fs::write(&not_a_dir, b"").unwrap();
    let why = save_settings(&not_a_dir, 4, scripted_card::RECORD_ID, "a = 1\n").unwrap_err();
    assert!(why.starts_with("the settings: "), "{why}");
    let why = save_settings(dir.path(), 4, "not an id", "a = 1\n").unwrap_err();
    assert!(why.starts_with("the settings: "), "{why}");
}

/// A save made before the recording's first file is in the directory is
/// refused, so the copy is never saved and then deleted as describing no
/// recording.
#[test]
fn settings_saved_before_the_recording_s_first_file_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let why = save_settings(dir.path(), 4, scripted_card::RECORD_ID, "a = 1\n").unwrap_err();
    assert!(
        why.starts_with(&format!(
            "the settings: {}: no recording file of run 4",
            dir.path().display()
        )),
        "{why}"
    );
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

/// The SHA-256 of the pinned `hey_jarvis` head, as `//sansio/openwakeword`'s
/// README states it.
const HEY_JARVIS_SHA256: &str = "94a13cfe60075b132f6a472e7e462e8123ee70861bc3fb58434a73712ee0d2cb";

/// A directory holding run 4's first recording file.
fn recording_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let recording = format!("0000000004-{}-0000000000.flog", scripted_card::RECORD_ID);
    std::fs::write(dir.path().join(recording), b"frames").unwrap();
    dir
}

/// The example statement with its word's head in the file `model`, parsed.
fn scored_by(model: &Path) -> Args {
    let text = restated(
        &example(EXAMPLE),
        "[[word]]",
        "model",
        &settings::quoted(model.to_str().unwrap()),
    );
    cli::parse(&written(&text).line).unwrap()
}

/// The heads saved as the open closure saves them, the head's file replaced
/// after it was read and before the models were built: the file states the
/// bytes that scored, not what is at the path.
#[test]
fn the_run_s_heads_are_saved_beside_its_recording_as_the_bytes_that_scored() {
    let dir = recording_dir();
    let heads_dir = tempfile::tempdir().unwrap();
    let head = heads_dir.path().join("head.onnx");
    std::fs::copy(oww_test_data::head_path("hey_jarvis"), &head).unwrap();
    let args = scored_by(&head);
    let heads = read_heads(&args.settings.wake.words).unwrap();
    std::fs::copy(oww_test_data::head_path("alexa"), &head).unwrap();
    models(&heads).unwrap();
    save_heads(
        dir.path(),
        4,
        scripted_card::RECORD_ID,
        &args.settings.wake.words,
        &heads,
    )
    .unwrap();

    let loaded = run_heads::load(dir.path(), 4, scripted_card::RECORD_ID)
        .unwrap()
        .unwrap();
    let word = &args.settings.wake.words[0];
    assert_eq!(
        loaded.heads,
        [run_heads::Head {
            name: word.name.clone(),
            model: head.to_str().unwrap().to_owned(),
            path: head.to_str().unwrap().to_owned(),
            sha256: HEY_JARVIS_SHA256.to_owned(),
        }]
    );
    let name = format!(
        "0000000004-{}-0000000000.heads.json",
        scripted_card::RECORD_ID
    );
    assert_eq!(loaded.path, dir.path().join(name));
}

#[test]
fn heads_that_cannot_be_saved_are_refused_naming_them() {
    let args = scored_by(&oww_test_data::head_path("hey_jarvis"));
    let words = &args.settings.wake.words;
    let heads = read_heads(words).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let not_a_dir = dir.path().join("file");
    std::fs::write(&not_a_dir, b"").unwrap();
    let why = save_heads(&not_a_dir, 4, scripted_card::RECORD_ID, words, &heads).unwrap_err();
    assert!(why.starts_with("the heads: "), "{why}");
    let why = save_heads(dir.path(), 4, "not an id", words, &heads).unwrap_err();
    assert!(why.starts_with("the heads: "), "{why}");

    let dir = recording_dir();
    save_heads(dir.path(), 4, scripted_card::RECORD_ID, words, &heads).unwrap();
    let why = save_heads(dir.path(), 4, scripted_card::RECORD_ID, words, &heads).unwrap_err();
    assert!(why.starts_with("the heads: "), "{why}");
}

/// A save made before the recording's first file is in the directory is
/// refused, so the heads file is never saved and then deleted as describing
/// no recording.
#[test]
fn heads_saved_before_the_recording_s_first_file_are_refused() {
    let args = scored_by(&oww_test_data::head_path("hey_jarvis"));
    let words = &args.settings.wake.words;
    let heads = read_heads(words).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let why = save_heads(dir.path(), 4, scripted_card::RECORD_ID, words, &heads).unwrap_err();
    assert!(
        why.starts_with(&format!(
            "the heads: {}: no recording file of run 4",
            dir.path().display()
        )),
        "{why}"
    );
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn a_token_file_others_can_write_exits_1_before_the_bus_is_dialled() {
    let dirs = Dirs::new();
    let (listener, url) = unanswered_bus();
    let token = dirs.token.path().join("token");
    std::fs::set_permissions(&token, std::fs::Permissions::from_mode(0o646)).unwrap();
    let (status, out) = run_with(&dirs.line(&url).line);
    assert_eq!(status, flex_card::FAILED);
    let why = not_started_alone(&out, "bus", flex_card::FAILED);
    assert!(why.starts_with("the bus: "), "{why}");
    assert!(dirs.untouched());
    assert!(!dialled(&listener));
}

/// A token file other accounts can read is taken, and the bus is dialled with
/// it; the bus never answers, so the run ends after the first attach wait.
#[test]
fn a_token_file_others_can_read_reaches_the_bus() {
    let dirs = Dirs::new();
    let (listener, url) = unanswered_bus();
    let token = dirs.token.path().join("token");
    std::fs::set_permissions(&token, std::fs::Permissions::from_mode(0o644)).unwrap();
    let (status, out) = run_with(&dirs.line(&url).line);
    assert_eq!(status, flex_card::FAILED);
    not_started_alone(&out, "bus", flex_card::FAILED);
    assert!(dirs.untouched());
    assert!(dialled(&listener));
}
