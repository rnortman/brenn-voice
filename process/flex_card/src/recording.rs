//! What a process states of a capture it records: its log's header, hello
//! and description.

use alsa_pcm::{CardInfo, Opened};
use audio_input::ChannelRole;
use frame_log::capture_stream::{Granted, Recording};
use frame_log::{BuildSource, Device, DeviceControl, Timebase, WriterBuild, WriterInfo};
use xvf_device_state::DeviceReading;
use xvf3800_usb::sysfs::UsbDevice;

use crate::CardArgs;

/// The capture `args` asks for, written by the program `program`, of `card`
/// opened as `opened` on the USB device `usb` whose state was read as
/// `reading`, recorded as `args.record` asks as `record_id` (32 lowercase hex
/// digits), its frames where `timebase` puts them. The selector is `card.name`
/// verbatim; the USB id is `usb`'s, and the location and the device state are
/// the reading's; the layout is the roles by name; the device control is
/// `device_control`, performed when the session wrote a routing. `Err` is the
/// detail of a card the header cannot state.
///
/// **Clocks.** The frames are on the clock `timebase` names, `recording.clock_id` at
/// the granted rate, in its epoch; nothing here reads a clock.
#[allow(clippy::too_many_arguments)]
pub fn recording(
    args: &CardArgs,
    program: &str,
    card: &CardInfo,
    opened: &Opened,
    usb: &UsbDevice,
    reading: DeviceReading,
    device_control: DeviceControl,
    record_id: String,
    timebase: Timebase,
) -> Result<Recording, String> {
    let record = &args.record;
    let card_index =
        u32::try_from(card.index).map_err(|_| format!("card index {} is negative", card.index))?;
    let g = &opened.granted;
    Ok(Recording {
        record_id,
        pod_id: record.pod_id.clone(),
        writer: WriterInfo {
            program: program.to_owned(),
            build: WriterBuild {
                commit: record.build_commit.clone(),
                dirty: None,
                source: BuildSource::Caller,
            },
        },
        device: Device {
            selector: args.card.clone(),
            card_index,
            card_name: card.name.clone(),
            card_long_name: card.long_name.clone(),
            pcm: opened.device.clone(),
            usb_id: Some(usb.usb_id()),
            usb: reading.usb,
        },
        granted: Granted {
            rate_hz: g.rate_hz,
            channels: g.channels,
            sample_format: g.format,
            period_frames: g.period_frames,
            buffer_frames: g.buffer_frames,
        },
        layout: args.roles.iter().map(ChannelRole::to_string).collect(),
        device_control,
        device_state: Some(reading.state),
        timebase,
    })
}

/// The header's inputs as the tests of this crate state them.
#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::RecordArgs;
    use alsa_pcm::StreamGranted;
    use audio_input::SampleFormat;
    use frame_log::{DeviceState, Epoch, UnavailableWhy, UsbLocation};
    use std::path::PathBuf;

    pub(crate) const ID: &str = "0123456789abcdef0123456789abcdef";
    const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
    fn record() -> RecordArgs {
        RecordArgs {
            dir: "/scratch/rec".to_owned(),
            limits: frame_log::capture_stream::Limits::new(1 << 20, 1 << 21).unwrap(),
            pod_id: "flex-bench".to_owned(),
            build_commit: COMMIT.to_owned(),
            stream_key: 7,
            clock_id: 3,
        }
    }

    const BOOT: &str = "6f0c1d2e-3f40-4162-8384-95a6b7c8d9e0";

    pub(crate) fn timebase() -> Timebase {
        Timebase {
            stream_key: 7,
            clock_id: 3,
            epoch: Epoch::new(0x0123_4567_89ab_cdef, 1_794_000_000_000_000),
            host_boot_id: BOOT.to_owned(),
        }
    }

    pub(crate) fn args() -> CardArgs {
        CardArgs {
            card: "Flex".to_owned(),
            rate_hz: 16_000,
            format: SampleFormat::S32Le,
            roles: vec![
                ChannelRole::PlaybackReference,
                ChannelRole::Beam { index: 1 },
                ChannelRole::Microphone { index: 0 },
            ],
            playback_mixer: None,
            record: record(),
        }
    }

    pub(crate) fn card(index: i32) -> CardInfo {
        CardInfo {
            index,
            name: "L16K6Ch".to_owned(),
            long_name: "Seeed Studio reSpeaker Flex XVF3800 L16K6Ch at usb-x".to_owned(),
        }
    }

    fn opened() -> Opened {
        Opened {
            card: Some(card(2)),
            device: "hw:2,0".to_owned(),
            granted: StreamGranted {
                rate_hz: 16_000,
                channels: 3,
                format: SampleFormat::S32Le,
                period_frames: 320,
                buffer_frames: 5_120,
            },
        }
    }

    pub(crate) fn usb(serial: Option<&str>) -> UsbDevice {
        UsbDevice {
            dir: PathBuf::from("/sys/bus/usb/devices/3-2.2"),
            port: "3-2.2".to_owned(),
            bus: 3,
            address: 17,
            vendor: 0x2886,
            product: 0x0022,
            bcd_device: 0x0203,
            serial: serial.map(str::to_owned),
        }
    }

    pub(crate) fn location() -> UsbLocation {
        UsbLocation {
            port: "3-2.2".to_owned(),
            bus: 3,
            address: 17,
            serial: Some("S1".to_owned()),
            bcd_device: "0203".to_owned(),
        }
    }

    fn state() -> DeviceState {
        DeviceState::Unavailable {
            why: UnavailableWhy::Transfer,
            detail: "reading version failed: scripted".to_owned(),
            kind: Some("xvf3800".to_owned()),
            begun_mono_us: Some(10),
            wall_us: Some(11),
        }
    }

    pub(crate) fn reading(usb: Option<UsbLocation>) -> DeviceReading {
        DeviceReading {
            usb,
            state: state(),
        }
    }

    fn of(performed: bool) -> Recording {
        recording(
            &args(),
            "flex_capture",
            &card(2),
            &opened(),
            &usb(Some("S1")),
            reading(Some(location())),
            DeviceControl { performed },
            ID.to_owned(),
            timebase(),
        )
        .unwrap()
    }

    #[test]
    fn the_header_states_the_process_s_inputs() {
        let r = of(false);
        assert_eq!(r.record_id, ID);
        assert_eq!(r.pod_id, "flex-bench");
        assert_eq!(
            r.writer,
            WriterInfo {
                program: "flex_capture".to_owned(),
                build: WriterBuild {
                    commit: COMMIT.to_owned(),
                    dirty: None,
                    source: BuildSource::Caller,
                },
            }
        );
        assert_eq!(
            r.device,
            Device {
                selector: "Flex".to_owned(),
                card_index: 2,
                card_name: "L16K6Ch".to_owned(),
                card_long_name: "Seeed Studio reSpeaker Flex XVF3800 L16K6Ch at usb-x".to_owned(),
                pcm: "hw:2,0".to_owned(),
                usb_id: Some("2886:0022".to_owned()),
                usb: Some(location()),
            }
        );
        assert_eq!(
            r.granted,
            Granted {
                rate_hz: 16_000,
                channels: 3,
                sample_format: SampleFormat::S32Le,
                period_frames: 320,
                buffer_frames: 5_120,
            }
        );
        assert_eq!(r.layout, ["reference", "beam1", "mic0"]);
        assert_eq!(r.device_control, DeviceControl { performed: false });
        assert_eq!(r.device_state, Some(state()));
        assert_eq!(r.timebase, timebase());
    }

    #[test]
    fn performed_is_what_the_caller_hands() {
        assert!(of(true).device_control.performed);
        assert!(!of(false).device_control.performed);
    }

    // This replaces the ported `a_device_with_no_serial_states_none`, which
    // held the conversion of a USB device with no serial. That conversion is
    // the device-state reader's, and `//io/xvf_device_state`'s
    // `a_usb_card_of_another_id_is_not_attempted_and_keeps_its_location`
    // holds it, asserting a serial of `None`.
    #[test]
    fn a_reading_with_no_location_states_no_usb_and_keeps_the_usb_id() {
        let r = recording(
            &args(),
            "flex_capture",
            &card(2),
            &opened(),
            &usb(None),
            reading(None),
            DeviceControl { performed: false },
            ID.to_owned(),
            timebase(),
        )
        .unwrap();
        assert_eq!(r.device.usb, None);
        assert_eq!(r.device.usb_id.as_deref(), Some("2886:0022"));
        assert_eq!(r.device_state, Some(state()));
    }

    #[test]
    fn a_negative_card_index_is_refused() {
        let err = recording(
            &args(),
            "flex_capture",
            &card(-1),
            &opened(),
            &usb(None),
            reading(None),
            DeviceControl { performed: false },
            ID.to_owned(),
            timebase(),
        )
        .unwrap_err();
        assert_eq!(err, "card index -1 is negative");
    }
}
