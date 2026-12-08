//! Writing the output routing of an XVF3800 from a Linux host with no USB
//! library, on the two images whose routing this library writes:
//!
//! - the reSpeaker Flex on Seeed's six-channel USB audio image, `2886:0022`,
//!   taken on its id;
//! - Pollen's Reachy Mini on its six-channel USB audio image, `38fb:1001` with
//!   [`REACHY_SIX_CHANNELS`] capture channels. Pollen's two-channel images share
//!   the id, so the capture's channel count is what tells them apart.
//!
//! The functions that check the image take `capture_channels`: the channel count
//! granted to a capture of the card's own `hw:` device, as
//! [`alsa_pcm::Capture::open_card`] opens it. A USB audio stream's `hw:` device
//! grants only the channels its interface offers, and `open_card` refuses any
//! grant but the one it demanded, so that count is the count the image's
//! capture stream offers. A count taken from a plug device or from settings
//! makes the check meaningless. The count is handed in, not read here, because
//! the caller holds the capture open and an `hw:` device opens once.
//!
//! - [`chip_device`]: the USB device behind a sound card, refused unless it is
//!   one of those images.
//! - [`ChipWriter`]: a [`ControlTransport`] that reads through
//!   [`xvf3800_usb::ChipReader`] and writes through a usbfs node of its own. It
//!   sends one write only: twelve bytes to `AUDIO_MGR_OP_ALL`.
//!
//! Every write here is volatile: nothing sends `SAVE_CONFIGURATION`,
//! `CLEAR_CONFIGURATION` or `REBOOT`, so a power cycle returns the board to its
//! stored routing.
//!
//! TODO(xvf-reboot-effect-on-routing-unmeasured): whether a `REBOOT` discards
//! the routing write is not measured; the write takes effect without one.

use std::fmt;
use std::io;
use std::path::Path;

use xvf_routing::is_op_all_write;
use xvf3800_ctrl::{
    AUDIO_MGR_OP_ALL_LABEL, AUDIO_MGR_OP_ALL_READ_LEN, ControlRead, ControlTransport, STATUS_DONE,
};
use xvf3800_usb::framing::{CONTROL_TIMEOUT, write_setup};
use xvf3800_usb::sysfs::UsbDevice;
use xvf3800_usb::usbfs::{Node, is_stall};
use xvf3800_usb::{ChipReader, FLEX_IMAGE, REACHY_MINI, ReadError, open_node, open_reader};

/// The capture channels by which Pollen's six-channel Reachy Mini image is told
/// from its two-channel images, which share its id.
pub const REACHY_SIX_CHANNELS: u32 = 6;

/// The USB device behind `card`, read from the sysfs tree at `sys_root`
/// ([`alsa_pcm::SYS`] outside tests), whose capture of the card's own `hw:`
/// device was granted `capture_channels`.
///
/// A card not on USB, a sysfs directory that does not read and a device that
/// [`require_routed_image`] refuses are all refusals.
pub fn chip_device(
    card: &alsa_pcm::CardInfo,
    capture_channels: u32,
    sys_root: &Path,
) -> Result<UsbDevice, String> {
    let dir = alsa_pcm::usb_device_dir(card.index, sys_root)
        .map_err(|e| format!("{card}: sysfs: {e}"))?
        .ok_or_else(|| format!("{card} is not on USB"))?;
    let device = UsbDevice::read(&dir).map_err(|e| format!("{card}: sysfs: {e}"))?;
    require_routed_image(&device, capture_channels)?;
    Ok(device)
}

/// Refuse a device that is not an image whose routing this library writes:
/// [`FLEX_IMAGE`] whatever `capture_channels`, or [`REACHY_MINI`] with
/// [`REACHY_SIX_CHANNELS`]. `capture_channels` is the count granted to a
/// capture of the card's own `hw:` device.
pub fn require_routed_image(device: &UsbDevice, capture_channels: u32) -> Result<(), String> {
    if FLEX_IMAGE.matches(device.vendor, device.product) {
        return Ok(());
    }
    if REACHY_MINI.matches(device.vendor, device.product) {
        if capture_channels == REACHY_SIX_CHANNELS {
            return Ok(());
        }
        return Err(format!(
            "{device} captures {capture_channels} channels; of {REACHY_MINI}, only Pollen's \
             {REACHY_SIX_CHANNELS}-channel image is routed, because its two-channel images share \
             the id; nothing is written to it"
        ));
    }
    Err(format!(
        "{device} is neither the reSpeaker Flex six-channel USB audio image ({FLEX_IMAGE}) nor \
         Pollen's Reachy Mini six-channel image ({REACHY_MINI} with {REACHY_SIX_CHANNELS} capture \
         channels); nothing is written to it"
    ))
}

/// Why [`open_writer`] produced no writer.
#[derive(Debug)]
pub enum OpenError {
    /// The device is not an image whose routing this library writes.
    NotTheImage(String),
    /// The device's usbfs node would not open, or names another device, for
    /// the reader or for the writer's own node.
    Open(xvf3800_usb::OpenError),
}

impl fmt::Display for OpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotTheImage(why) => f.write_str(why),
            Self::Open(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for OpenError {}

/// Open `device`'s usbfs node under `dev_bus_usb`
/// ([`xvf3800_usb::DEV_BUS_USB`] outside tests) as a [`ChipWriter`].
///
/// The device must pass [`require_routed_image`] with `capture_channels`, the
/// count granted to a capture of the card's own `hw:` device. The reader is
/// opened as [`open_reader`] opens it, and the writer's own node as
/// [`open_node`] opens it, each refused unless the ids in the device descriptor
/// it returns are the device's.
pub fn open_writer(
    device: &UsbDevice,
    capture_channels: u32,
    dev_bus_usb: &Path,
) -> Result<ChipWriter, OpenError> {
    require_routed_image(device, capture_channels).map_err(OpenError::NotTheImage)?;
    let reader = open_reader(device, dev_bus_usb).map_err(OpenError::Open)?;
    let node = open_node(device, dev_bus_usb).map_err(OpenError::Open)?;
    Ok(ChipWriter { reader, node })
}

/// A failed transfer of [`ChipWriter`].
#[derive(Debug)]
pub enum ChipError {
    /// A read failed, as the reader reports it.
    Read(ReadError),
    /// A write this transport does not send; nothing was sent.
    NotAllowed { resid: u8, cmd: u8, len: usize },
    /// The device stalled the write (`EPIPE`): it declined the request.
    Declined(io::Error),
    /// The write's ioctl failed for any other reason.
    Transfer(io::Error),
    /// The write moved fewer bytes than its payload.
    Short { expected: usize, got: usize },
}

impl fmt::Display for ChipError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read(e) => write!(f, "{e}"),
            Self::NotAllowed { resid, cmd, len } => write!(
                f,
                "a write of {len} bytes to resid {resid} cmd {cmd} is not one this transport \
                 sends; only {AUDIO_MGR_OP_ALL_READ_LEN} bytes to {AUDIO_MGR_OP_ALL_LABEL}"
            ),
            Self::Declined(e) => write!(f, "the device stalled the write: {e}"),
            Self::Transfer(e) => write!(f, "{e}"),
            Self::Short { expected, got } => write!(f, "write moved {got} of {expected} bytes"),
        }
    }
}

impl std::error::Error for ChipError {}

impl ChipError {
    /// Classify a failed write ioctl: `EPIPE` is a stall, anything else a
    /// transfer that did not complete.
    fn from_ioctl(e: io::Error) -> Self {
        if is_stall(&e) {
            Self::Declined(e)
        } else {
            Self::Transfer(e)
        }
    }
}

/// What a write ioctl's outcome means for a payload of `len` bytes:
/// [`STATUS_DONE`] when the whole payload was sent, a short transfer when part
/// of it was, and the classified error when the ioctl failed.
fn written(sent: io::Result<usize>, len: usize) -> Result<u8, ChipError> {
    let sent = sent.map_err(ChipError::from_ioctl)?;
    if sent != len {
        return Err(ChipError::Short {
            expected: len,
            got: sent,
        });
    }
    Ok(STATUS_DONE)
}

/// The XVF3800 control transport that can write, over one usbfs node of a
/// device that [`require_routed_image`] accepts.
#[derive(Debug)]
pub struct ChipWriter {
    reader: ChipReader,
    node: Node,
}

impl ChipWriter {
    /// The node this writer transfers on.
    pub fn node_path(&self) -> &Path {
        self.reader.node_path()
    }
}

impl ControlTransport for ChipWriter {
    type Error = ChipError;

    fn control_read_once(
        &mut self,
        resid: u8,
        cmd: u8,
        payload: &mut [u8],
        attempt: u32,
    ) -> Result<u8, Self::Error> {
        ControlRead::control_read_once(&mut self.reader, resid, cmd, payload, attempt)
            .map_err(ChipError::Read)
    }

    /// Send one write. Refuses, before anything is sent, every write other than
    /// [`AUDIO_MGR_OP_ALL_READ_LEN`] bytes to `AUDIO_MGR_OP_ALL`.
    ///
    /// Returns [`STATUS_DONE`] when the kernel reports the whole payload sent:
    /// that is this transport's claim that the bytes reached the chip, not a
    /// status the chip sent, since the chip returns none for a write. Only a
    /// read-back says whether the chip took them.
    fn control_write_once(
        &mut self,
        resid: u8,
        cmd: u8,
        payload: &[u8],
        _attempt: u32,
    ) -> Result<u8, Self::Error> {
        if !is_op_all_write(resid, cmd, payload.len()) {
            return Err(ChipError::NotAllowed {
                resid,
                cmd,
                len: payload.len(),
            });
        }
        let setup = write_setup(resid, cmd, payload.len());
        written(
            self.node.control_out(&setup, payload, CONTROL_TIMEOUT),
            payload.len(),
        )
    }

    fn delay_ms(&mut self, ms: u32) {
        ControlRead::delay_ms(&mut self.reader, ms);
    }

    fn refused(err: &Self::Error) -> bool {
        match err {
            ChipError::Read(e) => <ChipReader as ControlRead>::refused(e),
            ChipError::Declined(_) => true,
            ChipError::NotAllowed { .. } | ChipError::Transfer(_) | ChipError::Short { .. } => {
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use xvf3800_ctrl::{
        APPLICATION_SERVICER_RESID, AUDIO_MGR_OP_ALL_CMD, AUDIO_MGR_OP_R_CMD, AUDIO_MGR_RESID,
        REBOOT_CMD, REBOOT_WRITE_LEN,
    };

    fn device_dir(root: &Path, vendor: &str, product: &str) -> PathBuf {
        let dir = root.join("3-2.2");
        std::fs::create_dir_all(&dir).expect("device dir");
        write_attributes(&dir, vendor, product);
        dir
    }

    fn write_attributes(dir: &Path, vendor: &str, product: &str) {
        for (name, value) in [
            ("busnum", "3"),
            ("devnum", "28"),
            ("idVendor", vendor),
            ("idProduct", product),
            ("bcdDevice", "0100"),
        ] {
            std::fs::write(dir.join(name), format!("{value}\n")).expect("attribute");
        }
    }

    fn node_file(dev: &Path, vendor: u16, product: u16) {
        let mut d = [0u8; 18];
        d[0] = 18;
        d[1] = 1;
        d[8..10].copy_from_slice(&vendor.to_le_bytes());
        d[10..12].copy_from_slice(&product.to_le_bytes());
        std::fs::create_dir_all(dev.join("003")).expect("bus dir");
        std::fs::write(dev.join("003/028"), d).expect("node");
    }

    fn flex(sys: &Path) -> UsbDevice {
        UsbDevice::read(&device_dir(sys, "2886", "0022")).expect("device")
    }

    /// What [`require_routed_image`], [`chip_device`] behind a sysfs card
    /// fixture and [`open_writer`] on a regular-file node each make of
    /// `vendor:product` at `channels` capture channels.
    fn all_three(
        vendor: &str,
        product: &str,
        channels: u32,
    ) -> (
        Result<(), String>,
        Result<UsbDevice, String>,
        Result<ChipWriter, OpenError>,
    ) {
        let sys = tempfile::tempdir().expect("sys");
        let dev = tempfile::tempdir().expect("dev");
        let device = UsbDevice::read(&device_dir(sys.path(), vendor, product)).expect("device");
        let required = require_routed_image(&device, channels);
        let card_sys = tempfile::tempdir().expect("card sys");
        usb_card(card_sys.path(), 2, vendor, product);
        let found = chip_device(&card(2), channels, card_sys.path());
        let v = u16::from_str_radix(vendor, 16).expect("vendor");
        let p = u16::from_str_radix(product, 16).expect("product");
        node_file(dev.path(), v, p);
        let opened = open_writer(&device, channels, dev.path());
        (required, found, opened)
    }

    #[test]
    fn the_reachy_mini_with_six_capture_channels_is_routed() {
        let (required, found, opened) = all_three("38fb", "1001", REACHY_SIX_CHANNELS);
        assert_eq!(required, Ok(()));
        let device = found.expect("the Reachy Mini");
        assert_eq!(
            (device.vendor, device.product),
            (REACHY_MINI.vendor, REACHY_MINI.product)
        );
        opened.expect("writer");
    }

    #[test]
    fn the_reachy_mini_with_other_than_six_capture_channels_is_refused() {
        for channels in [2, 4, 8] {
            let (required, found, opened) = all_three("38fb", "1001", channels);
            for why in [
                required.expect_err("not six channels"),
                found.expect_err("not six channels"),
            ] {
                assert!(why.contains("38fb:1001"), "{why}");
                assert!(
                    why.contains(&format!("captures {channels} channels")),
                    "{why}"
                );
                assert!(why.contains("only Pollen's 6-channel image"), "{why}");
                assert!(why.ends_with("nothing is written to it"), "{why}");
            }
            let err = opened.expect_err("not six channels");
            assert!(matches!(err, OpenError::NotTheImage(_)), "{err:?}");
        }
    }

    #[test]
    fn a_device_of_neither_image_is_refused() {
        for (vendor, product) in [("2886", "001a"), ("2886", "0023")] {
            let (required, found, opened) = all_three(vendor, product, 6);
            let err = opened.expect_err("neither image");
            assert!(matches!(err, OpenError::NotTheImage(_)), "{err:?}");
            for why in [
                required.expect_err("neither image"),
                found.expect_err("neither image"),
                err.to_string(),
            ] {
                assert!(why.contains(&format!("{vendor}:{product}")), "{why}");
                assert!(why.contains("2886:0022"), "{why}");
                assert!(why.contains("38fb:1001 with 6 capture channels"), "{why}");
                assert!(why.ends_with("nothing is written to it"), "{why}");
            }
        }
    }

    #[test]
    fn the_flex_image_is_routed_whatever_the_capture_channels() {
        for channels in [2, 6] {
            let (required, found, opened) = all_three("2886", "0022", channels);
            assert_eq!(required, Ok(()), "{channels} channels");
            let device = found.expect("the Flex");
            assert_eq!(
                (device.vendor, device.product),
                (FLEX_IMAGE.vendor, FLEX_IMAGE.product)
            );
            opened.expect("writer");
        }
    }

    #[test]
    fn a_node_whose_descriptor_names_another_device_is_refused() {
        let sys = tempfile::tempdir().expect("sys");
        let dev = tempfile::tempdir().expect("dev");
        node_file(dev.path(), 0x046d, 0xc52b);
        let err = open_writer(&flex(sys.path()), 6, dev.path()).expect_err("another device");
        assert!(
            err.to_string()
                .contains("is 046d:c52b, but sysfs named 2886:0022"),
            "{err}"
        );
    }

    fn writer_on_a_regular_file(dev: &Path, sys: &Path) -> ChipWriter {
        node_file(dev, 0x2886, 0x0022);
        open_writer(&flex(sys), 6, dev).expect("writer")
    }

    #[test]
    fn every_write_but_op_all_is_refused_before_any_ioctl() {
        let sys = tempfile::tempdir().expect("sys");
        let dev = tempfile::tempdir().expect("dev");
        let mut writer = writer_on_a_regular_file(dev.path(), sys.path());
        // SAVE_CONFIGURATION and CLEAR_CONFIGURATION, as the vendor's host tool
        // numbers them on the application servicer.
        let refused: [(u8, u8, usize); 6] = [
            (APPLICATION_SERVICER_RESID, 9, 1),
            (APPLICATION_SERVICER_RESID, 10, 1),
            (APPLICATION_SERVICER_RESID, REBOOT_CMD, REBOOT_WRITE_LEN),
            (AUDIO_MGR_RESID, AUDIO_MGR_OP_R_CMD, 2),
            (AUDIO_MGR_RESID, AUDIO_MGR_OP_ALL_CMD, 11),
            (APPLICATION_SERVICER_RESID, AUDIO_MGR_OP_ALL_CMD, 12),
        ];
        for (resid, cmd, len) in refused {
            let payload = vec![0u8; len];
            let err = writer
                .control_write_once(resid, cmd, &payload, 1)
                .expect_err("not allowed");
            // A file that is no USB node fails an ioctl with ENOTTY, so a
            // refusal that reached the ioctl would read as a failed transfer.
            assert!(
                matches!(err, ChipError::NotAllowed { .. }),
                "{resid}/{cmd}/{len}: {err:?}"
            );
            assert!(!<ChipWriter as ControlTransport>::refused(&err));
        }
        let err = writer
            .control_write_once(AUDIO_MGR_RESID, AUDIO_MGR_OP_ALL_CMD, &[0; 12], 1)
            .expect_err("a regular file takes no ioctl");
        match err {
            ChipError::Transfer(e) => assert_eq!(e.raw_os_error(), Some(libc::ENOTTY)),
            other => panic!("expected Transfer, got {other:?}"),
        }
    }

    #[test]
    fn a_stalled_write_is_a_refusal_and_any_other_error_a_failed_transfer() {
        let stalled = ChipError::from_ioctl(io::Error::from_raw_os_error(libc::EPIPE));
        assert!(matches!(stalled, ChipError::Declined(_)), "{stalled:?}");
        assert!(<ChipWriter as ControlTransport>::refused(&stalled));
        for errno in [libc::ETIMEDOUT, libc::ENODEV, libc::EACCES, libc::EPROTO] {
            let e = ChipError::from_ioctl(io::Error::from_raw_os_error(errno));
            assert!(matches!(e, ChipError::Transfer(_)), "{e:?}");
            assert!(!<ChipWriter as ControlTransport>::refused(&e));
        }
        assert!(!<ChipWriter as ControlTransport>::refused(
            &ChipError::Short {
                expected: 12,
                got: 8
            }
        ));
        let read_stall = ChipError::Read(ReadError::from_ioctl(io::Error::from_raw_os_error(
            libc::EPIPE,
        )));
        assert!(<ChipWriter as ControlTransport>::refused(&read_stall));
    }

    #[test]
    fn a_write_is_done_only_when_the_whole_payload_is_sent() {
        let len = AUDIO_MGR_OP_ALL_READ_LEN;
        assert!(matches!(written(Ok(len), len), Ok(STATUS_DONE)));
        let short = written(Ok(len - 4), len);
        assert!(
            matches!(
                short,
                Err(ChipError::Short {
                    expected: 12,
                    got: 8
                })
            ),
            "{short:?}"
        );
        assert_eq!(
            short.expect_err("short").to_string(),
            "write moved 8 of 12 bytes"
        );
        let stalled = written(Err(io::Error::from_raw_os_error(libc::EPIPE)), len);
        assert!(
            matches!(stalled, Err(ChipError::Declined(_))),
            "{stalled:?}"
        );
        let timed_out = written(Err(io::Error::from_raw_os_error(libc::ETIMEDOUT)), len);
        assert!(
            matches!(timed_out, Err(ChipError::Transfer(_))),
            "{timed_out:?}"
        );
    }

    fn card(index: i32) -> alsa_pcm::CardInfo {
        alsa_pcm::CardInfo {
            index,
            name: "L16K6Ch".into(),
            long_name: "Seeed Studio L16K6Ch".into(),
        }
    }

    /// A sound card at `index` whose device link points at `interface`, a
    /// directory under the sysfs root `sys`.
    fn sound_card(sys: &Path, index: i32, interface: &Path) {
        std::fs::create_dir_all(interface).expect("interface");
        let dir = sys.join("class/sound").join(format!("card{index}"));
        std::fs::create_dir_all(&dir).expect("card dir");
        std::os::unix::fs::symlink(interface, dir.join("device")).expect("device link");
    }

    /// A USB device with the given id whose first interface is the device of
    /// sound card `index`.
    fn usb_card(sys: &Path, index: i32, vendor: &str, product: &str) -> PathBuf {
        let usb = sys.join("devices/usb3/3-2/3-2.2");
        std::fs::create_dir_all(&usb).expect("usb device");
        write_attributes(&usb, vendor, product);
        sound_card(sys, index, &usb.join("3-2.2:1.0"));
        usb
    }

    #[test]
    fn the_flex_behind_a_card_is_found() {
        let sys = tempfile::tempdir().expect("sys");
        let usb = usb_card(sys.path(), 2, "2886", "0022");
        let device = chip_device(&card(2), 6, sys.path()).expect("the Flex");
        assert_eq!(device.dir, std::fs::canonicalize(&usb).expect("canonical"));
        assert_eq!(
            (device.vendor, device.product),
            (FLEX_IMAGE.vendor, FLEX_IMAGE.product)
        );
        assert_eq!((device.bus, device.address), (3, 28));
    }

    #[test]
    fn a_card_not_on_usb_is_refused() {
        let sys = tempfile::tempdir().expect("sys");
        sound_card(sys.path(), 2, &sys.path().join("devices/platform/hda"));
        let why = chip_device(&card(2), 6, sys.path()).expect_err("not on USB");
        assert_eq!(why, "card 2 [L16K6Ch] Seeed Studio L16K6Ch is not on USB");

        let missing = chip_device(&card(5), 6, sys.path()).expect_err("no link");
        assert!(
            missing.starts_with("card 5 [L16K6Ch] Seeed Studio L16K6Ch: sysfs: "),
            "{missing}"
        );
        assert!(missing.contains("card5/device"), "{missing}");
    }

    #[test]
    fn a_usb_card_of_another_id_is_refused() {
        let sys = tempfile::tempdir().expect("sys");
        usb_card(sys.path(), 2, "2886", "001a");
        let why = chip_device(&card(2), 6, sys.path()).expect_err("another id");
        assert!(why.contains("2886:001a"), "{why}");
        assert!(why.contains("nothing is written to it"), "{why}");
    }

    #[test]
    fn a_device_whose_sysfs_does_not_read_is_refused() {
        let sys = tempfile::tempdir().expect("sys");
        let usb = usb_card(sys.path(), 2, "2886", "0022");
        std::fs::remove_file(usb.join("idProduct")).expect("remove");
        let why = chip_device(&card(2), 6, sys.path()).expect_err("unreadable");
        assert!(
            why.starts_with("card 2 [L16K6Ch] Seeed Studio L16K6Ch: sysfs: "),
            "{why}"
        );
        assert!(why.contains("idProduct"), "{why}");
    }
}
