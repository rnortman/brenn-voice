use super::*;

/// A canonical WAV of 44-byte header: format tag `tag`, `channels`, `rate`,
/// `bits` per sample, and `data` as its sample bytes.
fn wav(tag: u16, channels: u16, rate: u32, bits: u16, data: &[u8]) -> Vec<u8> {
    let align = channels * bits / 8;
    let mut out = Vec::with_capacity(44 + data.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * u32::from(align)).to_le_bytes());
    out.extend_from_slice(&align.to_le_bytes());
    out.extend_from_slice(&bits.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(data);
    out
}

/// A one-channel 16-bit WAV of `samples` at `rate`.
fn pcm16(rate: u32, channels: u16, samples: &[i16]) -> Vec<u8> {
    let data: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    wav(1, channels, rate, 16, &data)
}

fn form() -> Form {
    Form::new("Kokoro-82M", "af_heart", 16_000).expect("a form")
}

fn text(s: &str) -> Text<'_> {
    Text::new(s).expect("text")
}

fn unreadable(body: &[u8]) -> Failure {
    let failure = form().reply(body).expect_err("unreadable");
    assert_eq!(failure.kind, FailureKind::Unreadable, "{failure}");
    failure
}

#[test]
fn success_yields_one_chunk_with_samples() {
    let request = form().request(text("hey jarvis"));
    assert_eq!(request.content_type, "application/json");
    let body = String::from_utf8(request.body).expect("JSON is UTF-8");
    assert!(body.contains(r#""model":"Kokoro-82M""#), "{body}");
    assert!(body.contains(r#""voice":"af_heart""#), "{body}");
    assert!(body.contains(r#""input":"hey jarvis""#), "{body}");
    assert!(body.contains(r#""response_format":"wav""#), "{body}");
    assert!(body.contains(r#""sample_rate":16000"#), "{body}");
    assert_eq!(
        body,
        r#"{"model":"Kokoro-82M","voice":"af_heart","input":"hey jarvis","response_format":"wav","sample_rate":16000}"#
    );

    let samples = [10i16, -20, 30, -40, 500, -500];
    let speech = form().reply(&pcm16(16_000, 1, &samples)).expect("speech");
    assert_eq!(speech.samples(), &samples);
    assert_eq!(speech.rate_hz(), 16_000);
    assert_eq!(speech.channels(), 1);
}

#[test]
fn text_with_quotation_marks_and_a_line_break_survives_the_json() {
    let said = "She said \"on\".\nThen\toff \\ done";
    let request = form().request(text(said));
    let parsed: serde_json::Value = serde_json::from_slice(&request.body).expect("JSON");
    assert_eq!(parsed["input"], said);
}

#[test]
fn wrong_rate_is_format_error() {
    let failure = form()
        .reply(&pcm16(24_000, 1, &[1, 2, 3]))
        .expect_err("unreadable");
    assert_eq!(failure.kind, FailureKind::Unreadable);
    assert!(failure.detail.contains("24000"), "{}", failure.detail);
    assert!(failure.detail.contains("16000"), "{}", failure.detail);
}

#[test]
fn zero_sample_body_is_decode_error() {
    unreadable(&pcm16(16_000, 1, &[]));
}

#[test]
fn garbage_body_is_decode_error() {
    unreadable(b"not a wav at all");
}

#[test]
fn an_empty_body_is_unreadable() {
    unreadable(b"");
}

#[test]
fn a_two_channel_or_a_float_wav_is_unreadable() {
    let failure = unreadable(&pcm16(16_000, 2, &[1, 2, 3, 4]));
    assert!(failure.detail.contains("2 channels"), "{}", failure.detail);
    let floats: Vec<u8> = [0.5f32, -0.5]
        .iter()
        .flat_map(|s| s.to_le_bytes())
        .collect();
    let failure = unreadable(&wav(3, 1, 16_000, 32, &floats));
    assert!(failure.detail.contains("float"), "{}", failure.detail);
}

#[test]
fn sample_data_short_of_the_header_is_unreadable() {
    let mut body = pcm16(16_000, 1, &[1, 2, 3, 4]);
    body.truncate(body.len() - 4);
    unreadable(&body);
}

#[test]
fn the_service_s_reply_reads_as_one_channel_speech_at_16_khz() {
    // The 44-byte head of the service's reply to "The kitchen light is on."
    // at 16 kHz, then 43 690 bytes of samples.
    let head =
        "52494646ceaa000057415645666d74201000000001000100803e0000007d00000200100064617461aaaa0000";
    let mut body: Vec<u8> = (0..head.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&head[i..i + 2], 16).expect("hex"))
        .collect();
    assert_eq!(body.len(), 44);
    body.extend((0..43_690u32).map(|i| (i % 251) as u8));
    let speech = form().reply(&body).expect("speech");
    assert_eq!(speech.channels(), 1);
    assert_eq!(speech.rate_hz(), 16_000);
    assert_eq!(speech.frames(), 21_845);
}

#[test]
fn what_the_form_refuses() {
    assert_eq!(
        Form::new("", "af_heart", 16_000),
        Err(FormError::EmptyModel)
    );
    assert_eq!(Form::new("m", "", 16_000), Err(FormError::EmptyVoice));
    for rate_hz in [0, 7_999, 48_001] {
        assert_eq!(
            Form::new("m", "v", rate_hz),
            Err(FormError::Rate { rate_hz })
        );
    }
    for rate_hz in [8_000, 24_000, 48_000] {
        assert_eq!(
            Form::new("m", "v", rate_hz).expect("taken").rate_hz(),
            rate_hz
        );
    }
}
