//! A capture stream read as bytes, handing every recovery to its caller: the
//! private seam the capture path's turn is written over.

use std::time::Duration;

use alsa::PCM;
use alsa::pcm::State;

use crate::{PcmError, RecoveryBudget, Retry};

/// A recovery the stream went through: the transfer or wait that failed, and the
/// stream restarted. Audio the device had buffered is gone and ALSA does not say how
/// much.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Recovery {
    /// The errno the failure carried: `EPIPE` for an overrun, `ESTRPIPE` for a
    /// suspend, anything else for a transfer error recovery cleared.
    pub(crate) errno: i32,
    /// ALSA's text for the failure.
    pub(crate) detail: String,
}

/// What a wait found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Wait {
    /// At least a period is waiting: the next read will not block.
    Ready,
    /// Nothing became ready within the timeout. Nothing about the stream changed.
    TimedOut,
    /// A signal woke the wait first. Nothing about the stream changed.
    Interrupted,
    /// The stream failed while being waited on and was recovered.
    Recovered(Recovery),
}

/// What a read returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Read {
    /// Frames were read, possibly none; [`CaptureSource::period`] holds them.
    /// `backlog_frames` were already waiting in the device's buffer when the
    /// read returned. When that cannot be read, the stream has failed after this
    /// read and the next wait reports it; a capture stream in that state has a
    /// full buffer, so the buffer size is reported.
    Period { backlog_frames: u32 },
    /// The read failed and the stream was recovered; nothing was read.
    Recovered(Recovery),
}

/// Where captured frames come from: bytes, with every recovery handed to the
/// caller, which is what lets the caller put the loss where it happened.
pub(crate) trait CaptureSource {
    /// Trigger the stream.
    fn start(&mut self) -> Result<(), PcmError>;
    /// Wait up to `timeout` for a period. A stream recovery left prepared is
    /// triggered before waiting.
    fn wait(&mut self, timeout: Duration) -> Result<Wait, PcmError>;
    /// Read what is ready. Called only after [`wait`](Self::wait) said `Ready`.
    fn read(&mut self) -> Result<Read, PcmError>;
    /// Interleaved frames exactly as the last read delivered them: a period, or
    /// fewer when the device delivered fewer.
    fn period(&self) -> &[u8];
    /// Stop the stream now; frames still in the device's buffer are discarded.
    fn stop(&mut self) -> Result<(), PcmError>;
}

/// An open capture PCM read as bytes, so no sample type is compiled in.
///
/// It charges a [`RecoveryBudget`]: past the ceiling, or when recovery itself
/// fails, the stream is over.
pub(crate) struct ByteCapture {
    pcm: PCM,
    /// One period of interleaved frames.
    buf: Vec<u8>,
    /// Bytes of `buf` the last read filled.
    filled: usize,
    frame_bytes: usize,
    buffer_frames: u32,
    budget: RecoveryBudget,
}

impl ByteCapture {
    /// Own an open capture PCM that was granted periods of `period_frames`,
    /// a buffer of `buffer_frames` and frames of `frame_bytes` bytes.
    pub(crate) fn new(
        pcm: PCM,
        period_frames: u32,
        buffer_frames: u32,
        frame_bytes: usize,
    ) -> Self {
        Self {
            pcm,
            buf: vec![0u8; period_frames as usize * frame_bytes],
            filled: 0,
            frame_bytes,
            buffer_frames,
            budget: RecoveryBudget::new(),
        }
    }

    /// The PCM's state, for tests that check what a stop left behind.
    #[cfg(test)]
    pub(crate) fn state(&self) -> State {
        self.pcm.state()
    }

    /// Frames waiting in the device's buffer now.
    fn backlog(&self) -> u32 {
        match self.pcm.avail_update() {
            Ok(n) => u32::try_from(n).unwrap_or(self.buffer_frames),
            Err(_) => self.buffer_frames,
        }
    }

    /// Charge a failed transfer and recover. `None` is a signal interruption;
    /// `Err` is a stream that is over.
    fn fail(&mut self, e: alsa::Error) -> Result<Option<Recovery>, PcmError> {
        let errno = e.errno();
        let detail = e.to_string();
        match self.budget.note_failure("capture", &self.pcm, e) {
            Ok(Retry::Interrupted) => Ok(None),
            Ok(Retry::Recovered) => Ok(Some(Recovery { errno, detail })),
            Err(reason) => Err(PcmError::Stream { reason }),
        }
    }
}

impl CaptureSource for ByteCapture {
    fn start(&mut self) -> Result<(), PcmError> {
        self.pcm.start().map_err(|e| PcmError::Stream {
            reason: format!("the stream would not start: {e}"),
        })
    }

    /// Recovery re-prepares the stream, and a prepared capture stream that is waited
    /// on never fills, so a stream found prepared is triggered first.
    fn wait(&mut self, timeout: Duration) -> Result<Wait, PcmError> {
        if self.pcm.state() == State::Prepared {
            self.start()?;
        }
        let ms = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
        match self.pcm.wait(Some(ms)) {
            Ok(true) => Ok(Wait::Ready),
            Ok(false) => Ok(Wait::TimedOut),
            Err(e) => Ok(match self.fail(e)? {
                None => Wait::Interrupted,
                Some(recovery) => Wait::Recovered(recovery),
            }),
        }
    }

    /// Called after a wait returned `Ready`, so it does not block. A
    /// signal-interrupted transfer is reissued.
    fn read(&mut self) -> Result<Read, PcmError> {
        self.filled = 0;
        loop {
            // `IO` holds nothing but the borrow, so one is made per read and the
            // PCM stays owned here.
            let read = self.pcm.io_bytes().readi(&mut self.buf);
            match read {
                Ok(frames) => {
                    self.budget.note_success();
                    self.filled = frames * self.frame_bytes;
                    return Ok(Read::Period {
                        backlog_frames: self.backlog(),
                    });
                }
                Err(e) => {
                    if let Some(recovery) = self.fail(e)? {
                        return Ok(Read::Recovered(recovery));
                    }
                }
            }
        }
    }

    fn period(&self) -> &[u8] {
        &self.buf[..self.filled]
    }

    fn stop(&mut self) -> Result<(), PcmError> {
        self.pcm.drop().map_err(|e| PcmError::Stream {
            reason: format!("the stream would not stop: {e}"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Granted, PcmParams, granted, open_pcm};
    use alsa::Direction;
    use alsa::pcm::Format;

    fn params(channels: u32, format: Format) -> PcmParams {
        PcmParams {
            rate_hz: 16_000,
            channels,
            format,
            period_frames: 320,
            periods: 16,
        }
    }

    fn null(params: &PcmParams) -> PCM {
        open_pcm("null", Direction::Capture, false, params)
            .expect("the ALSA configuration in force must define the `null` PCM")
    }

    fn byte_capture(pcm: PCM, frame_bytes: usize) -> ByteCapture {
        let g = granted(&pcm).expect("granted");
        ByteCapture::new(pcm, g.period_frames, g.buffer_frames, frame_bytes)
    }

    fn reads_a_whole_period(channels: u32, format: Format, sample_bytes: usize) {
        let p = params(channels, format);
        let pcm = null(&p);
        assert_eq!(
            granted(&pcm).expect("granted"),
            Granted {
                rate_hz: 16_000,
                channels,
                format,
                period_frames: 320,
                buffer_frames: 320 * 16,
            }
        );
        let mut capture = byte_capture(pcm, channels as usize * sample_bytes);
        capture.start().expect("start");
        assert_eq!(
            capture.wait(Duration::from_millis(100)).expect("wait"),
            Wait::Ready
        );
        match capture.read().expect("read") {
            Read::Period { backlog_frames } => {
                assert_eq!(
                    capture.period().len(),
                    320 * channels as usize * sample_bytes
                );
                assert!(backlog_frames <= 320 * 16, "{backlog_frames}");
            }
            other => panic!("expected a period, got {other:?}"),
        }
    }

    #[test]
    fn six_channels_of_s16_le_read_as_a_whole_period_of_bytes() {
        reads_a_whole_period(6, Format::S16LE, 2);
    }

    #[test]
    fn two_channels_of_s32_le_read_as_a_whole_period_of_bytes() {
        reads_a_whole_period(2, Format::S32LE, 4);
    }

    #[test]
    fn a_stream_left_prepared_by_recovery_is_running_after_the_next_wait() {
        // Recovery re-prepares a stream. A prepared capture stream that is waited on
        // never fills, so every wait would time out and a healthy device would read as
        // one that delivers nothing. Against the null device: no hardware, but the
        // same state machine.
        let pcm = null(&params(6, Format::S16LE));
        let mut capture = byte_capture(pcm, 6 * 2);
        capture.start().expect("start");
        capture.stop().expect("stop");
        capture.pcm.prepare().expect("prepare");
        assert_eq!(capture.state(), State::Prepared);
        assert_eq!(
            capture.wait(Duration::from_millis(100)).expect("wait"),
            Wait::Ready
        );
        assert_eq!(
            capture.state(),
            State::Running,
            "the wait must trigger the stream, or it is waiting on one that never fills"
        );
    }

    #[test]
    fn stopping_leaves_the_stream_stopped() {
        let pcm = null(&params(2, Format::S16LE));
        let mut capture = byte_capture(pcm, 2 * 2);
        capture.start().expect("start");
        assert_eq!(capture.state(), State::Running);
        capture.stop().expect("stop");
        assert_eq!(capture.state(), State::Setup);
    }
}
