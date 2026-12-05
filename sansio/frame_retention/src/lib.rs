//! A ring of one stream's frames, in storage its caller supplies.
//!
//! [`Retention`] is read as a [`FrameSource`] and written as a [`FrameSink`].
//! It allocates nothing, starts no thread and reads no clock: the storage is
//! whatever the caller holds, a `&mut [T]` over a static buffer or a
//! `Box<[T]>`.
//!
//! Clocks: its indices are frames of its stream's clock in one epoch. It
//! names the stream and no epoch and no clock; its owner holds the stream's
//! clock and the clock's epoch. It holds one unbroken run of indices and
//! nothing else: at a loss of known length, and at a new epoch, its owner
//! calls [`Retention::restart`]. A break needs no call; the ring does not mark
//! one, and its owner knows where it lies.
//!
//! Saved state: a ring of `f32` frames is saved and restored by
//! [`Retention::save`] and [`Retention::restore`], under `brenn_stage::saved`'s
//! rules. What is saved is the span held and its frames; the stream, the
//! channel count and the capacity are configuration, and a ring of another
//! channel count or capacity refuses the bytes.

use core::fmt;
use core::marker::PhantomData;

use brenn_stage::{FrameSink, FrameSource, Span, StreamKey, saved};

/// A ring of the frames of one stream, every channel of it, in storage the
/// caller supplies.
///
/// Channel `c` owns `storage[c * capacity .. (c + 1) * capacity]`, and frame
/// `i` of a channel is at offset `i % capacity` of it, so pieces break at
/// multiples of the capacity in the stream's indices.
///
/// Its indices are frames of its stream's clock in one epoch; it names the
/// stream and no epoch or clock. It holds one unbroken run of indices.
/// [`held`](FrameSource::held) may lie either side of a break, which the ring
/// does not mark; it covers no loss of known length, since the owner restarts
/// the ring at one. [`room`](FrameSink::room) is where frames may be written
/// and no claim about frames. Handing out room ends the holding of the frames
/// one capacity earlier, at that moment, so `held` is true at every instant.
#[derive(Clone, Debug)]
pub struct Retention<T, S> {
    stream: StreamKey,
    channels: usize,
    capacity: u64,
    storage: S,
    start: u64,
    end: u64,
    _element: PhantomData<fn() -> T>,
}

impl<T, S: AsRef<[T]> + AsMut<[T]>> Retention<T, S> {
    /// A ring of `channels` channels of `stream` over `storage`, holding
    /// nothing, its room starting at `at`, an index of the stream's clock.
    ///
    /// The capacity is `storage`'s length over `channels`. Refuses no
    /// channels, an empty storage and a length that is not a multiple of
    /// `channels`.
    pub fn new(
        stream: StreamKey,
        channels: usize,
        storage: S,
        at: u64,
    ) -> Result<Self, RetentionError> {
        if channels == 0 {
            return Err(RetentionError::NoChannels);
        }
        let len = storage.as_ref().len();
        if len == 0 {
            return Err(RetentionError::NoStorage);
        }
        if !len.is_multiple_of(channels) {
            return Err(RetentionError::Ragged { len, channels });
        }
        Ok(Retention {
            stream,
            channels,
            capacity: (len / channels) as u64,
            storage,
            start: at,
            end: at,
            _element: PhantomData,
        })
    }

    /// The frames each channel holds at most: a length in frames of the
    /// stream's clock.
    pub fn capacity(&self) -> u64 {
        self.capacity
    }

    /// Advances the head over `span`, which a stage returned as written: the
    /// owner's, after the frames in it were written through
    /// [`chunk_mut`](FrameSink::chunk_mut). `span` is in the stream's
    /// indices.
    ///
    /// An empty span changes nothing, whatever its start. Otherwise refuses,
    /// changing nothing, a span that does not start where the frames held
    /// end and one longer than the capacity.
    pub fn wrote(&mut self, span: Span) -> Result<(), RetentionError> {
        if span.is_empty() {
            return Ok(());
        }
        if span.start() != self.end {
            return Err(RetentionError::NotContinuous {
                expected: self.end,
                got: span.start(),
            });
        }
        if span.len() > self.capacity {
            return Err(RetentionError::TooLong {
                len: span.len(),
                capacity: self.capacity,
            });
        }
        self.end = span.end();
        self.start = self.start.max(self.end.saturating_sub(self.capacity));
        Ok(())
    }

    /// Holds nothing, the room starting at `at`, an index of the stream's
    /// clock: what the owner calls at a loss of known length, with the first
    /// index after it, and at a new epoch, with that epoch's first index.
    pub fn restart(&mut self, at: u64) {
        self.start = at;
        self.end = at;
    }
}

impl<S: AsRef<[f32]> + AsMut<[f32]>> Retention<f32, S> {
    /// Appends the ring's state to `put`: its channel count and capacity, the
    /// start and end of what it holds, and each channel's held frames in
    /// index order. The room's frames are not saved. It allocates nothing
    /// where `put`'s vector has room.
    ///
    /// Clocks: the indices saved are frames of the ring's stream's clock in
    /// the epoch its owner holds; the stream key is configuration and is not
    /// saved.
    pub fn save(&self, put: &mut saved::Put<'_>) {
        put.mark(RETENTION_MARK);
        put.usize(self.channels);
        put.u64(self.capacity);
        put.u64(self.start);
        put.u64(self.end);
        let held = self.held();
        for c in 0..self.channels {
            for piece in brenn_stage::chunks(self, c, held) {
                put.f32s(piece);
            }
        }
    }

    /// Restores a state [`Retention::save`] saved into this ring. Refuses,
    /// changing nothing, another mark, another channel count or capacity, a
    /// held span longer than the capacity or ending before it starts, and
    /// bytes that end early.
    ///
    /// Clocks: the restored ring holds the saved indices of its stream's
    /// clock; its owner answers for writing next, from the saved end, frames
    /// of the same stream in the same epoch, or for restarting it first.
    pub fn restore(&mut self, take: &mut saved::Take<'_>) -> Result<(), saved::Refused> {
        let mut ahead = take.clone();
        ahead.mark(RETENTION_MARK)?;
        if ahead.usize("channel count")? != self.channels {
            return Err(saved::Refused::Value {
                what: "channel count",
            });
        }
        if ahead.u64()? != self.capacity {
            return Err(saved::Refused::Value { what: "capacity" });
        }
        let start = ahead.u64()?;
        let end = ahead.u64()?;
        let held = Span::new(start, end).ok_or(saved::Refused::Value { what: "held span" })?;
        if held.len() > self.capacity {
            return Err(saved::Refused::Value { what: "held span" });
        }
        let len = held.len() as usize;
        let frames = ahead.f32s(len.saturating_mul(self.channels))?;
        *take = ahead;
        self.start = start;
        self.end = end;
        let mut values = frames.iter();
        for c in 0..self.channels {
            let mut at = held;
            while !at.is_empty() {
                let (offset, n) = self.piece(at);
                let base = c * self.capacity as usize + offset;
                for slot in &mut self.storage.as_mut()[base..base + n] {
                    *slot = values.next().expect("frames counted when read");
                }
                at = Span::new(at.start() + n as u64, at.end()).expect("a piece within the span");
            }
        }
        Ok(())
    }
}

/// [`Retention`]'s mark in saved bytes.
const RETENTION_MARK: u32 = u32::from_le_bytes(*b"ret1");

impl<T, S> Retention<T, S> {
    /// The offset within a channel's storage of `span`'s first frame, and the
    /// frames of `span` from its start up to the wrap.
    fn piece(&self, span: Span) -> (usize, usize) {
        let offset = span.start() % self.capacity;
        let len = span.len().min(self.capacity - offset);
        (offset as usize, len as usize)
    }

    fn check_channel(&self, channel: usize) {
        assert!(
            channel < self.channels,
            "channel {channel} of a ring of {} channels",
            self.channels
        );
    }
}

impl<T, S: AsRef<[T]>> FrameSource<T> for Retention<T, S> {
    fn stream(&self) -> StreamKey {
        self.stream
    }

    fn channels(&self) -> usize {
        self.channels
    }

    fn held(&self) -> Span {
        Span::new(self.start, self.end).expect("a ring's start is not after its end")
    }

    fn chunk(&self, channel: usize, span: Span) -> &[T] {
        self.check_channel(channel);
        let held = self.held();
        assert!(
            held.contains(&span),
            "{span} is not within the frames held, {held}"
        );
        let (offset, len) = self.piece(span);
        let base = channel * self.capacity as usize + offset;
        &self.storage.as_ref()[base..base + len]
    }
}

impl<T, S: AsRef<[T]> + AsMut<[T]>> FrameSink<T> for Retention<T, S> {
    fn channels(&self) -> usize {
        self.channels
    }

    fn room(&self) -> Span {
        Span::new(self.end, self.end.saturating_add(self.capacity))
            .expect("a ring's room ends at or after its head")
    }

    fn chunk_mut(&mut self, channel: usize, span: Span) -> &mut [T] {
        self.check_channel(channel);
        let room = self.room();
        assert!(
            room.contains(&span),
            "{span} is not within the room, {room}"
        );
        let (offset, len) = self.piece(span);
        // The memory handed out is that of the frames one capacity earlier.
        let piece_end = span.start() + len as u64;
        if let Some(released) = piece_end.checked_sub(self.capacity) {
            self.start = self.start.max(released);
        }
        let base = channel * self.capacity as usize + offset;
        &mut self.storage.as_mut()[base..base + len]
    }
}

/// Why a [`Retention`] refused its storage or a span.
///
/// The indices in `NotContinuous` are frames of the ring's stream's clock in
/// one epoch; the lengths in `TooLong` and `Ragged` are counts of frames and
/// of elements. A refusal changes nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetentionError {
    /// A ring of no channels.
    NoChannels,
    /// Storage of no elements.
    NoStorage,
    /// Storage whose length is not a multiple of the channels.
    Ragged {
        /// The storage's length, in elements.
        len: usize,
        /// The channels asked for.
        channels: usize,
    },
    /// A written span that does not start where the frames held end.
    NotContinuous {
        /// Where the frames held end.
        expected: u64,
        /// Where the span starts.
        got: u64,
    },
    /// A written span longer than the ring holds.
    TooLong {
        /// The span's length in frames.
        len: u64,
        /// The ring's capacity in frames.
        capacity: u64,
    },
}

impl fmt::Display for RetentionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoChannels => f.write_str("a ring has at least one channel"),
            Self::NoStorage => f.write_str("a ring's storage holds at least one element"),
            Self::Ragged { len, channels } => write!(
                f,
                "storage of {len} elements is not a whole number of {channels} channels"
            ),
            Self::NotContinuous { expected, got } => write!(
                f,
                "frames written from {got} where the frames held end at {expected}"
            ),
            Self::TooLong { len, capacity } => {
                write!(f, "{len} frames written to a ring of {capacity}")
            }
        }
    }
}

impl std::error::Error for RetentionError {}

#[cfg(test)]
mod tests {
    use super::*;
    use brenn_stage::{chunks, write, write_with};

    const KEY: StreamKey = StreamKey(7);

    fn span(start: u64, end: u64) -> Span {
        Span::new(start, end).unwrap()
    }

    /// The value written at frame `i` of channel `c`.
    fn value(c: usize, i: u64) -> f32 {
        (c as u64 * 100_000 + i) as f32
    }

    /// Writes frames `span` of every channel, then advances the head.
    fn put<S: AsRef<[f32]> + AsMut<[f32]>>(ring: &mut Retention<f32, S>, span: Span) {
        for c in 0..FrameSink::channels(ring) {
            write_with(ring, c, span, |i| value(c, span.start() + i as u64));
        }
        ring.wrote(span).unwrap();
    }

    /// Every frame of `span` of every channel, read across the ring's pieces.
    fn read<S: AsRef<[f32]>>(ring: &Retention<f32, S>, span: Span) -> Vec<Vec<f32>> {
        (0..FrameSource::channels(ring))
            .map(|c| chunks(ring, c, span).flatten().copied().collect())
            .collect()
    }

    fn expected(channels: usize, span: Span) -> Vec<Vec<f32>> {
        (0..channels)
            .map(|c| (span.start()..span.end()).map(|i| value(c, i)).collect())
            .collect()
    }

    #[test]
    fn what_is_written_reads_back_at_its_indices_across_several_wraps() {
        let mut ring = Retention::new(KEY, 3, vec![0.0f32; 3 * 10].into_boxed_slice(), 5).unwrap();
        assert_eq!(ring.capacity(), 10);
        assert_eq!(ring.stream(), KEY);
        assert_eq!(ring.held(), span(5, 5));
        let mut at = 5;
        for len in [3, 7, 10, 1, 9, 4, 10, 6] {
            let s = span(at, at + len);
            put(&mut ring, s);
            at += len;
            let held = ring.held();
            assert_eq!(held.end(), at);
            assert!(held.len() <= 10);
            assert_eq!(read(&ring, held), expected(3, held), "after {s}");
        }
        assert!(at > 5 + 4 * 10, "the test wraps several times");
        assert_eq!(ring.held(), span(at - 10, at));
    }

    #[test]
    fn pieces_break_at_multiples_of_the_capacity() {
        let mut ring = Retention::new(KEY, 2, vec![0.0f32; 8].into_boxed_slice(), 0).unwrap();
        put(&mut ring, span(0, 4));
        put(&mut ring, span(4, 7));
        let pieces: Vec<usize> = chunks(&ring, 1, span(3, 7)).map(<[f32]>::len).collect();
        assert_eq!(pieces, [1, 3]);
        assert_eq!(ring.chunk(0, span(3, 7)), [value(0, 3)]);
        assert_eq!(
            ring.chunk(1, span(4, 7)),
            [value(1, 4), value(1, 5), value(1, 6)]
        );
        assert!(ring.chunk(0, span(5, 5)).is_empty());
        assert_eq!(ring.room(), span(7, 11));
        assert_eq!(ring.chunk_mut(0, span(7, 11)).len(), 1);
        assert_eq!(ring.chunk_mut(0, span(8, 11)).len(), 3);
    }

    #[test]
    fn handing_out_room_ends_the_holding_of_the_frames_a_capacity_earlier() {
        let mut ring = Retention::new(KEY, 2, vec![0.0f32; 8].into_boxed_slice(), 0).unwrap();
        put(&mut ring, span(0, 4));
        assert_eq!(ring.held(), span(0, 4));
        let piece = ring.chunk_mut(1, span(4, 6));
        assert_eq!(piece.len(), 2);
        piece.fill(-1.0);
        assert_eq!(ring.held(), span(2, 4), "frames 0 and 1 share that memory");
        assert_eq!(read(&ring, ring.held()), expected(2, span(2, 4)));
        // A smaller request after a larger one gives nothing back.
        let _ = ring.chunk_mut(0, span(4, 5));
        assert_eq!(ring.held(), span(2, 4));
        ring.wrote(span(4, 6)).unwrap();
        assert_eq!(ring.held(), span(2, 6));
        write(&mut ring, 0, 6, &[1.0, 2.0, 3.0, 4.0]);
        assert_eq!(ring.held(), span(6, 6), "every frame held was handed out");
        ring.wrote(span(6, 10)).unwrap();
        assert_eq!(ring.held(), span(6, 10));
        let back: Vec<f32> = chunks(&ring, 0, span(6, 10)).flatten().copied().collect();
        assert_eq!(back, [1.0, 2.0, 3.0, 4.0]);
    }

    #[test]
    fn wrote_refuses_a_span_that_does_not_follow_or_is_too_long_and_takes_an_empty_one() {
        let mut ring = Retention::new(KEY, 1, vec![0.0f32; 4].into_boxed_slice(), 10).unwrap();
        put(&mut ring, span(10, 12));
        assert_eq!(
            ring.wrote(span(13, 14)),
            Err(RetentionError::NotContinuous {
                expected: 12,
                got: 13
            })
        );
        assert_eq!(
            ring.wrote(span(11, 12)),
            Err(RetentionError::NotContinuous {
                expected: 12,
                got: 11
            })
        );
        assert_eq!(
            ring.wrote(span(12, 17)),
            Err(RetentionError::TooLong {
                len: 5,
                capacity: 4
            })
        );
        assert_eq!(ring.held(), span(10, 12));
        ring.wrote(span(3, 3)).unwrap();
        ring.wrote(span(99, 99)).unwrap();
        assert_eq!(ring.held(), span(10, 12));
        ring.wrote(span(12, 16)).unwrap();
        assert_eq!(ring.held(), span(12, 16), "held never exceeds the capacity");
    }

    #[test]
    fn restart_empties_and_re_anchors() {
        let mut ring = Retention::new(KEY, 2, vec![0.0f32; 10].into_boxed_slice(), 0).unwrap();
        put(&mut ring, span(0, 5));
        ring.restart(1000);
        assert_eq!(ring.held(), span(1000, 1000));
        assert_eq!(ring.room(), span(1000, 1005));
        assert_eq!(
            ring.wrote(span(5, 6)),
            Err(RetentionError::NotContinuous {
                expected: 1000,
                got: 5
            })
        );
        put(&mut ring, span(1000, 1003));
        assert_eq!(read(&ring, ring.held()), expected(2, span(1000, 1003)));
        ring.restart(3);
        assert_eq!(ring.held(), span(3, 3), "an earlier index is taken");
    }

    #[test]
    fn new_refuses_no_channels_no_storage_and_a_ragged_length() {
        assert_eq!(
            Retention::<f32, _>::new(KEY, 0, vec![0.0f32; 4], 0).unwrap_err(),
            RetentionError::NoChannels
        );
        assert_eq!(
            Retention::<f32, _>::new(KEY, 2, Vec::<f32>::new(), 0).unwrap_err(),
            RetentionError::NoStorage
        );
        assert_eq!(
            Retention::<f32, _>::new(KEY, 3, vec![0.0f32; 10], 0).unwrap_err(),
            RetentionError::Ragged {
                len: 10,
                channels: 3
            }
        );
        for e in [
            RetentionError::NoChannels,
            RetentionError::NoStorage,
            RetentionError::Ragged {
                len: 10,
                channels: 3,
            },
            RetentionError::NotContinuous {
                expected: 1,
                got: 2,
            },
            RetentionError::TooLong {
                len: 5,
                capacity: 4,
            },
        ] {
            assert!(!e.to_string().is_empty());
        }
    }

    #[test]
    fn it_works_over_a_borrowed_slice() {
        let mut storage = [0.0f32; 6];
        {
            let mut ring = Retention::new(KEY, 2, &mut storage[..], 2).unwrap();
            put(&mut ring, span(2, 5));
            put(&mut ring, span(5, 6));
            assert_eq!(ring.held(), span(3, 6));
            assert_eq!(read(&ring, span(3, 6)), expected(2, span(3, 6)));
        }
        // Channel 1 owns the second half; frame 5 sits at offset 5 % 3.
        assert_eq!(storage[3 + 2], value(1, 5));
    }

    #[test]
    fn room_is_cut_at_the_end_of_the_indices() {
        let mut ring = Retention::new(KEY, 1, vec![0.0f32; 8], u64::MAX - 3).unwrap();
        assert_eq!(ring.room(), span(u64::MAX - 3, u64::MAX));
        ring.chunk_mut(0, span(u64::MAX - 3, u64::MAX)).fill(1.0);
        ring.wrote(span(u64::MAX - 3, u64::MAX)).unwrap();
        assert_eq!(ring.room(), span(u64::MAX, u64::MAX));
    }

    fn saved<S: AsRef<[f32]> + AsMut<[f32]>>(ring: &Retention<f32, S>) -> Vec<u8> {
        let mut out = Vec::new();
        ring.save(&mut saved::Put::new(&mut out));
        out
    }

    #[test]
    fn a_restored_ring_holds_what_the_saved_one_held_and_continues_alike() {
        let mut ring = Retention::new(KEY, 3, vec![0.0f32; 3 * 10], 5).unwrap();
        for s in [span(5, 12), span(12, 19)] {
            put(&mut ring, s);
        }
        assert_eq!(ring.held(), span(9, 19), "the held frames wrap");
        let bytes = saved(&ring);
        let mut back = Retention::new(KEY, 3, vec![0.0f32; 3 * 10], 0).unwrap();
        let mut take = saved::Take::new(&bytes);
        back.restore(&mut take).unwrap();
        take.finish().unwrap();
        assert_eq!(back.held(), ring.held());
        assert_eq!(back.room(), ring.room());
        assert_eq!(read(&back, back.held()), read(&ring, ring.held()));
        assert_eq!(saved(&back), bytes, "a second save is the first's bytes");
        for s in [span(19, 23), span(23, 30)] {
            put(&mut ring, s);
            put(&mut back, s);
            assert_eq!(back.held(), ring.held());
            assert_eq!(read(&back, back.held()), read(&ring, ring.held()));
        }
    }

    #[test]
    fn restore_refuses_another_shape_a_wrong_mark_and_short_bytes_changing_nothing() {
        let mut ring = Retention::new(KEY, 2, vec![0.0f32; 2 * 8], 0).unwrap();
        put(&mut ring, span(0, 6));
        let bytes = saved(&ring);
        let mut other = Retention::new(KEY, 2, vec![0.0f32; 2 * 4], 40).unwrap();
        put(&mut other, span(40, 43));
        let before = saved(&other);
        let fewer = Retention::new(KEY, 1, vec![0.0f32; 8], 0).unwrap();
        let mut wrong_mark = bytes.clone();
        wrong_mark[0] ^= 1;
        let cases: [(&[u8], saved::Refused); 3] = [
            (&bytes, saved::Refused::Value { what: "capacity" }),
            (
                &saved(&fewer),
                saved::Refused::Value {
                    what: "channel count",
                },
            ),
            (
                &wrong_mark,
                saved::Refused::Mark {
                    expected: RETENTION_MARK,
                    found: RETENTION_MARK ^ 1,
                },
            ),
        ];
        for (offered, refused) in cases {
            let mut take = saved::Take::new(offered);
            assert_eq!(other.restore(&mut take), Err(refused));
            assert_eq!(take.left(), offered.len(), "nothing consumed");
            assert_eq!(saved(&other), before);
        }
        // Offered to a ring of the saved shape. The start and the end are the
        // two `u64`s after the mark, the channel count and the capacity.
        let mut same = Retention::new(KEY, 2, vec![0.0f32; 2 * 8], 0).unwrap();
        let patched = |start: u64, end: u64| {
            let mut patched = bytes.clone();
            patched[20..28].copy_from_slice(&start.to_le_bytes());
            patched[28..36].copy_from_slice(&end.to_le_bytes());
            patched
        };
        let longer_than_capacity = patched(0, 9);
        let ends_before_start = patched(6, 5);
        let short = bytes[..bytes.len() - 1].to_vec();
        for offered in [longer_than_capacity, ends_before_start, short] {
            let mut take = saved::Take::new(&offered);
            let refused = same.restore(&mut take).unwrap_err();
            if offered.len() == bytes.len() {
                assert_eq!(refused, saved::Refused::Value { what: "held span" });
            } else {
                assert!(matches!(refused, saved::Refused::Short { .. }));
            }
            assert_eq!(take.left(), offered.len(), "nothing consumed");
            assert_eq!(same.held(), span(0, 0));
        }
        put(&mut other, span(43, 46));
        assert_eq!(read(&other, other.held()), expected(2, span(42, 46)));
    }

    #[test]
    #[should_panic(expected = "not within the frames held")]
    fn a_chunk_outside_what_is_held_panics() {
        let mut ring = Retention::new(KEY, 1, vec![0.0f32; 4], 0).unwrap();
        put(&mut ring, span(0, 2));
        let _ = ring.chunk(0, span(1, 3));
    }

    #[test]
    #[should_panic(expected = "not within the room")]
    fn room_outside_the_room_panics() {
        let mut ring = Retention::new(KEY, 1, vec![0.0f32; 4], 0).unwrap();
        let _ = ring.chunk_mut(0, span(3, 5));
    }

    #[test]
    #[should_panic(expected = "channel 2 of a ring of 2 channels")]
    fn a_channel_not_held_panics() {
        let ring = Retention::new(KEY, 2, vec![0.0f32; 4], 0).unwrap();
        let _ = ring.chunk(2, span(0, 0));
    }
}
