use std::path::Path;

use brenn_stage::{FrameSource, Planar, StreamKey};
use openwakeword::{ChunkScore, OwwStream};
use openwakeword_embeddings::EmbeddingStream;
use oww_test_data::{HEADS, head_path};

use super::*;

/// The pinned heads' files' SHA-256, as `//sansio/openwakeword`'s README
/// states them.
const PINNED_SHA256: [(&str, &str); 3] = [
    (
        "alexa",
        "6ff566a01d12670e8d9e3c59da32651db1575d17272a601b7f8a39283dfbae3e",
    ),
    (
        "hey_jarvis",
        "94a13cfe60075b132f6a472e7e462e8123ee70861bc3fb58434a73712ee0d2cb",
    ),
    (
        "hey_mycroft",
        "c2a311e8fa1338de89c31b3b46dc4dffd4af2f9a8d6ddead48893c2d301b1f18",
    ),
];

/// The heads read from the pinned heads' files named in `names`, in order.
fn read_pinned(names: &[&str]) -> Heads {
    let paths: Vec<_> = names.iter().map(|&name| head_path(name)).collect();
    let paths: Vec<&Path> = paths.iter().map(|p| p.as_path()).collect();
    read(&paths).unwrap_or_else(|e| panic!("read {names:?}: {e}"))
}

/// The bits of every score each head of `models` gives three seconds of a
/// deterministic tone, by head.
fn first_scores((front, heads): &mut (OwwFront, OwwHeads)) -> Vec<Vec<u32>> {
    let pcm: Vec<i16> = (0..48_000)
        .map(|i| ((i as f32 * 0.07).sin() * 3_000.0) as i16)
        .collect();
    let channels = [pcm.as_slice()];
    let source = Planar::new(StreamKey(1), 0, &channels).unwrap();
    let mut embeddings = Vec::new();
    EmbeddingStream::new()
        .embed(front, &source, source.held(), &mut |m| embeddings.push(m))
        .unwrap();
    let mut stream = OwwStream::new(heads);
    let mut out = Vec::new();
    for embedding in &embeddings {
        stream
            .score(heads, embedding, &mut |m| out.push(m))
            .unwrap();
    }
    let mut per_head = vec![Vec::new(); heads.heads()];
    for m in out {
        if let ChunkScore::Score(s) = m.body.score {
            per_head[m.body.head].push(s.to_bits());
        }
    }
    assert!(per_head.iter().all(|s| !s.is_empty()));
    per_head
}

#[test]
fn every_pinned_head_loads() {
    for name in HEADS {
        let (_, heads) = read_pinned(&[name]).models().unwrap();
        assert_eq!(heads.heads(), 1, "{name}");
        assert_eq!(heads.window(0), 16, "{name}");
    }
    assert_eq!(read_pinned(&HEADS).models().unwrap().1.heads(), HEADS.len());
}

/// The models' heads are in the order of the paths: each order gives each
/// head's score at that head's place, as the head scores alone.
#[test]
fn the_models_heads_are_in_the_order_asked() {
    let alone: Vec<Vec<u32>> = HEADS
        .iter()
        .map(|&name| first_scores(&mut read_pinned(&[name]).models().unwrap()))
        .map(|per_head| per_head.into_iter().next().unwrap())
        .collect();
    let orders = [
        ["hey_mycroft", "alexa", "hey_jarvis"],
        ["hey_jarvis", "hey_mycroft", "alexa"],
    ];
    for order in orders {
        let per_head = first_scores(&mut read_pinned(&order).models().unwrap());
        for (at, name) in order.iter().enumerate() {
            let i = HEADS.iter().position(|h| h == name).unwrap();
            assert_eq!(per_head[at], alone[i], "{name} at {at}");
        }
    }
}

#[test]
fn no_head_is_the_scorer_s_refusal() {
    let heads = read(&[]).unwrap();
    assert!(heads.sha256().is_empty());
    let Err(refused) = heads.models() else {
        panic!("models of no head loaded");
    };
    assert!(matches!(refused, LoadError::Heads(OwwError::NoHeads)));
    assert_eq!(refused.index(), None);
    assert_eq!(
        refused.keyed(|_| panic!("no head's key is asked for")),
        refused.to_string()
    );
}

/// Each digest is the SHA-256 of the pinned file read, as the scorer's
/// README states it, in the order of the paths.
#[test]
fn each_digest_is_its_file_s_sha256() {
    let order = ["hey_mycroft", "alexa", "hey_jarvis", "alexa"];
    let heads = read_pinned(&order);
    let digest = |name: &str| {
        PINNED_SHA256
            .iter()
            .find(|(pinned, _)| *pinned == name)
            .unwrap()
            .1
    };
    assert_eq!(
        heads.sha256(),
        order.map(|name| digest(name).to_owned()).as_slice()
    );
}

/// A path that does not exist is `Read` with its index and path, and the
/// first that cannot be read is the one named; the displayed error holds the
/// path and not the index.
#[test]
fn a_file_that_cannot_be_read_is_refused_naming_its_index_and_path() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing.onnx");
    let also = dir.path().join("also-missing.onnx");
    let jarvis = head_path("hey_jarvis");
    let Err(refused) = read(&[&jarvis, &missing, &also]) else {
        panic!("a missing file was read");
    };
    match &refused {
        LoadError::Read {
            index: 1,
            path,
            source,
        } => {
            assert_eq!(path, &missing);
            assert_eq!(source.kind(), std::io::ErrorKind::NotFound);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(refused.index(), Some(1));
    let said = refused.to_string();
    assert!(
        said.starts_with(&format!("{}: ", missing.display())),
        "{said}"
    );
    assert_eq!(
        refused.keyed(|index| format!("head {index}")),
        format!("head 1: {said}")
    );

    let Err(directory) = read(&[dir.path()]) else {
        panic!("a directory was read");
    };
    assert!(matches!(directory, LoadError::Read { index: 0, .. }));
}

/// A file of bytes that are no graph is read, and is refused by `models` as
/// `Head` with its index and path, wrapping the scorer's `Load`.
#[test]
fn a_file_that_is_no_graph_is_read_and_refused_at_load() {
    let dir = tempfile::tempdir().unwrap();
    let html = dir.path().join("head.onnx");
    std::fs::write(&html, "<html>not found</html>").unwrap();
    let jarvis = head_path("hey_jarvis");
    let heads = read(&[&jarvis, &html]).unwrap();
    assert_eq!(heads.sha256().len(), 2);
    let Err(refused) = heads.models() else {
        panic!("bytes that are no graph loaded");
    };
    match &refused {
        LoadError::Head {
            index: 1,
            path,
            source: OwwError::Load { head: 1, .. },
        } => assert_eq!(path, &html),
        other => panic!("{other:?}"),
    }
    let said = refused.to_string();
    assert!(said.starts_with(&format!("{}: ", html.display())), "{said}");
}

/// A file whose graph is not a head's shape is refused by `models` as `Head`
/// wrapping the scorer's `HeadShape`, with its index and path.
#[test]
fn a_file_of_another_shape_is_refused_at_load() {
    let dir = tempfile::tempdir().unwrap();
    let identity = dir.path().join("identity.onnx");
    std::fs::write(&identity, oww_test_graphs::IDENTITY_OVER_A_WINDOW).unwrap();
    let heads = read(&[&identity]).unwrap();
    let Err(refused) = heads.models() else {
        panic!("a head of another shape loaded");
    };
    match &refused {
        LoadError::Head {
            index: 0,
            path,
            source: OwwError::HeadShape { head: 0, .. },
        } => assert_eq!(path, &identity),
        other => panic!("{other:?}"),
    }
    assert_eq!(refused.index(), Some(0));
    let said = refused.to_string();
    assert!(said.contains(&identity.display().to_string()), "{said}");
    assert!(said.contains("[1, W, 96]"), "{said}");
}

/// A head of a window of 22 read from a file loads, its window read from its
/// graph, and one of 42 is refused naming its path and the window it declares.
#[test]
fn a_head_of_22_read_from_a_file_loads_and_one_of_42_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let of_22 = dir.path().join("of_22.onnx");
    let of_42 = dir.path().join("of_42.onnx");
    std::fs::write(&of_22, oww_test_graphs::A_HEAD_OF_22).unwrap();
    std::fs::write(&of_42, oww_test_graphs::A_HEAD_OF_42).unwrap();
    let jarvis = head_path("hey_jarvis");
    let (_, heads) = read(&[&jarvis, &of_22]).unwrap().models().unwrap();
    assert_eq!((heads.window(0), heads.window(1)), (16, 22));
    assert_eq!(heads.look_back(), 22);

    let Err(refused) = read(&[&jarvis, &of_42]).unwrap().models() else {
        panic!("a head of 42 loaded");
    };
    assert!(matches!(
        refused,
        LoadError::Head {
            index: 1,
            source: OwwError::HeadShape { head: 1, .. },
            ..
        }
    ));
    let said = refused.keyed(|index| format!("word[{index}].model"));
    assert!(
        said.starts_with(&format!("word[1].model: {}: ", of_42.display())),
        "{said}"
    );
    assert!(said.contains("42 embeddings"), "{said}");
}

/// `models` called twice gives two sets that score alike, and a file replaced
/// after `read` changes neither the models nor the digest.
#[test]
fn the_models_are_of_the_bytes_read() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("head.onnx");
    std::fs::copy(head_path("hey_jarvis"), &path).unwrap();
    let heads = read(&[&path]).unwrap();
    let digest = heads.sha256().to_vec();
    let first = first_scores(&mut heads.models().unwrap());

    std::fs::copy(head_path("alexa"), &path).unwrap();
    assert_eq!(heads.sha256(), digest.as_slice());
    assert_eq!(first_scores(&mut heads.models().unwrap()), first);
    assert_eq!(
        first_scores(&mut read_pinned(&["hey_jarvis"]).models().unwrap()),
        first,
        "the scores are hey_jarvis's"
    );
    assert_ne!(
        read(&[&path]).unwrap().sha256(),
        digest.as_slice(),
        "a fresh read sees the file replaced"
    );
}
