//! Find the controller or dongle in whatever mode it is in.

use crate::error::Result;
use crate::transport::{Backend, DeviceInfo, Handle};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Running controller by cable (2dc8:310a or the Xbox-compatible 045e:028e), update channel on vendor page 0xff7a.
    Cable,
    /// Controller in update mode (bootloader 2dc8:3208). The dongle's bootloader answers on the same ID.
    Boot,
    /// Idle dongle, no controller connected through it (2dc8:301c).
    Dongle,
    /// Dongle with a controller connected through it: it shows the controller's Xbox IDs. Never written.
    DonglePaired,
}

#[derive(Debug, Clone)]
pub struct Found {
    pub info: DeviceInfo,
    pub mode: Mode,
}

/// The patched dongle's bcdDevice when it presents the Xbox IDs; the controller by cable keeps another one.
const DONGLE_BCD: u16 = 0x0103;

/// Every supported device (two units are two entries). Other HID devices, Bluetooth included, are ignored.
pub fn find(backend: &dyn Backend) -> Result<Vec<Found>> {
    let mut out: Vec<Found> = vec![];
    for d in backend.list()? {
        let mode = match (d.vendor, d.product, d.usage_page) {
            (0x2DC8, 0x310A, 0xFF7A) => Mode::Cable,
            (0x045E, 0x028E, 0xFF7A) if d.version == DONGLE_BCD => Mode::DonglePaired,
            (0x045E, 0x028E, 0xFF7A) => Mode::Cable,
            (0x2DC8, 0x3208, _) => Mode::Boot,
            (0x2DC8, 0x301C, 0xFFA0) => Mode::Dongle,
            _ => continue,
        };
        // One HID device can list several interfaces; libusb entries are kept as they are, so their count is exact.
        let duplicate_hid = matches!(d.handle, Handle::Hid(_)) && out.iter().any(|f| f.info.handle == d.handle);
        if !duplicate_hid {
            out.push(Found { info: d, mode });
        }
    }
    Ok(out)
}
