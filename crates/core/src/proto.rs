//! The two wire protocols, both 64-byte HID reports:
//! * `app`: the running controller or idle dongle, output report 0x81 / input report 0x02 (reads, enter update mode).
//! * `boot`: the bootloader (2dc8:3208), unnumbered reports (identify, read, erase, write, restart).
//!
//! Protocol knowledge from the arithon-f toolkit (GPL-3.0) and jgus' 8bitdo-2c-re-flake (MIT).

use crate::error::{bail, Result};
use std::time::Duration;

pub const CHUNK: usize = 46;
pub type Report = [u8; 64];
pub type Progress<'a> = &'a (dyn Fn(&str, u64, u64) + Sync);

/// One open HID interface. `accept` picks the reply that belongs to the request; anything else is skipped.
pub trait Channel: Send {
    fn xfer(&mut self, report: &Report, timeout: Duration, accept: &dyn Fn(&[u8]) -> bool) -> Option<Vec<u8>>;
}

pub fn crc16(data: &[u8]) -> u16 {
    let mut c: u16 = 0xFFFF;
    for &x in data {
        c ^= x as u16;
        for _ in 0..8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xA001 } else { c >> 1 };
        }
    }
    c
}

pub mod app {
    use super::*;

    fn cmd(bytes: &[u8]) -> Report {
        let mut r = [0u8; 64];
        r[..bytes.len()].copy_from_slice(bytes);
        r
    }

    fn read_req(addr: u32, n: usize) -> Report {
        let mut r = [0u8; 64];
        r[..3].copy_from_slice(&[0x81, 0x05, 0x05]);
        r[6..8].copy_from_slice(&(n as u16).to_le_bytes());
        r[14..18].copy_from_slice(&addr.to_le_bytes());
        r
    }

    /// One chunk (at most CHUNK bytes), accepted only if the reply echoes status, command, length and address.
    pub fn read(ch: &mut dyn Channel, addr: u32, n: usize, tries: usize) -> Option<Vec<u8>> {
        let answers = |r: &[u8]| {
            r.len() >= 18 + n
                && r[..3] == [0x02, 0x05, 0x00]
                && r[4] == 0x05
                && r[6..8] == (n as u16).to_le_bytes()
                && r[14..18] == addr.to_le_bytes()
        };
        for _ in 0..tries {
            if let Some(r) = ch.xfer(&read_req(addr, n), Duration::from_millis(500), &answers) {
                if answers(&r) {
                    return Some(r[18..18 + n].to_vec());
                }
            }
        }
        None
    }

    /// Makes reads work: nothing, a session start, or the flash's write-protection release (changes no data).
    pub fn open_session(ch: &mut dyn Channel) -> bool {
        let ok = |ch: &mut dyn Channel, tries| read(ch, 0x10000, 16, tries).is_some();
        if ok(ch, 2) {
            return true;
        }
        for _ in 0..4 {
            ch.xfer(&cmd(&[0x81, 0x05, 0x00, 0x21, 0x01]), Duration::from_millis(800), &|_| true);
            std::thread::sleep(Duration::from_millis(20));
            if ok(ch, 2) {
                return true;
            }
        }
        ch.xfer(&cmd(&[0x81, 0x05, 0xC1]), Duration::from_millis(800), &|_| true);
        std::thread::sleep(Duration::from_millis(20));
        ok(ch, 3)
    }

    /// Restarts the device into its bootloader. No reply comes.
    pub fn enter_update_mode(ch: &mut dyn Channel) {
        ch.xfer(&cmd(&[0x81, 0x05, 0x00, 0x51, 0x00]), Duration::from_millis(20), &|_| true);
    }

    pub fn read_range(ch: &mut dyn Channel, addr: u32, n: usize, progress: Option<Progress>, label: &str) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity(n);
        while out.len() < n {
            let k = CHUNK.min(n - out.len());
            let a = addr + out.len() as u32;
            match read(ch, a, k, 3) {
                Some(c) => out.extend(c),
                None => bail!("The device didn't answer at {a:#x}. Unplug it, plug it back in and try again."),
            }
            if let Some(p) = progress {
                if out.len() % 0x4000 < CHUNK {
                    p(label, out.len() as u64, n as u64);
                }
            }
        }
        Ok(out)
    }
}

pub mod boot {
    use super::*;

    pub const CONTROLLER_ID: u16 = 0x301B;
    pub const DONGLE_ID: u16 = 0x301C;

    /// cmd 5 read (param = length), 4 erase (param = length), 3 write (<= CHUNK bytes), 8 identify, 7 restart.
    pub fn request(cmd: u16, addr: u32, param: u32, data: &[u8], datalen: Option<usize>) -> Report {
        let mut r = [0u8; 64];
        r[0] = 0x05;
        r[1..3].copy_from_slice(&cmd.to_le_bytes());
        r[5..7].copy_from_slice(&(datalen.unwrap_or(data.len()) as u16).to_le_bytes());
        if !data.is_empty() {
            r[7..9].copy_from_slice(&crc16(data).to_le_bytes());
        }
        r[9..13].copy_from_slice(&param.to_le_bytes());
        r[13..17].copy_from_slice(&addr.to_le_bytes());
        r[17..17 + data.len()].copy_from_slice(data);
        r
    }

    /// A reply is this request's only if it echoes the command and the address, so a late reply can't pass for another's.
    fn call(ch: &mut dyn Channel, r: &Report, timeout: Duration, tries: usize, need: usize) -> Option<Vec<u8>> {
        let answers = |a: &[u8]| a.len() >= need && a[0] == 0 && a[1] == 5 && a[2] == 0 && a[4] == r[1] && a[14..18] == r[13..17];
        for _ in 0..tries {
            if let Some(a) = ch.xfer(r, timeout, &answers) {
                if answers(&a) {
                    return Some(a);
                }
            }
        }
        None
    }

    pub fn read(ch: &mut dyn Channel, addr: u32, n: usize, progress: Option<Progress>, label: &str) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity(n);
        while out.len() < n {
            let k = CHUNK.min(n - out.len());
            let a = addr + out.len() as u32;
            match call(ch, &request(5, a, k as u32, &[], Some(k)), Duration::from_secs(1), 3, 18 + k) {
                Some(r) => out.extend_from_slice(&r[18..18 + k]),
                None => bail!("The device gave no valid reply while reading {a:#x}"),
            }
            if let Some(p) = progress {
                if out.len() % 0x4000 < CHUNK {
                    p(label, out.len() as u64, n as u64);
                }
            }
        }
        Ok(out)
    }

    pub fn erase(ch: &mut dyn Channel, addr: u32, n: u32) -> Result<()> {
        let t = Duration::from_secs_f64((0.3 * n as f64 / 4096.0).max(10.0)); // up to 0.3 s a sector
        match call(ch, &request(4, addr, n, &[], None), t, 1, 18) {
            Some(_) => Ok(()),
            None => bail!("Erasing {addr:#x}-{:#x} failed", addr + n),
        }
    }

    pub fn write_chunk(ch: &mut dyn Channel, addr: u32, param: u32, data: &[u8]) -> Result<()> {
        assert!(data.len() <= CHUNK);
        match call(ch, &request(3, addr, param, data, None), Duration::from_secs(1), 3, 18) {
            Some(_) => Ok(()),
            None => bail!("The device rejected the write at {addr:#x}"),
        }
    }

    /// The bootloader's own identity, a constant in its code, so damaged firmware can't change it.
    pub fn identify(ch: &mut dyn Channel) -> Option<u16> {
        let a = call(ch, &request(8, 0, 4, &[], Some(4)), Duration::from_secs(1), 1, 20)?;
        (a.len() >= 20 && a[6..8] == [2, 0]).then(|| u16::from_le_bytes([a[18], a[19]]))
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Kind {
        Controller,
        Dongle,
    }

    /// Controller or dongle. A missing identity falls back to the flash: the dongle's 128 KB reads back aliased above
    /// 0x20000 while the controller's 0x20000 is erased.
    pub fn kind(ch: &mut dyn Channel) -> Result<Option<Kind>> {
        let who = identify(ch);
        match who {
            Some(DONGLE_ID) => return Ok(Some(Kind::Dongle)),
            Some(CONTROLLER_ID) | None => {}
            Some(_) => return Ok(None),
        }
        let lo = read(ch, 0, 16, None, "")?;
        let hi = read(ch, 0x20000, 16, None, "")?;
        Ok(if hi == [0xFF; 16] {
            Some(Kind::Controller)
        } else if hi == lo && lo != [0xFF; 16] {
            Some(Kind::Dongle)
        } else {
            None
        })
    }

    /// Restart into the firmware. The device may drop before answering.
    pub fn restart(ch: &mut dyn Channel) {
        ch.xfer(&request(7, 0, 0, &[], None), Duration::from_millis(500), &|_| true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Answers every request with a reply that is too short to hold the data it claims.
    struct Short;
    impl Channel for Short {
        fn xfer(&mut self, r: &Report, _: Duration, accept: &dyn Fn(&[u8]) -> bool) -> Option<Vec<u8>> {
            let mut a = vec![0u8; 20];
            a[1] = 5;
            a[4] = r[1];
            a[14..18].copy_from_slice(&r[13..17]);
            accept(&a).then_some(a)
        }
    }

    #[test]
    fn a_short_bootloader_reply_is_an_error_not_a_panic() {
        assert!(boot::read(&mut Short, 0x6000, 46, None, "").is_err());
    }
}
