use std::cell::Cell;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use frame_log::{
    DeviceState, NotAttemptedWhy, RegisterEntry, RegisterReading, UnavailableWhy, UsbLocation,
};
use scripted_chip::{Answer, Chip, Ticks, all_done, interrupted};
use xvf3800_ctrl::state::STATE_REGISTER_COUNT;
use xvf3800_usb::OpenError;
use xvf3800_usb::sysfs::UsbDevice;

use super::read_device;

/// A sysfs tree under `root` with card `index` whose device is interface
/// `<port>:1.0` of the USB device `port`, carrying `attrs`.
fn usb_card(root: &Path, index: u32, port: &str, attrs: &[(&str, &str)]) -> PathBuf {
    let device = root.join("devices/usb3").join(port);
    let interface = device.join(format!("{port}:1.0"));
    fs::create_dir_all(&interface).expect("interface");
    for (name, value) in attrs {
        fs::write(device.join(name), format!("{value}\n")).expect("attribute");
    }
    link_card(root, index, &interface);
    device
}

fn link_card(root: &Path, index: u32, target: &Path) {
    let card = root.join(format!("class/sound/card{index}"));
    fs::create_dir_all(&card).expect("card");
    let link = card.join("device");
    let _ = fs::remove_file(&link);
    std::os::unix::fs::symlink(target, link).expect("device link");
}

const FLEX: [(&str, &str); 6] = [
    ("busnum", "3"),
    ("devnum", "28"),
    ("idVendor", "2886"),
    ("idProduct", "0022"),
    ("bcdDevice", "0100"),
    ("serial", "EXAMPLE-SERIAL"),
];

fn flex_location() -> UsbLocation {
    UsbLocation {
        port: "3-2.2".to_owned(),
        bus: 3,
        address: 28,
        serial: Some("EXAMPLE-SERIAL".to_owned()),
        bcd_device: "0100".to_owned(),
    }
}

fn never_opened(_: &UsbDevice) -> Result<Chip, OpenError> {
    panic!("nothing may be opened for this device")
}

#[test]
fn a_flex_whose_chip_answers_is_read_whole() {
    let sys = tempfile::tempdir().expect("sys");
    usb_card(sys.path(), 2, "3-2.2", &FLEX);
    let chip = Chip::answering(all_done());
    let transfers = Rc::clone(&chip.transfers);
    let opened = Cell::new(None);
    let ticks = Ticks::new();
    let got = read_device(
        2,
        sys.path(),
        |d| {
            opened.set(Some((d.bus, d.address)));
            Ok(chip)
        },
        || ticks.pair(),
        &AtomicBool::new(false),
        interrupted,
    );
    assert_eq!(opened.get(), Some((3, 28)));
    assert_eq!(got.usb, Some(flex_location()));
    assert_eq!(transfers.get(), STATE_REGISTER_COUNT as u32);
    let DeviceState::Read {
        kind,
        begun_mono_us,
        ended_mono_us,
        wall_us,
        registers,
    } = got.state
    else {
        panic!("expected read, got {:?}", got.state);
    };
    assert_eq!(kind, "xvf3800");
    assert_eq!(
        (begun_mono_us, ended_mono_us),
        (100, 101 + STATE_REGISTER_COUNT as u64),
        "one clock reading before the read, one at each transfer's gate, one after"
    );
    assert_eq!(wall_us, 1_794_000_000_000_100);
    assert_eq!(registers.len(), STATE_REGISTER_COUNT);
    assert_eq!(
        registers["version"],
        RegisterEntry {
            resid: 48,
            cmd: 0,
            reading: RegisterReading::Read {
                bytes: "000000".to_owned(),
                value: serde_json::json!([0, 0, 0]),
            },
        }
    );
    assert_eq!(registers["audio_mgr_op_r"].cmd, 19);
}

#[test]
fn a_card_not_on_usb_is_not_attempted() {
    let sys = tempfile::tempdir().expect("sys");
    let pci = sys.path().join("devices/host/0000:00:1f.3");
    fs::create_dir_all(&pci).expect("pci");
    link_card(sys.path(), 0, &pci);
    let ticks = Ticks::new();
    let got = read_device(
        0,
        sys.path(),
        never_opened,
        || ticks.pair(),
        &AtomicBool::new(false),
        interrupted,
    );
    assert_eq!(got.usb, None);
    assert_eq!(
        got.state,
        DeviceState::NotAttempted {
            why: NotAttemptedWhy::NotUsb,
            detail: "card 0's device is not on USB".to_owned(),
        }
    );
}

#[test]
fn a_usb_card_of_another_id_is_not_attempted_and_keeps_its_location() {
    let sys = tempfile::tempdir().expect("sys");
    let mut attrs = FLEX;
    attrs[2] = ("idVendor", "046d");
    attrs[3] = ("idProduct", "0825");
    usb_card(sys.path(), 1, "1-4", &attrs[..5]);
    let ticks = Ticks::new();
    let got = read_device(
        1,
        sys.path(),
        never_opened,
        || ticks.pair(),
        &AtomicBool::new(false),
        interrupted,
    );
    let usb = got.usb.expect("location");
    assert_eq!((usb.port.as_str(), usb.serial), ("1-4", None));
    let DeviceState::NotAttempted { why, detail } = got.state else {
        panic!("expected not_attempted, got {:?}", got.state);
    };
    assert_eq!(why, NotAttemptedWhy::UnknownUsbId);
    assert!(detail.starts_with("046d:0825 at port 1-4"), "{detail}");
}

#[test]
fn a_device_sysfs_cannot_describe_is_unavailable_with_no_location() {
    let sys = tempfile::tempdir().expect("sys");
    usb_card(
        sys.path(),
        2,
        "3-2.2",
        &[FLEX[0], FLEX[2], FLEX[3], FLEX[4]],
    );
    let ticks = Ticks::new();
    let got = read_device(
        2,
        sys.path(),
        never_opened,
        || ticks.pair(),
        &AtomicBool::new(false),
        interrupted,
    );
    assert_eq!(got.usb, None);
    let DeviceState::Unavailable {
        why,
        detail,
        kind,
        begun_mono_us,
        ..
    } = got.state
    else {
        panic!("expected unavailable, got {:?}", got.state);
    };
    assert_eq!(why, UnavailableWhy::Sysfs);
    assert!(detail.contains("devnum"), "{detail}");
    assert_eq!((kind, begun_mono_us), (None, None));

    let missing = read_device(
        5,
        sys.path(),
        never_opened,
        || ticks.pair(),
        &AtomicBool::new(false),
        interrupted,
    );
    assert!(matches!(
        missing.state,
        DeviceState::Unavailable {
            why: UnavailableWhy::Sysfs,
            ..
        }
    ));
}

#[test]
fn a_node_that_will_not_open_is_unavailable_with_the_systems_words() {
    let sys = tempfile::tempdir().expect("sys");
    usb_card(sys.path(), 2, "3-2.2", &FLEX);
    let ticks = Ticks::new();
    let got = read_device(
        2,
        sys.path(),
        |d| -> Result<Chip, OpenError> {
            Err(OpenError::Open {
                path: d.node_path(Path::new("/dev/bus/usb")),
                source: io::Error::from(io::ErrorKind::PermissionDenied),
            })
        },
        || ticks.pair(),
        &AtomicBool::new(false),
        interrupted,
    );
    assert_eq!(got.usb, Some(flex_location()));
    let DeviceState::Unavailable {
        why,
        detail,
        kind,
        begun_mono_us,
        wall_us,
    } = got.state
    else {
        panic!("expected unavailable, got {:?}", got.state);
    };
    assert_eq!(why, UnavailableWhy::Open);
    assert!(detail.contains("/dev/bus/usb/003/028"), "{detail}");
    assert!(detail.contains("permission denied"), "{detail}");
    assert_eq!(kind.as_deref(), Some("xvf3800"));
    assert_eq!((begun_mono_us, wall_us), (None, None));
}

#[test]
fn a_node_naming_another_device_is_a_changed_device() {
    let sys = tempfile::tempdir().expect("sys");
    usb_card(sys.path(), 2, "3-2.2", &FLEX);
    let ticks = Ticks::new();
    let got = read_device(
        2,
        sys.path(),
        |d| -> Result<Chip, OpenError> {
            Err(OpenError::DeviceChanged {
                path: d.node_path(Path::new("/dev/bus/usb")),
                sysfs: (d.vendor, d.product),
                node: (0x046d, 0xc52b),
            })
        },
        || ticks.pair(),
        &AtomicBool::new(false),
        interrupted,
    );
    assert!(matches!(
        got.state,
        DeviceState::Unavailable {
            why: UnavailableWhy::DeviceChanged,
            begun_mono_us: None,
            ..
        }
    ));
}

#[test]
fn a_board_replaced_during_the_read_is_a_changed_device() {
    let sys = tempfile::tempdir().expect("sys");
    let device = usb_card(sys.path(), 2, "3-2.2", &FLEX);
    let mut chip = Chip::answering(all_done());
    chip.on_read = Box::new(move || {
        fs::write(device.join("devnum"), "29\n").expect("re-enumerated");
    });
    let ticks = Ticks::new();
    let got = read_device(
        2,
        sys.path(),
        |_| Ok(chip),
        || ticks.pair(),
        &AtomicBool::new(false),
        interrupted,
    );
    assert_eq!(got.usb, Some(flex_location()));
    let DeviceState::Unavailable {
        why,
        detail,
        begun_mono_us,
        ..
    } = got.state
    else {
        panic!("expected unavailable, got {:?}", got.state);
    };
    assert_eq!(why, UnavailableWhy::DeviceChanged);
    assert!(detail.contains("bus 3 address 29"), "{detail}");
    assert_eq!(begun_mono_us, Some(100));
}

#[test]
fn a_board_gone_after_the_read_is_a_changed_device() {
    let sys = tempfile::tempdir().expect("sys");
    let device = usb_card(sys.path(), 2, "3-2.2", &FLEX);
    let mut chip = Chip::answering(all_done());
    chip.on_read = Box::new(move || {
        let _ = fs::remove_dir_all(&device);
    });
    let ticks = Ticks::new();
    let got = read_device(
        2,
        sys.path(),
        |_| Ok(chip),
        || ticks.pair(),
        &AtomicBool::new(false),
        interrupted,
    );
    let DeviceState::Unavailable {
        why,
        detail,
        begun_mono_us,
        ..
    } = got.state
    else {
        panic!("expected unavailable, got {:?}", got.state);
    };
    assert_eq!(why, UnavailableWhy::DeviceChanged);
    assert!(detail.contains("is gone"), "{detail}");
    assert_eq!(begun_mono_us, Some(100));
}

#[test]
fn a_board_replaced_during_a_cut_read_is_a_changed_device() {
    let sys = tempfile::tempdir().expect("sys");
    let device = usb_card(sys.path(), 2, "3-2.2", &FLEX);
    let stop = Arc::new(AtomicBool::new(false));
    let mut chip = Chip::answering(all_done());
    let flag = Arc::clone(&stop);
    chip.on_read = Box::new(move || {
        fs::write(device.join("devnum"), "29\n").expect("re-enumerated");
        flag.store(true, Ordering::SeqCst);
    });
    let ticks = Ticks::new();
    let got = read_device(
        2,
        sys.path(),
        |_| Ok(chip),
        || ticks.pair(),
        &stop,
        interrupted,
    );
    let DeviceState::Unavailable {
        why,
        detail,
        begun_mono_us,
        ..
    } = got.state
    else {
        panic!("expected unavailable, got {:?}", got.state);
    };
    assert_eq!(why, UnavailableWhy::DeviceChanged);
    assert!(detail.contains("bus 3 address 29"), "{detail}");
    assert_eq!(begun_mono_us, Some(100));
}

#[test]
fn a_failed_transfer_is_reported_as_it_failed_even_when_the_board_changed() {
    let sys = tempfile::tempdir().expect("sys");
    let device = usb_card(sys.path(), 2, "3-2.2", &FLEX);
    let mut answers = all_done();
    answers[4] = Answer::Fail;
    let mut chip = Chip::answering(answers);
    chip.on_read = Box::new(move || {
        fs::write(device.join("devnum"), "29\n").expect("re-enumerated");
    });
    let transfers = Rc::clone(&chip.transfers);
    let ticks = Ticks::new();
    let got = read_device(
        2,
        sys.path(),
        |_| Ok(chip),
        || ticks.pair(),
        &AtomicBool::new(false),
        interrupted,
    );
    assert_eq!(transfers.get(), 5);
    assert_eq!(got.usb, Some(flex_location()));
    assert_eq!(
        got.state,
        DeviceState::Unavailable {
            why: UnavailableWhy::Transfer,
            detail: "reading audio_mgr_op_l (resid 35, cmd 15) failed: timed out".to_owned(),
            kind: Some("xvf3800".to_owned()),
            begun_mono_us: Some(100),
            wall_us: Some(1_794_000_000_000_100),
        }
    );
}
