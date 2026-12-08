//! The wake hints saved to bytes and restored from them, by the rules of
//! `brenn_stage::saved`.

use brenn_stage::saved;

use crate::{Entry, WakeHints};

/// [`WakeHints`]' mark in saved bytes.
const HINTS_MARK: u32 = u32::from_le_bytes(*b"wkh1");

impl WakeHints {
    /// Appends the state to `put`: the count of words, then for each word by
    /// position its entry where it has one, as its stream, epoch, first and
    /// last claim and whether it is contested.
    ///
    /// **Clocks:** each entry names its own stream and epoch; its first and
    /// last are indices of that stream's clock in that epoch.
    pub fn save(&self, put: &mut saved::Put<'_>) {
        put.mark(HINTS_MARK);
        put.usize(self.entries.len());
        for entry in &self.entries {
            put.option(*entry, |put, entry| {
                put.stream(entry.stream);
                put.epoch(entry.epoch);
                put.u64(entry.first);
                put.u64(entry.last);
                put.bool(entry.contested);
            });
        }
    }

    /// Restores a state [`WakeHints::save`] saved, in place of the entries
    /// held. Refuses, changing nothing, another mark, another count of words
    /// than the state was built with, an entry whose first claim is after its
    /// last, a presence or flag byte that is neither value, and bytes that
    /// end early. The caller answers for the words being the same, in the same
    /// order, and the figures the same.
    ///
    /// **Clocks:** an entry of any stream and epoch is taken as it is.
    pub fn restore(&mut self, take: &mut saved::Take<'_>) -> Result<(), saved::Refused> {
        let mut ahead = take.clone();
        ahead.mark(HINTS_MARK)?;
        if ahead.usize("word count")? != self.entries.len() {
            return Err(saved::Refused::Value { what: "word count" });
        }
        let mut entries = vec![None; self.entries.len()];
        for slot in &mut entries {
            *slot = ahead.option("entry's presence", |take| {
                let entry = Entry {
                    stream: take.stream()?,
                    epoch: take.epoch()?,
                    first: take.u64()?,
                    last: take.u64()?,
                    contested: take.bool("entry's contested flag")?,
                };
                match entry.first <= entry.last {
                    true => Ok(entry),
                    false => Err(saved::Refused::Value {
                        what: "entry's span",
                    }),
                }
            })?;
        }
        self.entries = entries;
        *take = ahead;
        Ok(())
    }
}
