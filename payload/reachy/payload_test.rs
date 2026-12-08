//! The Reachy payload's archive spec and the AArch64 files it ships.
//!
//! `REACHY_MTREE` is the spec the archive is written from; `REACHY_FILES` the
//! runfiles paths of the payload's files, built for the Reachy. The test
//! holds the spec's entries, modes and owners, and reads the ELF headers of
//! the binary and ONNX Runtime the spec names.

use std::collections::BTreeMap;

/// One entry of the spec: its type, mode, owners and, for a file, the path
/// of its content as the build wrote it.
#[derive(Debug)]
struct Entry {
    kind: String,
    mode: String,
    uid: String,
    gid: String,
    content: Option<String>,
}

fn spec() -> BTreeMap<String, Entry> {
    let path = std::env::var("REACHY_MTREE").expect("REACHY_MTREE");
    let text = std::fs::read_to_string(&path).expect("read the spec");
    let mut lines = text.lines();
    assert_eq!(lines.next(), Some("#mtree"));
    let mut entries = BTreeMap::new();
    for line in lines {
        let mut words = line.split(' ');
        let name = words.next().expect("a path");
        let path = name
            .strip_prefix("./")
            .unwrap_or_else(|| panic!("{name}: not from the root"));
        let keywords: BTreeMap<&str, &str> = words
            .map(|word| word.split_once('=').expect("keyword=value"))
            .collect();
        let get = |key: &str| keywords.get(key).map(|value| value.to_string());
        let entry = Entry {
            kind: get("type").expect("type"),
            mode: get("mode").expect("mode"),
            uid: get("uid").expect("uid"),
            gid: get("gid").expect("gid"),
            content: get("content"),
        };
        assert!(
            entries.insert(path.to_string(), entry).is_none(),
            "{path}: twice"
        );
    }
    entries
}

/// The bytes of the payload file the spec names for `path`, read from the
/// runfiles.
fn shipped(entries: &BTreeMap<String, Entry>, path: &str) -> Vec<u8> {
    let content = entries[path].content.as_deref().expect("a file's content");
    let files = std::env::var("REACHY_FILES").expect("REACHY_FILES");
    let matching: Vec<&str> = files
        .split(' ')
        .filter(|file| {
            let file = file.strip_prefix("../").unwrap_or(file);
            content.ends_with(&format!("/{file}"))
        })
        .collect();
    assert_eq!(matching.len(), 1, "{path}: {content} among {files}");
    std::fs::read(matching[0]).expect("read a payload file")
}

#[test]
fn the_spec_holds_the_payload_at_its_modes() {
    let entries = spec();
    let expected = [
        ("flex_assistant", "file", "0755"),
        ("libonnxruntime.so.1", "file", "0644"),
        ("licences", "dir", "0755"),
        ("licences/LICENSE", "file", "0644"),
        ("licences/NOTICE", "file", "0644"),
        ("licences/onnxruntime-ThirdPartyNotices.txt", "file", "0644"),
        ("licences/openwakeword.md", "file", "0644"),
        ("licences/silero_vad.LICENSE", "file", "0644"),
        ("models", "dir", "0755"),
        ("models/alexa_v0.1.onnx", "file", "0644"),
        ("models/hey_jarvis_v0.1.onnx", "file", "0644"),
        ("models/hey_mycroft_v0.1.onnx", "file", "0644"),
        ("run", "file", "0755"),
    ];
    let found: Vec<(&str, &str, &str)> = entries
        .iter()
        .map(|(path, entry)| (path.as_str(), entry.kind.as_str(), entry.mode.as_str()))
        .collect();
    assert_eq!(found, expected);
    for (path, entry) in &entries {
        assert_eq!(
            (entry.uid.as_str(), entry.gid.as_str()),
            ("0", "0"),
            "{path}"
        );
        assert_eq!(entry.content.is_some(), entry.kind == "file", "{path}");
    }
}

#[test]
fn the_binary_is_aarch64_and_finds_onnx_runtime_beside_it() {
    let binary = Elf::parse(shipped(&spec(), "flex_assistant"));
    assert_eq!(binary.machine, EM_AARCH64);
    assert!(
        binary
            .needed
            .iter()
            .any(|name| name == "libonnxruntime.so.1"),
        "{:?}",
        binary.needed
    );
    let runpath = binary.runpath.expect("a run path");
    assert!(
        runpath.split(':').any(|entry| entry == "$ORIGIN"),
        "{runpath}"
    );
}

#[test]
fn onnx_runtime_is_the_aarch64_library() {
    let library = Elf::parse(shipped(&spec(), "libonnxruntime.so.1"));
    assert_eq!(library.machine, EM_AARCH64);
    assert_eq!(library.soname.as_deref(), Some("libonnxruntime.so.1"));
}

const EM_AARCH64: u16 = 183;
const SHT_DYNAMIC: u32 = 6;
const DT_NULL: u64 = 0;
const DT_NEEDED: u64 = 1;
const DT_SONAME: u64 = 14;
const DT_RUNPATH: u64 = 29;

/// What the test reads of a little-endian ELF64 file: its machine and the
/// names its dynamic section gives.
struct Elf {
    machine: u16,
    needed: Vec<String>,
    soname: Option<String>,
    runpath: Option<String>,
}

impl Elf {
    fn parse(bytes: Vec<u8>) -> Elf {
        assert_eq!(&bytes[..4], b"\x7fELF", "not ELF");
        assert_eq!(bytes[4], 2, "not ELF64");
        assert_eq!(bytes[5], 1, "not little-endian");
        let u16_at = |at: usize| u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap());
        let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let u64_at = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
        let index = |value: u64| usize::try_from(value).unwrap();

        let section_headers = index(u64_at(0x28));
        let section_size = usize::from(u16_at(0x3a));
        let section = |n: usize| section_headers + n * section_size;
        let dynamic = (0..usize::from(u16_at(0x3c)))
            .map(section)
            .find(|&header| u32_at(header + 4) == SHT_DYNAMIC)
            .expect("a dynamic section");
        let strings = index(u64_at(section(index(u64::from(u32_at(dynamic + 40)))) + 24));
        let string = |offset: u64| {
            let start = strings + index(offset);
            let end = start
                + bytes[start..]
                    .iter()
                    .position(|&byte| byte == 0)
                    .expect("a terminated string");
            String::from_utf8(bytes[start..end].to_vec()).expect("UTF-8")
        };

        let mut elf = Elf {
            machine: u16_at(0x12),
            needed: Vec::new(),
            soname: None,
            runpath: None,
        };
        let start = index(u64_at(dynamic + 24));
        let end = start + index(u64_at(dynamic + 32));
        for entry in (start..end).step_by(16) {
            let value = u64_at(entry + 8);
            match u64_at(entry) {
                DT_NULL => break,
                DT_NEEDED => elf.needed.push(string(value)),
                DT_SONAME => elf.soname = Some(string(value)),
                DT_RUNPATH => elf.runpath = Some(string(value)),
                _ => {}
            }
        }
        elf
    }
}
