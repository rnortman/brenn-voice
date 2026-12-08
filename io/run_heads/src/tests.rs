use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::{
    Checked, Difference, Head, KIND, LoadError, Name, Unchecked, check, difference, load, save,
    stated,
};

const ID: &str = "0123456789abcdef0123456789abcdef";
const JARVIS: &str = "94a13cfe60075b132f6a472e7e462e8123ee70861bc3fb58434a73712ee0d2cb";
const ALEXA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn file_name(run: u32, record_id: &str) -> String {
    Name::first(KIND, run, record_id)
        .expect("the test's name parts")
        .to_string()
}

/// A recording file of run `run`, `seq` 0, as the recorder names it.
fn recording(dir: &Path, run: u32, record_id: &str) {
    let name = format!("{run:010}-{record_id}-0000000000.flog");
    fs::write(dir.join(name), b"frames").expect("the fixture writes");
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .expect("the directory lists")
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn head(name: &str, path: &str, sha256: &str) -> Head {
    Head {
        name: name.to_owned(),
        model: path.trim_start_matches("/home/pod/voice/").to_owned(),
        path: path.to_owned(),
        sha256: sha256.to_owned(),
    }
}

fn jarvis() -> Head {
    head(
        "hey_jarvis",
        "/home/pod/voice/models/hey_jarvis_v0.1.onnx",
        JARVIS,
    )
}

fn alexa() -> Head {
    head("alexa", "/home/pod/voice/models/alexa_v0.1.onnx", ALEXA)
}

#[test]
fn a_run_s_file_is_named_for_its_run() {
    assert_eq!(
        file_name(3, ID),
        format!("0000000003-{ID}-0000000000.heads.json")
    );
}

#[test]
fn a_list_saved_loads_back_equal_and_the_file_is_the_document() {
    let dir = tempfile::tempdir().unwrap();
    recording(dir.path(), 3, ID);
    let heads = vec![jarvis(), alexa()];
    save(dir.path(), 3, ID, &heads).unwrap();
    let path = dir.path().join(file_name(3, ID));
    let want = format!(
        "{{\n  \"heads\": [\n    {{\n      \"name\": \"hey_jarvis\",\n      \
         \"model\": \"models/hey_jarvis_v0.1.onnx\",\n      \
         \"path\": \"/home/pod/voice/models/hey_jarvis_v0.1.onnx\",\n      \
         \"sha256\": \"{JARVIS}\"\n    }},\n    {{\n      \"name\": \"alexa\",\n      \
         \"model\": \"models/alexa_v0.1.onnx\",\n      \
         \"path\": \"/home/pod/voice/models/alexa_v0.1.onnx\",\n      \
         \"sha256\": \"{ALEXA}\"\n    }}\n  ]\n}}\n"
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), want);
    let loaded = load(dir.path(), 3, ID).unwrap().expect("the file is there");
    assert_eq!(loaded.path, path);
    assert_eq!(loaded.heads, heads);
}

#[test]
fn an_empty_list_is_saved_and_loaded_back_empty() {
    let dir = tempfile::tempdir().unwrap();
    recording(dir.path(), 3, ID);
    save(dir.path(), 3, ID, &[]).unwrap();
    let path = dir.path().join(file_name(3, ID));
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "{\n  \"heads\": []\n}\n"
    );
    let loaded = load(dir.path(), 3, ID).unwrap().expect("the file is there");
    assert!(loaded.heads.is_empty());
}

#[test]
fn a_run_with_no_file_loads_as_none() {
    let dir = tempfile::tempdir().unwrap();
    assert!(load(dir.path(), 3, ID).unwrap().is_none());
}

#[test]
fn stated_joins_each_word_with_its_digest_in_order() {
    let words = [
        ("hey_jarvis", "/srv/heads/hey_jarvis_v0.1.onnx"),
        ("alexa", "heads/alexa_v0.1.onnx"),
    ];
    let digests = [JARVIS.to_owned(), ALEXA.to_owned()];
    let heads = stated(&words, &digests).unwrap();
    let here = std::env::current_dir().unwrap();
    assert_eq!(
        heads,
        [
            Head {
                name: "hey_jarvis".to_owned(),
                model: "/srv/heads/hey_jarvis_v0.1.onnx".to_owned(),
                path: "/srv/heads/hey_jarvis_v0.1.onnx".to_owned(),
                sha256: JARVIS.to_owned(),
            },
            Head {
                name: "alexa".to_owned(),
                model: "heads/alexa_v0.1.onnx".to_owned(),
                path: here
                    .join("heads/alexa_v0.1.onnx")
                    .into_os_string()
                    .into_string()
                    .unwrap(),
                sha256: ALEXA.to_owned(),
            },
        ]
    );
    assert!(stated(&[], &[]).unwrap().is_empty());
}

#[test]
fn stated_refuses_an_empty_model() {
    let refusal = stated(&[("hey_jarvis", "")], &[JARVIS.to_owned()]).unwrap_err();
    assert_eq!(refusal.kind(), io::ErrorKind::InvalidInput, "{refusal}");
}

#[test]
#[should_panic(expected = "one digest for each word: 1 words and 2 digests")]
fn stated_panics_on_another_count() {
    let _ = stated(
        &[("hey_jarvis", "/h.onnx")],
        &[JARVIS.to_owned(), ALEXA.to_owned()],
    );
}

#[test]
fn save_refuses_an_entry_it_would_not_load_and_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    recording(dir.path(), 3, ID);
    let refused = [
        (
            Head {
                name: String::new(),
                ..jarvis()
            },
            "head 1 has an empty name",
        ),
        (
            Head {
                model: String::new(),
                ..jarvis()
            },
            "head 1 has an empty model",
        ),
        (
            Head {
                path: "models/hey_jarvis_v0.1.onnx".to_owned(),
                ..jarvis()
            },
            "head 1 has a path that is not absolute, \"models/hey_jarvis_v0.1.onnx\"",
        ),
        (
            Head {
                sha256: JARVIS.to_uppercase(),
                ..jarvis()
            },
            "head 1 has a sha256 that is not 64 lowercase hex digits",
        ),
        (
            Head {
                sha256: JARVIS[1..].to_owned(),
                ..jarvis()
            },
            "head 1 has a sha256 that is not 64 lowercase hex digits",
        ),
    ];
    for (bad, why) in refused {
        let refusal = save(dir.path(), 3, ID, &[alexa(), bad]).unwrap_err();
        assert_eq!(refusal.kind(), io::ErrorKind::InvalidInput, "{why}");
        assert!(refusal.to_string().starts_with(why), "{refusal}");
    }
    assert_eq!(
        names(dir.path()),
        [format!("0000000003-{ID}-0000000000.flog")]
    );
}

/// Writes `text` as run 3's heads file and loads it.
fn load_text(text: &str) -> (PathBuf, LoadError) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(file_name(3, ID));
    fs::write(&path, text).unwrap();
    (path, load(dir.path(), 3, ID).unwrap_err())
}

#[test]
fn load_refuses_a_file_that_is_not_the_document_naming_its_path() {
    let entry = |extra: &str, path: &str, sha256: &str| {
        format!(
            "{{\"heads\": [{{\"name\": \"hey_jarvis\", \"model\": \"m.onnx\", \
             \"path\": \"{path}\", \"sha256\": \"{sha256}\"{extra}}}]}}"
        )
    };
    let malformed = [
        ("not JSON", "heads = []".to_owned()),
        ("no heads", "{}".to_owned()),
        ("the document as an array", "[[]]".to_owned()),
        (
            "an entry as an array",
            format!("{{\"heads\": [[\"hey_jarvis\", \"m.onnx\", \"/m.onnx\", \"{JARVIS}\"]]}}"),
        ),
        ("heads not a list", "{\"heads\": {}}".to_owned()),
        (
            "a key missing",
            format!("{{\"heads\": [{{\"name\": \"hey_jarvis\", \"sha256\": \"{JARVIS}\"}}]}}"),
        ),
        (
            "an unknown key in an entry",
            entry(", \"threshold\": 0.5", "/m.onnx", JARVIS),
        ),
        (
            "an unknown key in the document",
            "{\"heads\": [], \"run\": 3}".to_owned(),
        ),
        ("a relative path", entry("", "m.onnx", JARVIS)),
        ("a bad digest", entry("", "/m.onnx", "94a1")),
    ];
    for (what, text) in malformed {
        let (path, refusal) = load_text(&text);
        assert!(
            matches!(&refusal, LoadError::Malformed { path: p, .. } if *p == path),
            "{what}: {refusal:?}"
        );
        assert!(
            refusal
                .to_string()
                .starts_with(&format!("{} is not a heads file: ", path.display())),
            "{what}: {refusal}"
        );
    }
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join(file_name(3, ID)),
        entry("", "/m.onnx", JARVIS),
    )
    .unwrap();
    let loaded = load(dir.path(), 3, ID).unwrap().expect("the file is there");
    assert_eq!(loaded.heads[0].sha256, JARVIS);
}

#[test]
fn a_file_that_cannot_be_read_is_refused_naming_its_path() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(file_name(3, ID));
    fs::create_dir(&path).unwrap();
    let refusal = load(dir.path(), 3, ID).unwrap_err();
    assert!(
        matches!(&refusal, LoadError::Io { path: p, .. } if *p == path),
        "{refusal:?}"
    );
}

#[test]
fn difference_compares_names_and_digests_only() {
    assert_eq!(difference(&[], &[]), None);
    assert_eq!(difference(&[jarvis(), alexa()], &[jarvis(), alexa()]), None);
    let elsewhere = Head {
        model: "/tmp/heads/hey_jarvis_v0.1.onnx".to_owned(),
        path: "/tmp/heads/hey_jarvis_v0.1.onnx".to_owned(),
        ..jarvis()
    };
    assert_eq!(difference(&[jarvis()], &[elsewhere]), None);
}

#[test]
fn difference_of_two_lengths_is_a_count() {
    assert_eq!(
        difference(&[jarvis()], &[jarvis(), alexa()]),
        Some(Difference::Count {
            recorded: 1,
            scoring: 2
        })
    );
    assert_eq!(
        difference(&[], &[jarvis()]),
        Some(Difference::Count {
            recorded: 0,
            scoring: 1
        })
    );
    assert_eq!(
        Difference::Count {
            recorded: 0,
            scoring: 1
        }
        .to_string(),
        "the run scored 0 word(s) and this scoring has 1"
    );
}

#[test]
fn difference_of_a_digest_or_a_name_is_the_first_word_that_differs() {
    let other_bytes = Head {
        sha256: ALEXA.to_owned(),
        ..jarvis()
    };
    let renamed = Head {
        name: "jarvis".to_owned(),
        ..alexa()
    };
    let found = difference(&[jarvis(), alexa()], &[jarvis(), renamed.clone()]);
    assert_eq!(
        found,
        Some(Difference::Word {
            index: 1,
            recorded: alexa(),
            scoring: renamed.clone()
        })
    );
    let found = difference(&[jarvis(), alexa()], &[other_bytes.clone(), renamed]).unwrap();
    assert_eq!(
        found,
        Difference::Word {
            index: 0,
            recorded: jarvis(),
            scoring: other_bytes
        }
    );
    assert_eq!(
        found.to_string(),
        format!(
            "word 0: the run scored hey_jarvis with the head read from \
             /home/pod/voice/models/hey_jarvis_v0.1.onnx, SHA-256 {JARVIS}, and this scoring \
             has hey_jarvis with the head read from /home/pod/voice/models/hey_jarvis_v0.1.onnx, \
             SHA-256 {ALEXA}"
        )
    );
}

#[test]
fn check_is_same_for_the_heads_saved() {
    let dir = tempfile::tempdir().unwrap();
    recording(dir.path(), 3, ID);
    save(dir.path(), 3, ID, &[jarvis()]).unwrap();
    assert_eq!(
        check(dir.path(), 3, ID, &[jarvis()]).unwrap(),
        Checked::Same
    );
}

#[test]
fn check_of_an_empty_list_is_scored_nothing_whatever_is_scoring() {
    let dir = tempfile::tempdir().unwrap();
    recording(dir.path(), 3, ID);
    save(dir.path(), 3, ID, &[]).unwrap();
    let path = dir.path().join(file_name(3, ID));
    for scoring in [vec![], vec![jarvis()], vec![jarvis(), alexa()]] {
        assert_eq!(
            check(dir.path(), 3, ID, &scoring).unwrap(),
            Checked::ScoredNothing { path: path.clone() }
        );
    }
}

#[test]
fn check_with_no_file_is_absent_naming_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let refusal = check(dir.path(), 3, ID, &[jarvis()]).unwrap_err();
    assert!(
        matches!(
            &refusal,
            Unchecked::Absent { dir: d, run: 3, name } if d == dir.path() && *name == file_name(3, ID)
        ),
        "{refusal:?}"
    );
    assert!(refusal.is_refusal());
    assert_eq!(
        refusal.to_string(),
        format!(
            "run 3 of {}: no {} beside the recording: the recording has no statement of its heads",
            dir.path().display(),
            file_name(3, ID)
        )
    );
}

#[test]
fn checked_displays_what_a_replay_says_of_it() {
    let path = PathBuf::from("/rec/0000000003-x-0000000000.heads.json");
    assert_eq!(
        Checked::ScoredNothing { path }.to_string(),
        "/rec/0000000003-x-0000000000.heads.json states that the run scored no wake word: \
         this replay's heads are compared with nothing"
    );
    assert_eq!(
        Checked::Same.to_string(),
        "the run's heads are this replay's"
    );
}

#[test]
fn check_of_a_malformed_file_is_unread() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(file_name(3, ID));
    fs::write(&path, "not JSON").unwrap();
    let refusal = check(dir.path(), 3, ID, &[jarvis()]).unwrap_err();
    assert!(
        matches!(&refusal, Unchecked::Unread(LoadError::Malformed { path: p, .. }) if *p == path),
        "{refusal:?}"
    );
    assert!(!refusal.is_refusal());
}

#[test]
fn check_of_another_digest_differs_naming_the_file() {
    let dir = tempfile::tempdir().unwrap();
    recording(dir.path(), 3, ID);
    save(dir.path(), 3, ID, &[jarvis()]).unwrap();
    let path = dir.path().join(file_name(3, ID));
    let scoring = Head {
        sha256: ALEXA.to_owned(),
        ..jarvis()
    };
    let refusal = check(dir.path(), 3, ID, std::slice::from_ref(&scoring)).unwrap_err();
    let want = Difference::Word {
        index: 0,
        recorded: jarvis(),
        scoring,
    };
    assert!(
        matches!(&refusal, Unchecked::Differs { path: p, difference } if *p == path && **difference == want),
        "{refusal:?}"
    );
    assert!(refusal.is_refusal());
    assert_eq!(refusal.to_string(), format!("{}: {want}", path.display()));
}
