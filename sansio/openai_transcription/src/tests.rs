use transcript::MAX_PHRASE_BYTES;

use super::*;

const FRAMES: [i16; 6] = [1, -2, 3, -4, 100, -100];
const BOUNDARY: u128 = 0x0123_4567_89ab_cdef_0011_2233_4455_6677;

fn audio() -> Audio<'static> {
    Audio::new(&FRAMES, 16_000).expect("audio")
}

fn form(language: Option<&str>, phrase_as: PhraseAs) -> Form {
    Form::new(
        "faster-whisper-small",
        language.map(str::to_owned),
        phrase_as,
    )
    .expect("form")
}

/// A form with the language `en` that sends no phrase.
fn english() -> Form {
    form(Some("en"), PhraseAs::Unsent)
}

fn phrase(text: &str) -> Phrase<'_> {
    Phrase::new(text).expect("a phrase")
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn contains(haystack: &[u8], needle: &str) -> bool {
    find(haystack, needle.as_bytes()).is_some()
}

/// The body's parts, each as its headers and its content, in order.
fn parts(request: &Request) -> Vec<(String, Vec<u8>)> {
    let boundary = request
        .content_type
        .strip_prefix("multipart/form-data; boundary=")
        .expect("multipart");
    let delimiter = format!("--{boundary}");
    let mut rest = request.body.as_slice();
    assert!(
        rest.starts_with(delimiter.as_bytes()),
        "opens with a delimiter"
    );
    let mut out = Vec::new();
    loop {
        rest = &rest[delimiter.len()..];
        if rest == b"--\r\n" {
            return out;
        }
        rest = rest.strip_prefix(b"\r\n").expect("a part follows");
        let end = find(rest, b"\r\n\r\n").expect("headers end");
        let headers = String::from_utf8(rest[..end].to_vec()).expect("text");
        rest = &rest[end + 4..];
        let next = find(rest, format!("\r\n{delimiter}").as_bytes()).expect("a delimiter");
        out.push((headers, rest[..next].to_vec()));
        rest = &rest[next + 2..];
    }
}

fn names(request: &Request) -> Vec<String> {
    parts(request)
        .into_iter()
        .map(|(headers, _)| {
            let start = headers.find("name=\"").expect("named") + 6;
            let len = headers[start..].find('"').expect("closed");
            headers[start..start + len].to_owned()
        })
        .collect()
}

fn confidence(body: &str) -> Option<Confidence> {
    reply(body.as_bytes()).expect("parses").confidence
}

#[test]
fn verbose_json_multi_segment_aggregates() {
    // Two segments of unequal duration: avg_logprob is duration-weighted, so
    // the 3 s segment (-0.5) dominates the 1 s segment (-0.1). Weighted mean =
    // (-0.1*1 + -0.5*3) / 4 = -0.4. no_speech_prob and compression_ratio take
    // the per-segment maximum.
    let body = r#"{
        "text": "hello world",
        "segments": [
            {"start": 0.0, "end": 1.0, "avg_logprob": -0.1, "no_speech_prob": 0.02, "compression_ratio": 1.2},
            {"start": 1.0, "end": 4.0, "avg_logprob": -0.5, "no_speech_prob": 0.30, "compression_ratio": 1.8}
        ]
    }"#;
    let conf = confidence(body).unwrap();
    assert!(
        (conf.avg_logprob() - (-0.4)).abs() < 1e-5,
        "{}",
        conf.avg_logprob()
    );
    assert!((conf.no_speech_prob() - 0.30).abs() < 1e-6);
    assert!((conf.compression_ratio() - 1.8).abs() < 1e-6);
    assert_eq!(conf.segments(), 2);
}

#[test]
fn verbose_json_single_segment_aggregates() {
    let body = r#"{
        "text": "hi",
        "segments": [
            {"start": 0.0, "end": 2.0, "avg_logprob": -0.23, "no_speech_prob": 0.05, "compression_ratio": 1.4}
        ]
    }"#;
    let conf = confidence(body).unwrap();
    assert!((conf.avg_logprob() - (-0.23)).abs() < 1e-5);
    assert!((conf.no_speech_prob() - 0.05).abs() < 1e-6);
    assert!((conf.compression_ratio() - 1.4).abs() < 1e-6);
    assert_eq!(conf.segments(), 1);
}

#[test]
fn plain_json_without_segments_parses_and_summarizes_none() {
    // A backend that ignores the format hint still parses; the absent
    // segments array yields no confidence.
    let t = reply(br#"{"text":"hey jarvis"}"#).unwrap();
    assert_eq!(t.text, "hey jarvis");
    assert!(t.confidence.is_none());
}

#[test]
fn segments_missing_quality_fields_keep_the_text() {
    let t = reply(br#"{"text":"hello","segments":[{"start":0.0,"end":1.0}]}"#).unwrap();
    assert_eq!(t.text, "hello");
    assert!(t.confidence.is_none());
}

#[test]
fn null_segments_keep_the_text() {
    let t = reply(br#"{"text":"hi","segments":null}"#).unwrap();
    assert_eq!(t.text, "hi");
    assert!(t.confidence.is_none());
}

#[test]
fn wrong_typed_segment_fields_keep_the_text() {
    // One segment has a null `start` and one a stringified `avg_logprob`:
    // both drop out of the summary, and the text survives.
    let body = r#"{
        "text": "still here",
        "segments": [
            {"start": null, "end": 1.0, "avg_logprob": -0.2, "no_speech_prob": 0.04, "compression_ratio": 1.3},
            {"start": 1.0, "end": 2.0, "avg_logprob": "-0.5", "no_speech_prob": 0.30, "compression_ratio": 1.8}
        ]
    }"#;
    let t = reply(body.as_bytes()).unwrap();
    assert_eq!(t.text, "still here");
    assert!(t.confidence.is_none());
}

#[test]
fn degraded_segment_is_skipped_not_defaulted() {
    let body = r#"{
        "text": "hi there",
        "segments": [
            {"start": 0.0, "end": 1.0, "avg_logprob": -0.2, "no_speech_prob": 0.04, "compression_ratio": 1.3},
            {"start": 1.0, "end": 2.0}
        ]
    }"#;
    let conf = confidence(body).unwrap();
    assert!((conf.avg_logprob() - (-0.2)).abs() < 1e-5);
    assert!((conf.no_speech_prob() - 0.04).abs() < 1e-6);
    assert!((conf.compression_ratio() - 1.3).abs() < 1e-6);
    assert_eq!(conf.segments(), 1);
}

#[test]
fn zero_duration_segments_fall_back_to_unweighted_mean() {
    // Durations summing to zero: the mean is unweighted, (-0.2 + -0.4) / 2.
    let body = r#"{
        "text": "x",
        "segments": [
            {"start": 0.0, "end": 0.0, "avg_logprob": -0.2, "no_speech_prob": 0.1, "compression_ratio": 1.0},
            {"start": 0.0, "end": 0.0, "avg_logprob": -0.4, "no_speech_prob": 0.2, "compression_ratio": 1.5}
        ]
    }"#;
    let conf = confidence(body).unwrap();
    assert!(
        (conf.avg_logprob() - (-0.3)).abs() < 1e-5,
        "{}",
        conf.avg_logprob()
    );
    assert_eq!(conf.segments(), 2);
}

#[test]
fn a_segment_with_a_figure_that_is_not_finite_is_skipped() {
    // 1e300 reads as an f32 infinity.
    let body = r#"{
        "text": "x",
        "segments": [
            {"start": 0.0, "end": 1.0, "avg_logprob": -0.2, "no_speech_prob": 0.04, "compression_ratio": 1.3},
            {"start": 1.0, "end": 2.0, "avg_logprob": -0.4, "no_speech_prob": 1e300, "compression_ratio": 1.5}
        ]
    }"#;
    let conf = confidence(body).unwrap();
    assert!((conf.avg_logprob() - (-0.2)).abs() < 1e-5);
    assert!((conf.no_speech_prob() - 0.04).abs() < 1e-6);
    assert_eq!(conf.segments(), 1);
}

#[test]
fn garbage_json_is_decode_error() {
    for body in [&b"not json at all{"[..], b"[]", b"{}", br#"{"text":3}"#] {
        let failure = reply(body).unwrap_err();
        assert_eq!(failure.kind, FailureKind::Unreadable, "{failure}");
    }
}

#[test]
fn a_text_over_the_cap_is_unreadable() {
    let at_cap = "a".repeat(MAX_TRANSCRIPT_BYTES);
    let body = format!(r#"{{"text":"{at_cap}"}}"#);
    assert_eq!(reply(body.as_bytes()).unwrap().text, at_cap);
    let over = "a".repeat(MAX_TRANSCRIPT_BYTES + 1);
    let body = format!(r#"{{"text":"{over}"}}"#);
    let failure = reply(body.as_bytes()).unwrap_err();
    assert_eq!(failure.kind, FailureKind::Unreadable);
}

#[test]
fn the_services_replies_parse_to_their_text_and_figures() {
    // As the service answered the committed wake clip, the command clip and a
    // second of digital silence.
    let wake = br#"{"task":"transcribe","language":"en","duration":1.2816875,"text":"Hey, Darvish!","words":null,"segments":[{"id":1,"seek":0,"start":0.0,"end":2.0,"text":" Hey, Darvish!","tokens":[50364,1911,11,7803,85,742,0,50464],"temperature":0.0,"avg_logprob":-0.9392361111111112,"compression_ratio":0.6190476190476191,"no_speech_prob":0.114990234375,"words":null}]}"#;
    let t = reply(wake).unwrap();
    assert_eq!(t.text, "Hey, Darvish!");
    let c = t.confidence.unwrap();
    assert!((c.avg_logprob() - (-0.939_236_1)).abs() < 1e-6);
    assert!((c.no_speech_prob() - 0.114_990_234).abs() < 1e-6);
    assert!((c.compression_ratio() - 0.619_047_6).abs() < 1e-6);
    assert_eq!(c.segments(), 1);

    let command = br#"{"task":"transcribe","language":"en","duration":1.088,"text":"What time is it?","words":null,"segments":[{"id":1,"seek":0,"start":0.0,"end":1.0,"text":" What time is it?","tokens":[50364,708,565,307,309,30,50414],"temperature":0.0,"avg_logprob":-0.3205566368997097,"compression_ratio":0.6666666666666666,"no_speech_prob":0.0150909423828125,"words":null}]}"#;
    let t = reply(command).unwrap();
    assert_eq!(t.text, "What time is it?");
    let c = t.confidence.unwrap();
    assert!((c.avg_logprob() - (-0.320_556_6)).abs() < 1e-6);
    assert!((c.no_speech_prob() - 0.015_090_942).abs() < 1e-6);
    assert!((c.compression_ratio() - 0.666_666_7).abs() < 1e-6);
    assert_eq!(c.segments(), 1);

    let silence = br#"{"task":"transcribe","language":"en","duration":1.0,"text":"","words":null,"segments":[]}"#;
    let t = reply(silence).unwrap();
    assert_eq!(t.text, "");
    assert_eq!(t.confidence, None);
}

#[test]
fn wav_round_trips() {
    let request = english().request(audio(), None, BOUNDARY);
    let parts = parts(&request);
    let (headers, wav) = &parts[0];
    assert_eq!(
        headers,
        "Content-Disposition: form-data; name=\"file\"; filename=\"segment.wav\"\r\n\
         Content-Type: audio/wav"
    );
    assert_eq!(wav.len(), 44 + FRAMES.len() * 2, "a 44-byte header");
    let mut reader = hound::WavReader::new(Cursor::new(wav.clone())).unwrap();
    assert_eq!(reader.spec().channels, 1);
    assert_eq!(reader.spec().sample_rate, 16_000);
    assert_eq!(reader.spec().bits_per_sample, 16);
    let decoded: Vec<i16> = reader.samples::<i16>().map(Result::unwrap).collect();
    assert_eq!(decoded, FRAMES.to_vec());
}

#[test]
fn the_wav_rate_is_the_audios() {
    let audio = Audio::new(&FRAMES, 48_000).unwrap();
    let request = form(None, PhraseAs::Unsent).request(audio, None, BOUNDARY);
    let wav = parts(&request).remove(0).1;
    let reader = hound::WavReader::new(Cursor::new(wav)).unwrap();
    assert_eq!(reader.spec().sample_rate, 48_000);
}

#[test]
fn the_request_is_the_shape_speaches_expects() {
    let request = english().request(audio(), None, BOUNDARY);
    assert_eq!(
        names(&request),
        [
            "file",
            "model",
            "response_format",
            "temperature",
            "language"
        ]
    );
    let body = &request.body;
    assert!(contains(
        body,
        "name=\"model\"\r\n\r\nfaster-whisper-small\r\n"
    ));
    assert!(contains(
        body,
        "name=\"response_format\"\r\n\r\nverbose_json\r\n"
    ));
    assert!(contains(body, "name=\"temperature\"\r\n\r\n0\r\n"));
    assert!(contains(body, "name=\"language\"\r\n\r\nen\r\n"));
    assert!(find(body, b"RIFF").is_some(), "carries the WAV bytes");
}

#[test]
fn the_content_type_names_the_boundary_the_body_uses() {
    let request = english().request(audio(), None, BOUNDARY);
    let boundary = "brenn-voice-0123456789abcdef0011223344556677";
    assert_eq!(
        request.content_type,
        format!("multipart/form-data; boundary={boundary}")
    );
    assert!(
        request
            .body
            .starts_with(format!("--{boundary}\r\n").as_bytes())
    );
    assert!(
        request
            .body
            .ends_with(format!("\r\n--{boundary}--\r\n").as_bytes())
    );
    let short = english().request(audio(), None, 1);
    assert!(
        short
            .content_type
            .ends_with("boundary=brenn-voice-00000000000000000000000000000001")
    );
}

#[test]
fn language_omitted_when_absent() {
    let request = form(None, PhraseAs::Both).request(audio(), None, BOUNDARY);
    assert!(!contains(&request.body, "name=\"language\""));
    assert_eq!(
        names(&request),
        ["file", "model", "response_format", "temperature"]
    );
}

#[test]
fn the_language_goes_with_every_request_whatever_the_phrase() {
    for phrase_as in [
        PhraseAs::Unsent,
        PhraseAs::Prompt,
        PhraseAs::Hotwords,
        PhraseAs::Both,
    ] {
        let form = form(Some("en"), phrase_as);
        for given in [None, Some(phrase("Hey Jarvis,"))] {
            let request = form.request(audio(), given, BOUNDARY);
            assert!(
                contains(&request.body, "name=\"language\"\r\n\r\nen\r\n"),
                "{phrase_as:?} {given:?}"
            );
        }
    }
}

#[test]
fn the_phrase_goes_to_the_parts_its_phrase_as_names() {
    let base = [
        "file",
        "model",
        "response_format",
        "temperature",
        "language",
    ];
    for (phrase_as, extra) in [
        (PhraseAs::Unsent, &[][..]),
        (PhraseAs::Prompt, &["prompt"][..]),
        (PhraseAs::Hotwords, &["hotwords"][..]),
        (PhraseAs::Both, &["prompt", "hotwords"][..]),
    ] {
        let request =
            form(Some("en"), phrase_as).request(audio(), Some(phrase("Hey Jarvis.")), BOUNDARY);
        let expected: Vec<&str> = base.iter().chain(extra).copied().collect();
        assert_eq!(names(&request), expected, "{phrase_as:?}");
        for name in extra {
            assert!(
                contains(
                    &request.body,
                    &format!("name=\"{name}\"\r\n\r\nHey Jarvis.\r\n")
                ),
                "{phrase_as:?} {name}"
            );
        }
    }
}

#[test]
fn prompt_and_hotwords_omitted_without_a_phrase() {
    for phrase_as in [
        PhraseAs::Unsent,
        PhraseAs::Prompt,
        PhraseAs::Hotwords,
        PhraseAs::Both,
    ] {
        let request = form(Some("en"), phrase_as).request(audio(), None, BOUNDARY);
        assert!(!contains(&request.body, "name=\"prompt\""), "{phrase_as:?}");
        assert!(
            !contains(&request.body, "name=\"hotwords\""),
            "{phrase_as:?}"
        );
        assert_eq!(
            names(&request),
            [
                "file",
                "model",
                "response_format",
                "temperature",
                "language"
            ],
            "{phrase_as:?}"
        );
    }
}

#[test]
fn the_form_refuses_an_empty_model_and_a_language_of_white_space() {
    assert_eq!(
        Form::new("", None, PhraseAs::Both),
        Err(FormError::EmptyModel)
    );
    for value in ["", " ", " \t\r\n"] {
        assert_eq!(
            Form::new("m", Some(value.into()), PhraseAs::Unsent),
            Err(FormError::EmptyLanguage),
            "{value:?}"
        );
        assert_eq!(
            check_language(value),
            Err(FormError::EmptyLanguage),
            "{value:?}"
        );
    }
    assert_eq!(check_language(" en "), Ok(()));
    let long = "a".repeat(MAX_PHRASE_BYTES + 1);
    assert!(Form::new("m", Some(long), PhraseAs::Prompt).is_ok());
    assert!(Form::new("m", Some(" en ".into()), PhraseAs::Hotwords).is_ok());
    assert_eq!(FormError::EmptyModel.to_string(), "the model is empty");
    assert_eq!(
        FormError::EmptyLanguage.to_string(),
        "the language is given and holds nothing but white space"
    );
}

#[test]
fn a_phrase_is_sent_as_given() {
    let request =
        form(None, PhraseAs::Prompt).request(audio(), Some(phrase(" Hey Jarvis,\n")), BOUNDARY);
    assert!(contains(
        &request.body,
        "name=\"prompt\"\r\n\r\n Hey Jarvis,\n\r\n"
    ));
    let most = "a".repeat(MAX_PHRASE_BYTES);
    let request = form(None, PhraseAs::Hotwords).request(audio(), Some(phrase(&most)), BOUNDARY);
    assert!(contains(
        &request.body,
        &format!("name=\"hotwords\"\r\n\r\n{most}\r\n")
    ));
}
