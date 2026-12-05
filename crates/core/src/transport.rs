//! Device access, the only OS-specific part. HID devices go through hidapi (hidraw on Linux, the HID stack on Windows).
//! On Linux the wired controller's vendor interface (045e:028e, interface 2) can also be reached through libusb,
//! without ever detaching xpad from interface 0.

use crate::error::{bail, Result};
use crate::proto::{Channel, Report};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Handle {
    Hid(std::ffi::CString),
    #[cfg(target_os = "linux")]
    Usb {
        bus: u8,
        address: u8,
    },
    #[cfg(test)]
    Sim(usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    pub vendor: u16,
    pub product: u16,
    pub usage_page: u16,
    /// bcdDevice
    pub version: u16,
    pub name: String,
    pub handle: Handle,
}

pub trait Backend: Send + Sync {
    fn list(&self) -> Result<Vec<DeviceInfo>>;
    /// `report_id` 0x81 for the update channel of the running controller or idle dongle, 0 for the bootloader.
    fn open(&self, dev: &DeviceInfo, report_id: u8) -> Result<Box<dyn Channel>>;
}

const PERMISSION_HINT: &str =
    "Access to the device was denied. On Linux, install packaging/70-8bitdo-2c.rules (see the README) and replug the device.";

pub struct HidBackend;

struct HidChannel {
    dev: hidapi::HidDevice,
    rid: u8,
}

impl Channel for HidChannel {
    fn xfer(&mut self, report: &Report, timeout: Duration, accept: &dyn Fn(&[u8]) -> bool) -> Option<Vec<u8>> {
        // Unnumbered reports (bootloader) need a leading 0 for hidapi; numbered ones carry their ID in byte 0.
        let mut out = Vec::with_capacity(65);
        if self.rid == 0 {
            out.push(0);
        }
        out.extend_from_slice(report);
        // A write error means the device is gone or the transfer failed: no answer, so the protocol retries.
        self.dev.write(&out).ok()?;
        let end = Instant::now() + timeout;
        let mut buf = [0u8; 4096];
        loop {
            let left = end.checked_duration_since(Instant::now())?;
            match self.dev.read_timeout(&mut buf, left.as_millis().max(1) as i32) {
                Ok(0) => return None,
                Ok(n) if accept(&buf[..n]) => return Some(buf[..n].to_vec()),
                Ok(_) => {}
                Err(_) => return None,
            }
        }
    }
}

impl Backend for HidBackend {
    fn list(&self) -> Result<Vec<DeviceInfo>> {
        let api = hidapi::HidApi::new().map_err(|e| crate::error::Error::msg(format!("Can't enumerate HID devices: {e}")))?;
        Ok(api
            .device_list()
            .filter(|d| matches!(d.vendor_id(), 0x2DC8 | 0x045E))
            .map(|d| DeviceInfo {
                vendor: d.vendor_id(),
                product: d.product_id(),
                usage_page: d.usage_page(),
                version: d.release_number(),
                name: d.product_string().unwrap_or("").to_string(),
                handle: Handle::Hid(d.path().to_owned()),
            })
            .collect())
    }

    // On Windows `Handle` has only the Hid variant, so the else branch is unreachable there.
    #[allow(irrefutable_let_patterns)]
    fn open(&self, dev: &DeviceInfo, report_id: u8) -> Result<Box<dyn Channel>> {
        let Handle::Hid(path) = &dev.handle else { bail!("Not a HID device") };
        let api = hidapi::HidApi::new().map_err(|e| crate::error::Error::msg(e.to_string()))?;
        match api.open_path(path) {
            Ok(d) => Ok(Box::new(HidChannel { dev: d, rid: report_id })),
            Err(e) => bail!("Can't open the device: {e}. {PERMISSION_HINT}"),
        }
    }
}

#[cfg(target_os = "linux")]
mod usb {
    use super::*;
    use rusb::UsbContext;

    pub const VID: u16 = 0x045E;
    pub const PID: u16 = 0x028E;
    const INTERFACE: u8 = 2;
    const IN_EP: u8 = 0x83;
    const OUT_EP: u8 = 0x06;
    const VENDOR_HID_DESCRIPTOR: [u8; 6] = [0x06, 0x7a, 0xff, 0x09, 0x01, 0xa1];

    pub fn list() -> Vec<DeviceInfo> {
        let Ok(ctx) = rusb::Context::new() else { return vec![] };
        let Ok(devs) = ctx.devices() else { return vec![] };
        let mut out = vec![];
        for d in devs.iter() {
            let Ok(desc) = d.device_descriptor() else { continue };
            if desc.vendor_id() != VID || desc.product_id() != PID {
                continue;
            }
            // Read the HID report descriptor of interface 2 without claiming it.
            let Ok(h) = d.open() else { continue };
            let mut buf = [0u8; 256];
            let Ok(n) = h.read_control(0x81, 0x06, 0x2200, INTERFACE as u16, &mut buf, Duration::from_secs(1)) else { continue };
            if !buf[..n].starts_with(&VENDOR_HID_DESCRIPTOR) {
                continue;
            }
            let v = desc.device_version();
            out.push(DeviceInfo {
                vendor: VID,
                product: PID,
                usage_page: 0xFF7A,
                version: ((v.major() as u16) << 8) | ((v.minor() as u16) << 4) | v.sub_minor() as u16,
                name: "Xbox-compatible 8BitDo Ultimate 2C (USB)".into(),
                handle: Handle::Usb { bus: d.bus_number(), address: d.address() },
            });
        }
        out
    }

    pub struct UsbChannel {
        h: rusb::DeviceHandle<rusb::Context>,
    }

    pub fn open(bus: u8, address: u8) -> Result<Box<dyn Channel>> {
        let ctx = rusb::Context::new().map_err(|e| crate::error::Error::msg(e.to_string()))?;
        let dev = ctx
            .devices()
            .map_err(|e| crate::error::Error::msg(e.to_string()))?
            .iter()
            .find(|d| d.bus_number() == bus && d.address() == address);
        let Some(dev) = dev else { bail!("The controller was unplugged.") };
        let h = match dev.open() {
            Ok(h) => h,
            Err(rusb::Error::Access) => bail!("{PERMISSION_HINT}"),
            Err(e) => bail!("Can't open the controller: {e}"),
        };
        // Never detach a kernel driver: interface 0 stays with xpad, and interface 2 must be free.
        if h.kernel_driver_active(INTERFACE).unwrap_or(false) {
            bail!("A kernel driver owns USB interface 2, and this app won't detach it.");
        }
        if let Err(e) = h.claim_interface(INTERFACE) {
            bail!("Can't claim USB interface 2: {e}");
        }
        Ok(Box::new(UsbChannel { h }))
    }

    impl Channel for UsbChannel {
        fn xfer(&mut self, report: &Report, timeout: Duration, accept: &dyn Fn(&[u8]) -> bool) -> Option<Vec<u8>> {
            let mut buf = [0u8; 64];
            // Drop anything queued from an earlier request, but never wait for an unsolicited report.
            for _ in 0..8 {
                if self.h.read_interrupt(IN_EP, &mut buf, Duration::from_millis(2)).is_err() {
                    break;
                }
            }
            self.h.write_interrupt(OUT_EP, report, timeout.max(Duration::from_millis(100))).ok()?;
            let end = Instant::now() + timeout;
            loop {
                let left = end.checked_duration_since(Instant::now())?;
                match self.h.read_interrupt(IN_EP, &mut buf, left.max(Duration::from_millis(1))) {
                    Ok(n) if accept(&buf[..n]) => return Some(buf[..n].to_vec()),
                    Ok(_) => {}
                    Err(_) => return None,
                }
            }
        }
    }

    impl Drop for UsbChannel {
        fn drop(&mut self) {
            let _ = self.h.release_interface(INTERFACE);
        }
    }
}

/// hidapi everywhere, plus libusb for the wired controller's vendor interface on Linux when hidraw doesn't show it.
pub struct SystemBackend;

impl Backend for SystemBackend {
    fn list(&self) -> Result<Vec<DeviceInfo>> {
        #[allow(unused_mut)]
        let mut out = HidBackend.list()?;
        // hidraw may show only some of the wired controllers' vendor interfaces: add what libusb sees beyond that count, so the
        // number of devices is right and a write with two connected is refused.
        #[cfg(target_os = "linux")]
        {
            let seen = out.iter().filter(|d| (d.vendor, d.product, d.usage_page) == (usb::VID, usb::PID, 0xFF7A)).count();
            out.extend(usb::list().into_iter().skip(seen));
        }
        Ok(out)
    }

    fn open(&self, dev: &DeviceInfo, report_id: u8) -> Result<Box<dyn Channel>> {
        match &dev.handle {
            #[cfg(target_os = "linux")]
            Handle::Usb { bus, address } => usb::open(*bus, *address),
            _ => HidBackend.open(dev, report_id),
        }
    }
}
