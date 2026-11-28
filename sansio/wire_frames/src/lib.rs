//! The frames a recording holds and their encoding: the frames of a device–host
//! connection, their length-prefixed postcard codec, and the version constants that
//! say which of them a reader accepts (`wire`); and the wide frame a frame log holds,
//! every connection frame with audio of any length plus the capture extension, with
//! its codec (`wide`).

pub mod wide;
pub mod wire;
