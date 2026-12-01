//! What the capture's device holds, read once before the stream starts: the USB
//! device behind the card and, for an XVF3800, its chip state.
//!
//! The device is found through the card, never by an id search: the card's
//! sysfs `device` link resolves to its USB interface, whose parent is the USB
//! device. The caller holds the card's PCM open throughout, so the card's index
//! cannot pass to another device in between. The node's own descriptor is
//! checked against sysfs at open, and sysfs is read again after the last
//! transfer, so a board replaced during the read is recorded as changed and
//! not as read.

use std::fmt;
use std::io;
use std::path::Path;
use std::sync::atomic::AtomicBool;

use audio_input::ClockPair;
use frame_log::{DeviceState, NotAttemptedWhy, UnavailableWhy, UsbLocation};
use xvf3800_ctrl::ControlRead;
use xvf3800_ctrl::state::KIND;
use xvf3800_usb::OpenError;
use xvf3800_usb::sysfs::UsbDevice;

#[cfg(test)]
mod tests;

/// The card's USB device, if sysfs could describe it, and what was read of its
/// state. `state`'s readings are of the clock [`read_device`] was given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceReading {
    pub usb: Option<UsbLocation>,
    pub state: DeviceState,
}

/// Read the state of the device behind card `card_index`, resolving it under
/// `sys_root` (`/sys` outside tests) and opening its chip with `open`
/// ([`xvf3800_usb::open_reader`] outside tests). The read is
/// [`xvf_state::read_bounded`] with `clock`, `stop` and `interrupted`
/// ([`xvf3800_usb::ReadError::interrupted`] outside tests): no transfer begins
/// once `stop` is set or [`xvf_state::STATE_READ_BUDGET`] has passed, and a
/// read cut either way is `cut_short` with the registers it completed. Over
/// `xvf3800_usb`, whose control transfers time out after one second and whose
/// retries wait ten milliseconds, the read ends within 3.01 s of the clock
/// reading taken directly before the first transfer.
///
/// Every outcome is a reading: nothing here refuses the capture.
///
/// The readings the state records are the monotonic and wall readings of the
/// clock passed in, this host's `CLOCK_MONOTONIC` and `CLOCK_REALTIME` outside
/// tests; the budget is measured on the monotonic one.
pub fn read_device<R, O, C, I>(
    card_index: i32,
    sys_root: &Path,
    open: O,
    clock: C,
    stop: &AtomicBool,
    interrupted: I,
) -> DeviceReading
where
    R: ControlRead,
    R::Error: fmt::Display,
    O: FnOnce(&UsbDevice) -> Result<R, OpenError>,
    C: Fn() -> ClockPair,
    I: Fn(&R::Error) -> bool,
{
    let device = match resolve(card_index, sys_root) {
        Ok(Some(device)) => device,
        Ok(None) => {
            return DeviceReading {
                usb: None,
                state: DeviceState::NotAttempted {
                    why: NotAttemptedWhy::NotUsb,
                    detail: format!("card {card_index}'s device is not on USB"),
                },
            };
        }
        Err(e) => {
            return DeviceReading {
                usb: None,
                state: unavailable(
                    UnavailableWhy::Sysfs,
                    format!("describing card {card_index}'s USB device failed: {e}"),
                    None,
                    None,
                ),
            };
        }
    };
    let usb = Some(location(&device));
    let Some(known) = xvf3800_usb::known_id(device.vendor, device.product) else {
        return DeviceReading {
            usb,
            state: DeviceState::NotAttempted {
                why: NotAttemptedWhy::UnknownUsbId,
                detail: format!("{} is not a device whose state this writer reads", device),
            },
        };
    };
    let kind = Some(KIND);

    let reader = match open(&device) {
        Ok(reader) => reader,
        Err(e) => {
            let why = match e {
                OpenError::Open { .. } => UnavailableWhy::Open,
                OpenError::DeviceChanged { .. } => UnavailableWhy::DeviceChanged,
            };
            return DeviceReading {
                usb,
                state: unavailable(why, format!("{known}: {e}"), kind, None),
            };
        }
    };

    let state = xvf_state::read_bounded(reader, clock, stop, interrupted);
    let began = match &state {
        DeviceState::Read {
            begun_mono_us,
            wall_us,
            ..
        }
        | DeviceState::CutShort {
            begun_mono_us,
            wall_us,
            ..
        } => Some((*begun_mono_us, *wall_us)),
        _ => return DeviceReading { usb, state },
    };

    if let Some(change) = changed_since(&device, card_index, sys_root) {
        return DeviceReading {
            usb,
            state: unavailable(UnavailableWhy::DeviceChanged, change, kind, began),
        };
    }

    DeviceReading { usb, state }
}

/// The USB device behind the card, or `None` for a card not on USB.
fn resolve(card_index: i32, sys_root: &Path) -> io::Result<Option<UsbDevice>> {
    alsa_pcm::usb_device_dir(card_index, sys_root)?
        .map(|dir| UsbDevice::read(&dir))
        .transpose()
}

/// Why the device behind the card is no longer `before`, or `None` when it
/// still is.
fn changed_since(before: &UsbDevice, card_index: i32, sys_root: &Path) -> Option<String> {
    let after = match resolve(card_index, sys_root) {
        Ok(Some(after)) => after,
        Ok(None) => return Some(format!("card {card_index}'s device is no longer on USB")),
        Err(e) => return Some(format!("{before} is gone: {e}")),
    };
    (after.dir != before.dir || after.bus != before.bus || after.address != before.address).then(
        || {
            format!(
                "card {card_index} was {before} before the read and {after} after it ({} then {})",
                before.dir.display(),
                after.dir.display()
            )
        },
    )
}

fn location(device: &UsbDevice) -> UsbLocation {
    UsbLocation {
        port: device.port.clone(),
        bus: device.bus,
        address: device.address,
        serial: device.serial.clone(),
        bcd_device: format!("{:04x}", device.bcd_device),
    }
}

fn unavailable(
    why: UnavailableWhy,
    detail: String,
    kind: Option<&str>,
    began: Option<(u64, u64)>,
) -> DeviceState {
    DeviceState::Unavailable {
        why,
        detail,
        kind: kind.map(str::to_owned),
        begun_mono_us: began.map(|(mono, _)| mono),
        wall_us: began.map(|(_, wall)| wall),
    }
}
