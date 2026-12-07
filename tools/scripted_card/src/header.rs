//! The recording's header the card's glue states for a scripted stream, and
//! the device states it carries.

use std::path::PathBuf;

use alsa_pcm::{CardInfo, Opened};
use audio_input::ChannelRole;
use flex_card::{CardArgs, RecordArgs};
use frame_log::capture_stream::Recording;
use frame_log::{
    CutShortWhy, DeviceControl, DeviceState, Epoch, RegisterEntry, RegisterReading,
    RegisterRefusal, Timebase, UsbLocation,
};
use xvf_device_state::DeviceReading;
use xvf3800_usb::sysfs::UsbDevice;

use crate::dest::{MEM_DIR, unreached};
use crate::stream::{BOOT_ID, CLOCK_ID, COMMIT, EPOCH_ID, POD_ID, RECORD_ID, STREAM_KEY};

/// The program a scripted recording's header names as its writer.
pub const PROGRAM: &str = "scripted";

/// The recording the card's glue states for the stream `opened` of `roles`,
/// as for a card named `scripted` on a USB device at port `1-1` whose state
/// was read as [`flex_reading`].
pub fn recording_for(opened: &Opened, roles: &[ChannelRole]) -> Recording {
    recording_read_as(opened, roles, flex_reading())
}

/// The location of the scripted card's USB device, at port `1-1`.
pub fn flex_location() -> UsbLocation {
    UsbLocation {
        port: "1-1".to_owned(),
        bus: 1,
        address: 2,
        serial: None,
        bcd_device: "0203".to_owned(),
    }
}

/// The scripted card's device at [`flex_location`], its state read as
/// [`read_state`].
pub fn flex_reading() -> DeviceReading {
    DeviceReading {
        usb: Some(flex_location()),
        state: read_state(),
    }
}

/// A `read` state with one register read and one refused of each kind.
pub fn read_state() -> DeviceState {
    let entry = |resid, cmd, reading| RegisterEntry {
        resid,
        cmd,
        reading,
    };
    DeviceState::Read {
        kind: "xvf3800".to_owned(),
        begun_mono_us: 10,
        ended_mono_us: 50,
        wall_us: 1_794_000_000_000_010,
        registers: [
            (
                "version",
                entry(
                    48,
                    0,
                    RegisterReading::Read {
                        bytes: "020102".to_owned(),
                        value: serde_json::json!([2, 1, 2]),
                    },
                ),
            ),
            (
                "bld_repo_hash",
                entry(
                    48,
                    3,
                    RegisterReading::Refused {
                        refused: RegisterRefusal::Status {
                            status: 3,
                            attempts: 1,
                        },
                    },
                ),
            ),
            (
                "aec_asroutgain",
                entry(
                    33,
                    36,
                    RegisterReading::Refused {
                        refused: RegisterRefusal::Declined,
                    },
                ),
            ),
        ]
        .into_iter()
        .map(|(name, e)| (name.to_owned(), e))
        .collect(),
    }
}

/// A `cut_short` state for `why`, holding `read_state()`'s registers.
pub fn cut_short_state(why: CutShortWhy) -> DeviceState {
    let DeviceState::Read { registers, .. } = read_state() else {
        unreachable!("read_state is read");
    };
    DeviceState::CutShort {
        why,
        at: "audio_mgr_op_l".to_owned(),
        detail: "scripted".to_owned(),
        kind: "xvf3800".to_owned(),
        begun_mono_us: 10,
        ended_mono_us: 2_000_020,
        wall_us: 1_794_000_000_000_010,
        registers,
    }
}

/// [`recording_for`], with the device's state read as `reading`.
pub fn recording_read_as(
    opened: &Opened,
    roles: &[ChannelRole],
    reading: DeviceReading,
) -> Recording {
    let g = &opened.granted;
    let args = CardArgs {
        card: "scripted".to_owned(),
        rate_hz: g.rate_hz,
        format: g.format,
        roles: roles.to_vec(),
        playback_mixer: None,
        record: RecordArgs {
            dir: MEM_DIR.to_owned(),
            limits: unreached(),
            pod_id: POD_ID.to_owned(),
            build_commit: COMMIT.to_owned(),
            stream_key: STREAM_KEY,
            clock_id: CLOCK_ID,
        },
    };
    let card = CardInfo {
        index: 0,
        name: "scripted".to_owned(),
        long_name: "scripted at usb-1-1".to_owned(),
    };
    let usb = UsbDevice {
        dir: PathBuf::from("/sys/bus/usb/devices/1-1"),
        port: "1-1".to_owned(),
        bus: 1,
        address: 2,
        vendor: 0x2886,
        product: 0x0022,
        bcd_device: 0x0203,
        serial: None,
    };
    flex_card::recording(
        &args,
        PROGRAM,
        &card,
        opened,
        &usb,
        reading,
        DeviceControl { performed: false },
        RECORD_ID.to_owned(),
        Timebase {
            stream_key: STREAM_KEY,
            clock_id: CLOCK_ID,
            epoch: Epoch::new(EPOCH_ID, 1_794_000_000_000_000),
            host_boot_id: BOOT_ID.to_owned(),
        },
    )
    .expect("the scripted card's header is one the format states")
}
