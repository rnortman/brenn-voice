//! Where a turn replay starts: the checkpoints a record states, and the one
//! a replay of what survives starts from.

use std::io;

use state_series::Found;
use turn_lines::{Checkpoint, Read};

/// The `turn_checkpoint` lines of a turn record, in the record's order.
/// `lines` are the record's lines from its first present. `Err` names a
/// line that cannot be read.
///
/// **Clocks.** Each checkpoint's `at_frame` is of the capture's clock in the
/// epoch its header names; nothing is re-stamped.
pub fn checkpoints(
    lines: impl IntoIterator<Item = io::Result<String>>,
) -> Result<Vec<Checkpoint>, String> {
    let mut found = Vec::new();
    for (i, item) in lines.into_iter().enumerate() {
        let at = |e: &dyn std::fmt::Display| format!("line {} of the turn record: {e}", i + 1);
        let text = item.map_err(|e| at(&e))?;
        if let Read::Checkpoint(checkpoint) = turn_lines::read(&text).map_err(|e| at(&e))? {
            found.push(checkpoint);
        }
    }
    Ok(found)
}

/// Where a replay of a run starts: `Ok(None)` at the run's start,
/// `Ok(Some)` at that checkpoint, with the one of `files` that holds its
/// state.
///
/// `heads` are the record's checkpoints, `files` the run's checkpoint files
/// present, `run_start` whether the recording and the record both hold
/// their first files, `first_frame` the recording's first surviving index,
/// and `from_frame` the frame asked for. A checkpoint is usable where its
/// file is present with the length its line states and its `at_frame` is
/// at or after `first_frame`; none is usable where `first_frame` is `None`.
///
/// - No `from_frame`: the run's start where `run_start`; otherwise the
///   earliest usable checkpoint.
/// - `from_frame`: the latest usable checkpoint at or before it; where there
///   is none, the run's start where `run_start`.
///
/// `Err` is that there is nothing to start at, naming the recording's first
/// surviving index and the earliest usable checkpoint's frame, or that
/// there is none.
///
/// **Clocks.** `first_frame`, `from_frame` and each checkpoint's `at_frame`
/// are indices of the capture's clock in the one epoch of the recording
/// and its record; the caller answers for their being of that one clock.
/// The files' lengths are on no clock.
pub fn start_of<'f>(
    heads: &[Checkpoint],
    files: &'f [Found],
    run_start: bool,
    first_frame: Option<u64>,
    from_frame: Option<u64>,
) -> Result<Option<(Checkpoint, &'f Found)>, String> {
    let usable = heads.iter().filter_map(|c| {
        if !first_frame.is_some_and(|first| c.at_frame >= first) {
            return None;
        }
        let file = files
            .iter()
            .find(|f| f.bytes == c.state_bytes && f.name.to_string() == c.file)?;
        Some((c, file))
    });
    let earliest = usable.clone().min_by_key(|(c, _)| c.at_frame);
    let chosen = match from_frame {
        None if run_start => return Ok(None),
        None => earliest,
        Some(n) => {
            let latest = usable
                .filter(|(c, _)| c.at_frame <= n)
                .max_by_key(|(c, _)| c.at_frame);
            if latest.is_none() && run_start {
                return Ok(None);
            }
            latest
        }
    };
    if let Some((checkpoint, file)) = chosen {
        return Ok(Some((checkpoint.clone(), file)));
    }
    let first = match first_frame {
        Some(first) => format!("the recording's first surviving index is frame {first}"),
        None => "the recording states no index".to_owned(),
    };
    let checkpoint = match earliest {
        Some((c, _)) => format!("the earliest usable checkpoint is at frame {}", c.at_frame),
        None => "no checkpoint is usable".to_owned(),
    };
    let asked = match from_frame {
        Some(n) => format!(" at or before frame {n}"),
        None => String::new(),
    };
    Err(format!(
        "nothing to start a replay at{asked}: the run's start is gone, {first}, and {checkpoint}"
    ))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use brenn_stage::{ClockId, EpochId, StreamKey};
    use event_lines::Lines;
    use state_series::Name;
    use turn_lines::{Detail, Started};

    use super::*;

    fn header() -> Started {
        Started {
            record_id: "0123456789abcdef0123456789abcdef".to_owned(),
            stream_key: StreamKey(7),
            clock_id: ClockId(3),
            nominal_rate_hz: 16_000,
            epoch_id: EpochId(0x0123_4567_89ab_cdef),
            epoch_first_seen_wall_us: 1_700_000_000_000_000,
            host_boot_id: "6f1c2d3e-4a5b-4c6d-8e7f-0123456789ab".to_owned(),
            now_origin_mono_us: 0,
            turn_tag: "t".to_owned(),
            earlier_epochs: 0,
            detail: Detail::Decisions,
        }
    }

    fn name(seq: u32) -> Name {
        let mut name = Name::first("turn", 0, "0123456789abcdef0123456789abcdef").unwrap();
        for _ in 0..seq {
            name = name.next().unwrap();
        }
        name
    }

    /// Checkpoint `seq` at `at_frame`, of `100 + seq` bytes.
    fn head(seq: u32, at_frame: u64) -> Checkpoint {
        Checkpoint {
            started: header(),
            seq,
            file: name(seq).to_string(),
            at_frame,
            discontinuities: 0,
            state_bytes: 100 + u64::from(seq),
        }
    }

    /// The file of checkpoint `seq`, `bytes` long.
    fn file(seq: u32, bytes: u64) -> Found {
        Found {
            name: name(seq),
            path: PathBuf::from(name(seq).to_string()),
            bytes,
        }
    }

    /// Checkpoints at 1000, 2000 and 3000, each file present at its length.
    fn three() -> (Vec<Checkpoint>, Vec<Found>) {
        let heads = vec![head(0, 1000), head(1, 2000), head(2, 3000)];
        let files = (0..3).map(|s| file(s, 100 + u64::from(s))).collect();
        (heads, files)
    }

    /// The chosen checkpoint's frame, checked to come with its own file.
    fn at(chosen: Result<Option<(Checkpoint, &Found)>, String>) -> Option<u64> {
        chosen.unwrap().map(|(c, f)| {
            assert_eq!(f.name.to_string(), c.file);
            c.at_frame
        })
    }

    #[test]
    fn with_no_frame_asked_the_run_s_start_or_else_the_earliest_usable() {
        let (heads, files) = three();
        assert_eq!(at(start_of(&heads, &files, true, Some(0), None)), None);
        assert_eq!(
            at(start_of(&heads, &files, false, Some(500), None)),
            Some(1000)
        );
        // A checkpoint before the recording's first surviving index is not
        // usable.
        assert_eq!(
            at(start_of(&heads, &files, false, Some(1001), None)),
            Some(2000)
        );
        assert_eq!(
            at(start_of(&heads, &files, false, Some(2000), None)),
            Some(2000)
        );
    }

    #[test]
    fn a_frame_asked_gives_the_latest_usable_at_or_before_it() {
        let (heads, files) = three();
        for run_start in [false, true] {
            let chosen = |n| at(start_of(&heads, &files, run_start, Some(0), Some(n)));
            assert_eq!(chosen(2000), Some(2000));
            assert_eq!(chosen(2999), Some(2000));
            assert_eq!(chosen(u64::MAX), Some(3000));
        }
        // Before every usable checkpoint, the run's start where it is whole.
        assert_eq!(at(start_of(&heads, &files, true, Some(0), Some(999))), None);
    }

    #[test]
    fn a_checkpoint_whose_file_is_absent_or_of_another_length_is_not_usable() {
        let (heads, mut files) = three();
        files.remove(0);
        files[0].bytes += 1;
        assert_eq!(
            at(start_of(&heads, &files, false, Some(0), None)),
            Some(3000)
        );
        assert!(start_of(&heads, &files, false, Some(0), Some(2500)).is_err());
        // A file of another run's checkpoint with the same length is not this
        // one's.
        let other = vec![file(5, 100)];
        assert!(start_of(&heads[..1], &other, false, Some(0), None).is_err());
    }

    #[test]
    fn nothing_to_start_at_names_the_first_index_and_the_earliest_checkpoint() {
        let (heads, files) = three();
        assert_eq!(
            start_of(&heads, &files, false, Some(500), Some(999)),
            Err(
                "nothing to start a replay at at or before frame 999: the run's start is gone, \
                 the recording's first surviving index is frame 500, and the earliest usable \
                 checkpoint is at frame 1000"
                    .to_owned()
            )
        );
        assert_eq!(
            start_of(&heads, &files, false, Some(3001), None),
            Err(
                "nothing to start a replay at: the run's start is gone, the recording's first \
                 surviving index is frame 3001, and no checkpoint is usable"
                    .to_owned()
            )
        );
        assert_eq!(
            start_of(&heads, &files, false, None, None),
            Err(
                "nothing to start a replay at: the run's start is gone, the recording states \
                 no index, and no checkpoint is usable"
                    .to_owned()
            )
        );
        assert_eq!(
            start_of(&[], &[], false, Some(0), Some(7)),
            Err(
                "nothing to start a replay at at or before frame 7: the run's start is gone, \
                 the recording's first surviving index is frame 0, and no checkpoint is usable"
                    .to_owned()
            )
        );
    }

    #[test]
    fn a_record_s_checkpoints_are_read_in_order_and_an_unreadable_line_is_named() {
        let mut lines = Lines::new("test", Vec::new());
        turn_lines::started(&mut lines, &header()).unwrap();
        turn_lines::checkpoint(&mut lines, &head(0, 1000)).unwrap();
        turn_lines::checkpoint(&mut lines, &head(1, 2000)).unwrap();
        let text = String::from_utf8(lines.into_inner()).unwrap();
        let read = |text: &str| checkpoints(text.lines().map(|l| Ok(l.to_owned())));
        assert_eq!(read(&text), Ok(vec![head(0, 1000), head(1, 2000)]));
        assert_eq!(read(""), Ok(Vec::new()));
        let bad = format!("{text}not a line\n");
        assert!(
            read(&bad)
                .unwrap_err()
                .starts_with("line 4 of the turn record: "),
            "{bad}"
        );
        let failed = checkpoints([Err(io::Error::other("gone"))]);
        assert_eq!(failed, Err("line 1 of the turn record: gone".to_owned()));
    }
}
