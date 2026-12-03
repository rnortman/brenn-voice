//! Nothing beside the capture or behind it, for a run of `flex_card`'s loop
//! that has neither.

use std::io::Write;

use block_relay::{Consumer, Handed};
use event_lines::Lines;
use flex_card::{Announce, Beside, Front, Halt};

/// No value: a `None` of it is a run with nothing beside the capture or
/// nothing behind it.
pub enum Nothing {}

impl Beside for Nothing {
    fn step<W: Write>(&mut self, _: u64, _: &mut Lines<W>) -> Result<(), Halt> {
        match *self {}
    }

    fn stop<W: Write>(&mut self, _: u64, _: &mut Lines<W>) -> Result<(), Halt> {
        match *self {}
    }
}

impl Consumer for Nothing {
    type Error = String;

    fn handed(&mut self, _: Handed<'_>) -> Result<(), String> {
        match *self {}
    }

    fn spent(&mut self, _: u64, _: u64) {
        match *self {}
    }

    fn finish(&mut self) -> Result<(), String> {
        match *self {}
    }
}

impl Announce for Nothing {
    fn started<W: Write>(&self, _: usize, _: &mut Lines<W>) {
        match *self {}
    }
}

/// A capture with nothing beside it.
pub fn no_play() -> Option<&'static mut Nothing> {
    None
}

/// A capture with nothing behind it.
pub fn no_front() -> Option<Front<Nothing, Nothing>> {
    None
}
