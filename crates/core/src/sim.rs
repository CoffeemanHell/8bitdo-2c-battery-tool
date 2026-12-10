//! A simulated controller / dongle (flash, app protocol, bootloader) to test the flows and their safeguards without
//! hardware. It mirrors this crate's own idea of the wire format, so wire-level accuracy is checked on real devices.

use crate::error::Error;
use crate::flow::{self, Ctx, Expect, FwState, Goal, Kind, Patches};
use crate::layout::{controller as c, dongle as d};
use crate::patch::{self, tests::make, Patch};
use crate::proto::{crc16, Channel, Report};
use crate::store::Store;
use crate::transport::{Backend, DeviceInfo, Handle};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum SMode {
    App,
    Boot,
}

pub struct SimDev {
    pub kind: Kind,
    pub flash: Vec<u8>,
    pub mode: SMode,
    /// A dongle with a controller connected through it (looks like a controller, blank at 0x10000).
    pub paired: bool,
    pub corrupt_write: bool,
    pub stage_on_boot: bool,
    /// Another unit takes this one's place when it restarts into update mode.
    pub swap_on_boot: Option<Vec<u8>>,
    /// How many times the device was opened.
    pub opens: usize,
    /// (address, length) of every write command, in order.
    pub writes: Vec<(u32, usize)>,
}

#[derive(Clone)]
pub struct Sim(pub Arc<Mutex<Vec<SimDev>>>);

struct SimChannel {
    sim: Sim,
    idx: usize,
}

impl Backend for Sim {
    fn list(&self) -> crate::Result<Vec<DeviceInfo>> {
        let devs = self.0.lock().unwrap();
        Ok(devs
            .iter()
            .enumerate()
            .map(|(i, dev)| {
                let (product, usage_page) = match (dev.mode, dev.kind, dev.paired) {
                    (SMode::Boot, _, _) => (0x3208, 0),
                    (SMode::App, Kind::Controller, _) | (SMode::App, Kind::Dongle, true) => (0x310A, 0xFF7A),
                    (SMode::App, Kind::Dongle, false) => (0x301C, 0xFFA0),
                };
                DeviceInfo { vendor: 0x2DC8, product, usage_page, version: 0x0114, name: "sim".into(), handle: Handle::Sim(i) }
            })
            .collect())
    }

    fn open(&self, dev: &DeviceInfo, _report_id: u8) -> crate::Result<Box<dyn Channel>> {
        let Handle::Sim(idx) = dev.handle else { unreachable!() };
        self.0.lock().unwrap()[idx].opens += 1;
        Ok(Box::new(SimChannel { sim: self.clone(), idx }))
    }
}

impl Channel for SimChannel {
    fn xfer(&mut self, r: &Report, _t: Duration, accept: &dyn Fn(&[u8]) -> bool) -> Option<Vec<u8>> {
        let mut devs = self.sim.0.lock().unwrap();
        let dev = &mut devs[self.idx];
        let mut out = [0u8; 64];
        let u32at = |b: &[u8]| u32::from_le_bytes(b.try_into().unwrap());
        let reply = match dev.mode {
            SMode::App if r[0] == 0x81 && r[1] == 0x05 => {
                if r[2] == 0x05 {
                    let (n, addr) = (u16::from_le_bytes([r[6], r[7]]) as usize, u32at(&r[14..18]) as usize);
                    out[..3].copy_from_slice(&[2, 5, 0]);
                    out[4] = 5;
                    out[6..8].copy_from_slice(&(n as u16).to_le_bytes());
                    out[14..18].copy_from_slice(&(addr as u32).to_le_bytes());
                    out[18..18 + n].copy_from_slice(&dev.flash[addr..addr + n]);
                    Some(out)
                } else {
                    if r[2] == 0 && r[3] == 0x51 {
                        dev.mode = SMode::Boot;
                        if let Some(other) = dev.swap_on_boot.take() {
                            dev.flash = other;
                        }
                        if dev.stage_on_boot {
                            let rec = if dev.kind == Kind::Controller { c::UPDATE_RECORD } else { d::RECORD } as usize;
                            let magic: [u8; 4] = if dev.kind == Kind::Controller { [1, 2, 3, 4] } else { 0xAEB14D6Cu32.to_le_bytes() };
                            dev.flash[rec + 0x18..rec + 0x1C].copy_from_slice(&magic);
                            dev.flash[rec + 0x20..rec + 0x24].copy_from_slice(&0x1000u32.to_le_bytes());
                        }
                    }
                    None
                }
            }
            SMode::Boot if r[0] == 5 => {
                let cmd = r[1];
                let (param, addr) = (u32at(&r[9..13]), u32at(&r[13..17]));
                out[..3].copy_from_slice(&[0, 5, 0]);
                out[4] = cmd;
                out[14..18].copy_from_slice(&addr.to_le_bytes());
                let len = dev.flash.len();
                match cmd {
                    5 => {
                        let n = param as usize;
                        out[6..8].copy_from_slice(&(n as u16).to_le_bytes());
                        for i in 0..n {
                            out[18 + i] = dev.flash[(addr as usize + i) % len]; // the dongle's flash aliases above its size
                        }
                    }
                    4 => dev.flash[addr as usize..(addr + param) as usize].fill(0xFF),
                    3 => {
                        let n = u16::from_le_bytes([r[5], r[6]]) as usize;
                        assert_eq!(crc16(&r[17..17 + n]), u16::from_le_bytes([r[7], r[8]]));
                        dev.writes.push((addr, n));
                        for i in 0..n {
                            let b = if dev.corrupt_write && i == 0 { r[17] ^ 0xFF } else { r[17 + i] };
                            dev.flash[addr as usize + i] &= b; // flash can only clear bits until it is erased
                        }
                    }
                    8 => {
                        out[6..8].copy_from_slice(&[2, 0]);
                        let id = if dev.kind == Kind::Controller { 0x301Bu16 } else { 0x301C };
                        out[18..20].copy_from_slice(&id.to_le_bytes());
                    }
                    7 => {
                        dev.mode = SMode::App;
                        return None;
                    }
                    _ => return None,
                }
                Some(out)
            }
            _ => None,
        };
        reply.filter(|a| accept(a)).map(|a| a.to_vec())
    }
}

// ---------------------------------------------------------------- fixtures

fn rnd(seed: u64, n: usize) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9E3779B97F4A7C15) | 1;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 24) as u8 & 0xFE // never 0xFF, so nothing looks blank
        })
        .collect()
}

struct Fix {
    patches: Patches,
    c_stock: Vec<u8>,
    d_stock: Vec<u8>,
}

fn fix() -> Fix {
    let c_stock = rnd(1, c::BANK_A_SIZE as usize);
    let d_stock = rnd(2, d::SIZE);
    let controller = make(&c_stock, c::APP_SIZE, &[(0x6100, &[1, 2, 3, 4]), (0xC8F0, &[5; 4]), (0x18280, &[7; 40])]);
    let dongle = make(&d_stock, d::SIZE, &[(0x6200, &[9; 8]), (0x8351, &[3; 62])]);
    Fix { patches: Patches { controller, dongle }, c_stock, d_stock }
}

fn controller_dev(f: &Fix, bank_a: &[u8], version: u8) -> SimDev {
    let mut flash = rnd(3, c::FLASH_SIZE);
    flash[c::BASE as usize..c::APP_END as usize].fill(0xFF);
    flash[c::BASE as usize..c::BASE as usize + bank_a.len()].copy_from_slice(bank_a);
    flash[c::BANK_B as usize..c::BANK_B as usize + f.c_stock.len()].copy_from_slice(&f.c_stock);
    let rec = c::UPDATE_RECORD as usize;
    flash[rec..rec + 0x24].fill(0);
    flash[rec + 0x0C] = version;
    flash[0x7A000..0x7B000].fill(0xFF);
    flash[0x20000..0x21000].fill(0xFF); // the controller's flash above 0x20000 reads blank; the dongle's aliases
    SimDev {
        kind: Kind::Controller,
        flash,
        mode: SMode::App,
        paired: false,
        corrupt_write: false,
        stage_on_boot: false,
        swap_on_boot: None,
        opens: 0,
        writes: vec![],
    }
}

fn dongle_dev(bank_a: &[u8]) -> SimDev {
    let mut flash = rnd(4, d::FLASH_SIZE);
    flash[d::BASE as usize..d::END as usize].copy_from_slice(bank_a);
    let rec = d::RECORD as usize;
    flash[rec..rec + 0x24].fill(0);
    SimDev {
        kind: Kind::Dongle,
        flash,
        mode: SMode::App,
        paired: false,
        corrupt_write: false,
        stage_on_boot: false,
        swap_on_boot: None,
        opens: 0,
        writes: vec![],
    }
}

fn padded(stock: &[u8], size: usize) -> Vec<u8> {
    let mut v = stock.to_vec();
    v.resize(size, 0xFF);
    v
}

struct Env {
    sim: Sim,
    store: Store,
    f: Fix,
}

fn env(name: &str, devs: impl FnOnce(&Fix) -> Vec<SimDev>) -> Env {
    let dir = std::env::temp_dir().join(format!("bd2c-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let f = fix();
    let sim = Sim(Arc::new(Mutex::new(devs(&f))));
    Env { sim, store: Store::new(dir), f }
}

impl Env {
    fn ctx(&self, accepted: bool) -> Ctx<'_> {
        Ctx {
            backend: &self.sim,
            store: &self.store,
            patches: &self.f.patches,
            progress: &|_, _, _| {},
            accepted,
            step: Duration::from_millis(1),
        }
    }
    fn flash(&self, i: usize) -> Vec<u8> {
        self.sim.0.lock().unwrap()[i].flash.clone()
    }
    fn mode(&self, i: usize) -> SMode {
        self.sim.0.lock().unwrap()[i].mode
    }
    fn with<R>(&self, i: usize, f: impl FnOnce(&mut SimDev) -> R) -> R {
        f(&mut self.sim.0.lock().unwrap()[i])
    }
}

fn msg(e: Error) -> String {
    e.to_string()
}

// ---------------------------------------------------------------- tests

#[test]
fn controller_install_writes_only_bank_a() {
    let e = env("c-install", |f| vec![controller_dev(f, &f.c_stock, 109)]);
    e.ctx(true).store.save("controller", &e.flash(0)).unwrap();
    let before = e.flash(0);
    let want = e.f.patches.controller.apply(c::BASE, &e.f.c_stock).unwrap();

    let dry = flow::change(&e.ctx(true), Kind::Controller, Goal::Install, false, None).unwrap();
    assert!(!dry.wrote && dry.message.contains("Checked"), "{}", dry.message);
    assert_eq!(e.flash(0), before, "a check writes nothing");

    let r = flow::change(&e.ctx(true), Kind::Controller, Goal::Install, true, None).unwrap();
    assert!(r.wrote, "{}", r.message);
    let after = e.flash(0);
    assert_eq!(&after[c::BASE as usize..c::APP_END as usize], &want[..]);
    assert_eq!(&after[..c::BASE as usize], &before[..c::BASE as usize], "bootloader untouched");
    assert_eq!(&after[c::APP_END as usize..], &before[c::APP_END as usize..], "nothing outside bank A");
    assert_eq!(e.mode(0), SMode::App, "restarted");

    let again = flow::change(&e.ctx(true), Kind::Controller, Goal::Install, true, None).unwrap();
    assert!(!again.wrote && again.message.contains("already"), "{}", again.message);
    let st = flow::scan(&e.ctx(true)).unwrap();
    assert_eq!((st[0].state, st[0].backups, st[0].version), (Some(FwState::Battery), 1, Some(109)));
}

#[test]
fn refuses_write_without_disclaimer_and_without_backup() {
    let e = env("c-gates", |f| vec![controller_dev(f, &f.c_stock, 109)]);
    let err = flow::change(&e.ctx(true), Kind::Controller, Goal::Install, true, None).unwrap_err();
    assert!(msg(err).contains("no backup"));
    e.store.save("controller", &e.flash(0)).unwrap();
    let before = e.flash(0);
    let err = flow::change(&e.ctx(false), Kind::Controller, Goal::Install, true, None).unwrap_err();
    assert!(msg(err).contains("disclaimer"));
    assert_eq!(e.flash(0), before);
    // A check needs no disclaimer.
    assert!(flow::change(&e.ctx(false), Kind::Controller, Goal::Install, false, None).is_ok());
}

#[test]
fn ensure_backup_takes_one_only_when_missing() {
    let e = env("c-ensure", |f| vec![controller_dev(f, &f.c_stock, 109)]);
    let saved = flow::ensure_backup(&e.ctx(false), Kind::Controller).unwrap().expect("no backup yet, so one is taken");
    assert_eq!(std::fs::read(&saved.path).unwrap(), e.flash(0));
    assert!(!saved.unrecognised && saved.note().contains("Backed up this device first"));
    assert!(flow::ensure_backup(&e.ctx(false), Kind::Controller).unwrap().is_none(), "recognised firmware, backup exists");
    assert!(flow::ensure_backup(&e.ctx(false), Kind::Dongle).unwrap().is_none(), "another kind is not this device");
    // With the backup in place the install passes its checks.
    assert!(flow::change(&e.ctx(false), Kind::Controller, Goal::Install, false, None).unwrap().pending);
}

#[test]
fn ensure_backup_saves_unrecognised_firmware_despite_older_backup() {
    let e = env("c-ensure-unk", |f| vec![controller_dev(f, &f.c_stock, 109)]);
    e.store.save("controller", &e.flash(0)).unwrap();
    e.with(0, |d| d.flash[0x8000] ^= 1); // the bank no longer matches any known image
    let saved = flow::ensure_backup(&e.ctx(false), Kind::Controller).unwrap().expect("current image isn't in any backup");
    assert!(saved.unrecognised);
    assert!(flow::ensure_backup(&e.ctx(false), Kind::Controller).unwrap().is_none(), "same image is already saved");
    // Only bank A decides: a change elsewhere in the flash is not a new firmware.
    e.with(0, |d| d.flash[0x50000] ^= 1);
    assert!(flow::ensure_backup(&e.ctx(false), Kind::Controller).unwrap().is_none(), "same bank A is already saved");
    // Restoring a backup saves the unrecognised image too, once.
    e.with(0, |d| d.flash[0x8001] ^= 1);
    assert!(flow::ensure_backup_for(&e.ctx(false), Kind::Controller, Goal::RestoreBackup).unwrap().is_some());
    assert!(flow::ensure_backup_for(&e.ctx(false), Kind::Controller, Goal::RestoreBackup).unwrap().is_none());
}

#[test]
fn ensure_backup_takes_nothing_for_two_devices_or_a_staged_update() {
    let e = env("two-ensure", |f| vec![controller_dev(f, &f.c_stock, 109), dongle_dev(&f.d_stock)]);
    assert!(flow::ensure_backup(&e.ctx(false), Kind::Controller).unwrap().is_none());
    let e = env("staged-ensure", |f| vec![controller_dev(f, &f.c_stock, 109)]);
    e.with(0, |d| d.flash[c::UPDATE_RECORD as usize + 0x18..][..4].copy_from_slice(&[1, 2, 3, 4]));
    assert!(flow::ensure_backup(&e.ctx(false), Kind::Controller).unwrap().is_none());
    assert!(e.store.list("controller", c::FLASH_SIZE).is_empty());
}

#[test]
fn backup_must_be_of_the_same_unit() {
    let e = env("c-unit", |f| vec![controller_dev(f, &f.c_stock, 109)]);
    let mut other = e.flash(0);
    other[c::MAC_SECTOR as usize + 8] ^= 1; // another controller: the address differs
    e.store.save("controller", &other).unwrap();
    assert!(flow::change(&e.ctx(true), Kind::Controller, Goal::Install, true, None).is_err());
    let mut other = e.flash(0);
    other[100] ^= 1; // another bootloader
    e.store.save("controller", &other).unwrap();
    assert!(flow::change(&e.ctx(true), Kind::Controller, Goal::Install, true, None).is_err());
    // Pairing again bumps the address by one: the same unit.
    let mut paired = e.flash(0);
    paired[c::MAC_SECTOR as usize] = paired[c::MAC_SECTOR as usize].wrapping_add(1);
    e.store.save("controller", &paired).unwrap();
    assert!(flow::change(&e.ctx(true), Kind::Controller, Goal::Install, false, None).is_ok());
}

#[test]
fn refuses_staged_update_two_devices_and_paired_dongle() {
    let e = env("c-refuse", |f| vec![controller_dev(f, &f.c_stock, 109)]);
    e.store.save("controller", &e.flash(0)).unwrap();
    e.with(0, |d| d.flash[c::UPDATE_RECORD as usize + 0x18..][..4].copy_from_slice(&[1, 2, 3, 4]));
    assert!(msg(flow::change(&e.ctx(true), Kind::Controller, Goal::Install, false, None).unwrap_err()).contains("staged"));

    let e = env("two", |f| vec![controller_dev(f, &f.c_stock, 109), dongle_dev(&f.d_stock)]);
    assert!(msg(flow::change(&e.ctx(true), Kind::Dongle, Goal::Install, true, None).unwrap_err()).contains("More than one"));

    let e = env("paired", |f| {
        let mut p = dongle_dev(&f.d_stock);
        p.paired = true;
        p.flash[0x10000..0x10010].fill(0xFF);
        vec![p]
    });
    assert!(msg(flow::change(&e.ctx(true), Kind::Controller, Goal::Install, true, None).unwrap_err()).contains("connected through it"));
    assert!(msg(flow::change(&e.ctx(true), Kind::Dongle, Goal::Install, true, None).unwrap_err()).contains("connected through it"));
    assert!(msg(flow::backup(&e.ctx(true), Kind::Dongle).unwrap_err()).contains("connected through it"));

    let e = env("wrong", |f| vec![dongle_dev(&f.d_stock)]);
    assert!(msg(flow::change(&e.ctx(true), Kind::Controller, Goal::Install, false, None).unwrap_err()).contains("not the controller"));
}

#[test]
fn controller_restore_original_and_backup() {
    let e = env("c-restore", |f| vec![controller_dev(f, &f.c_stock, 109)]);
    e.store.save("controller", &e.flash(0)).unwrap(); // the stock backup
    flow::change(&e.ctx(true), Kind::Controller, Goal::Install, true, None).unwrap();
    let modded = e.flash(0);
    e.store.save("controller", &modded).unwrap(); // a newer backup of the modded unit

    let r = flow::change(&e.ctx(true), Kind::Controller, Goal::RestoreOriginal, true, None).unwrap();
    assert!(r.wrote, "{}", r.message);
    let a = &e.flash(0)[c::BASE as usize..c::APP_END as usize];
    assert_eq!(a, &padded(&e.f.c_stock, c::APP_SIZE)[..]);

    // The newest backup holds the battery firmware: restoring it brings that back.
    let r = flow::change(&e.ctx(true), Kind::Controller, Goal::RestoreBackup, true, None).unwrap();
    assert!(r.wrote);
    assert_eq!(&e.flash(0)[c::BASE as usize..c::APP_END as usize], &modded[c::BASE as usize..c::APP_END as usize]);
}

#[test]
fn controller_needs_stock_from_somewhere() {
    // Only battery firmware in the device and in its backup, and nothing in bank B.
    let e = env("c-needstock", |f| {
        let img = f.patches.controller.apply(c::BASE, &f.c_stock).unwrap();
        let mut d = controller_dev(f, &img, 109);
        d.flash[c::BANK_B as usize..][..f.c_stock.len()].fill(0);
        vec![d]
    });
    e.store.save("controller", &e.flash(0)).unwrap();
    let err = flow::change(&e.ctx(true), Kind::Controller, Goal::RestoreOriginal, true, None).unwrap_err();
    assert!(matches!(err, Error::NeedStock { .. }), "{err:?}");
    // A wrong download is not accepted.
    let mut bad = e.f.c_stock.clone();
    bad[0] ^= 1;
    assert!(matches!(
        flow::change(&e.ctx(true), Kind::Controller, Goal::RestoreOriginal, true, Some(&bad)).unwrap_err(),
        Error::NeedStock { .. }
    ));
    let r = flow::change(&e.ctx(true), Kind::Controller, Goal::RestoreOriginal, true, Some(&e.f.c_stock)).unwrap();
    assert!(r.wrote);
    assert_eq!(&e.flash(0)[c::BASE as usize..c::APP_END as usize], &padded(&e.f.c_stock, c::APP_SIZE)[..]);
}

#[test]
fn unknown_controller_firmware_needs_version_109() {
    let unknown = rnd(9, 0x12400);
    for (version, ok) in [(109, true), (108, false), (0, false), (0xFF, false)] {
        let e = env("c-unknown", |f| vec![controller_dev(f, &unknown, version)]);
        e.store.save("controller", &e.flash(0)).unwrap();
        let r = flow::change(&e.ctx(true), Kind::Controller, Goal::Install, false, None);
        assert_eq!(r.is_ok(), ok, "version {version}: {r:?}");
    }
}

#[test]
fn failure_before_the_erase_restarts_the_device_and_after_it_does_not() {
    let e = env("c-stage", |f| {
        let mut d = controller_dev(f, &f.c_stock, 109);
        d.stage_on_boot = true; // an update appears staged only once the bootloader runs
        vec![d]
    });
    e.store.save("controller", &e.flash(0)).unwrap();
    let before = e.flash(0);
    assert!(msg(flow::change(&e.ctx(true), Kind::Controller, Goal::Install, true, None).unwrap_err()).contains("staged"));
    assert_eq!(e.mode(0), SMode::App, "started again");
    assert_eq!(&e.flash(0)[c::BASE as usize..c::APP_END as usize], &before[c::BASE as usize..c::APP_END as usize], "nothing erased");

    let e = env("c-corrupt", |f| vec![controller_dev(f, &f.c_stock, 109)]);
    e.store.save("controller", &e.flash(0)).unwrap();
    e.with(0, |d| d.corrupt_write = true);
    let err = msg(flow::change(&e.ctx(true), Kind::Controller, Goal::Install, true, None).unwrap_err());
    assert!(err.contains("doesn't match") && err.contains("Restore"), "{err}");
    assert_eq!(e.mode(0), SMode::Boot, "stays in update mode, where Restore works");
}

#[test]
fn dongle_install_writes_header_last_and_restores() {
    let e = env("d-install", |f| vec![dongle_dev(&f.d_stock)]);
    let path = flow::backup(&e.ctx(true), Kind::Dongle).unwrap();
    assert_eq!(std::fs::read(path).unwrap(), e.flash(0));
    let before = e.flash(0);
    let want = e.f.patches.dongle.apply(d::BASE, &e.f.d_stock).unwrap();

    let r = flow::change(&e.ctx(true), Kind::Dongle, Goal::Install, true, None).unwrap();
    assert!(r.wrote, "{}", r.message);
    let after = e.flash(0);
    assert_eq!(&after[d::BASE as usize..d::END as usize], &want[..]);
    assert_eq!(&after[..d::BASE as usize], &before[..d::BASE as usize]);
    assert_eq!(&after[d::END as usize..], &before[d::END as usize..]);
    e.with(0, |dev| {
        let last = *dev.writes.last().unwrap();
        assert_eq!(last, (d::BASE, crate::proto::CHUNK), "the app header goes last");
        assert!(dev.writes.iter().all(|(a, n)| *a >= d::BASE && a + *n as u32 <= d::END));
    });
    assert_eq!(e.mode(0), SMode::App);

    let r = flow::change(&e.ctx(true), Kind::Dongle, Goal::RestoreOriginal, true, None).unwrap();
    assert!(r.wrote);
    assert_eq!(&e.flash(0)[d::BASE as usize..d::END as usize], &e.f.d_stock[..]);
}

#[test]
fn dongle_refuses_unknown_firmware_and_interrupted_write_stays_in_update_mode() {
    let e = env("d-unknown", |_| vec![dongle_dev(&rnd(8, d::SIZE))]);
    flow::backup(&e.ctx(true), Kind::Dongle).unwrap();
    assert!(flow::change(&e.ctx(true), Kind::Dongle, Goal::Install, false, None).is_err());

    let e = env("d-corrupt", |f| vec![dongle_dev(&f.d_stock)]);
    flow::backup(&e.ctx(true), Kind::Dongle).unwrap();
    e.with(0, |d| d.corrupt_write = true);
    let err = msg(flow::change(&e.ctx(true), Kind::Dongle, Goal::Install, true, None).unwrap_err());
    assert!(err.contains("update mode"), "{err}");
    assert_eq!(e.mode(0), SMode::Boot);
}

#[test]
fn builtin_patches_are_wired() {
    let p = Patches::builtin();
    assert_eq!(p.controller.size, c::APP_SIZE);
    assert_eq!(p.dongle.size, d::SIZE);
    let _: &Patch = &patch::controller();
}

#[test]
fn a_confirmed_write_only_reaches_the_unit_that_was_checked() {
    let e = env("c-unit-bind", |f| vec![controller_dev(f, &f.c_stock, 109)]);
    e.store.save("controller", &e.flash(0)).unwrap();
    let checked = flow::change(&e.ctx(true), Kind::Controller, Goal::Install, false, None).unwrap();
    assert!(checked.pending);
    // Another controller (own address, own valid backup) is connected by the time the write is confirmed.
    e.with(0, |d| d.flash[c::MAC_SECTOR as usize + 8] ^= 1);
    e.store.save("controller", &e.flash(0)).unwrap();
    let before = e.flash(0);
    let err = flow::change_for(
        &e.ctx(true),
        Kind::Controller,
        Goal::Install,
        true,
        None,
        &Expect { unit: Some(checked.unit), ..Default::default() },
    )
    .unwrap_err();
    assert!(msg(err).contains("isn't the one that was checked"));
    assert_eq!(e.flash(0), before);
    assert_eq!(e.mode(0), SMode::App);
    // The unit that was checked is accepted.
    let again = flow::change(&e.ctx(true), Kind::Controller, Goal::Install, false, None).unwrap();
    assert!(
        flow::change_for(
            &e.ctx(true),
            Kind::Controller,
            Goal::Install,
            true,
            None,
            &Expect { unit: Some(again.unit), target: Some(again.target) }
        )
        .unwrap()
        .wrote
    );
}

#[test]
fn another_unit_in_update_mode_is_left_alone_and_not_restarted() {
    let e = env("c-swap", |f| vec![controller_dev(f, &f.c_stock, 109)]);
    e.store.save("controller", &e.flash(0)).unwrap();
    let mut other = e.flash(0);
    other[c::MAC_SECTOR as usize + 8] ^= 1; // another controller, same stock firmware
    let backup_of_other = other.clone();
    e.store.save("controller", &backup_of_other).unwrap();
    e.with(0, |d| d.swap_on_boot = Some(other.clone()));
    let err = msg(flow::change(&e.ctx(true), Kind::Controller, Goal::Install, true, None).unwrap_err());
    assert!(err.contains("isn't the controller that was checked"), "{err}");
    assert_eq!(e.flash(0), other, "nothing erased or written");
    assert_eq!(e.mode(0), SMode::Boot, "the other unit's bootloader is not restarted");
}

#[test]
fn backups_are_never_overwritten() {
    let e = env("store", |_| vec![]);
    let a = e.store.save("controller", b"one").unwrap();
    let b = e.store.save("controller", b"two").unwrap();
    assert_ne!(a, b);
    assert_eq!(std::fs::read(a).unwrap(), b"one");
}

#[test]
fn a_replacement_unit_that_fails_planning_is_not_restarted_either() {
    // The unit that takes the checked one's place in update mode has no backup at all, so planning would fail for it.
    let e = env("c-swap-nobackup", |f| vec![controller_dev(f, &f.c_stock, 109)]);
    e.store.save("controller", &e.flash(0)).unwrap();
    let mut other = e.flash(0);
    other[c::MAC_SECTOR as usize + 8] ^= 1;
    e.with(0, |d| d.swap_on_boot = Some(other.clone()));
    assert!(flow::change(&e.ctx(true), Kind::Controller, Goal::Install, true, None).is_err());
    assert_eq!(e.flash(0), other);
    assert_eq!(e.mode(0), SMode::Boot, "an unverified bootloader is left as it is");
}

#[test]
fn a_confirmed_restore_writes_only_the_image_that_was_shown() {
    let e = env("c-shown", |f| vec![controller_dev(f, &f.c_stock, 109)]);
    e.store.save("controller", &e.flash(0)).unwrap();
    let shown = flow::change(&e.ctx(true), Kind::Controller, Goal::Install, false, None).unwrap();
    // A different (newer) backup appears before the write is confirmed; "latest backup" would now mean something else.
    let hand_edited = {
        let mut b = e.flash(0);
        b[c::BASE as usize + 1000] ^= 0x01;
        b
    };
    e.store.save("controller", &hand_edited).unwrap();
    let before = e.flash(0);
    let r = flow::change_for(&e.ctx(true), Kind::Controller, Goal::RestoreBackup, false, None, &Expect::default()).unwrap();
    assert_ne!(r.target, shown.target);
    let err = flow::change_for(
        &e.ctx(true),
        Kind::Controller,
        Goal::RestoreBackup,
        true,
        None,
        &Expect { target: Some(shown.target), ..Default::default() },
    )
    .unwrap_err();
    assert!(msg(err).contains("not the one that was shown"));
    assert_eq!(e.flash(0), before);
}

#[test]
fn only_finished_backups_with_a_recorded_hash_are_eligible() {
    let e = env("store-ledger", |_| vec![]);
    let good = e.store.save("dongle", &[7u8; 16]).unwrap();
    // A file dropped in by hand, with no hash recorded, and a half-written one: neither is a backup.
    std::fs::write(e.store.dir().join("dongle-1-00.bin"), [8u8; 16]).unwrap();
    std::fs::write(e.store.dir().join(".dongle-2-00.bin.part"), [9u8; 16]).unwrap();
    let listed: Vec<_> = e.store.list("dongle", 16).into_iter().map(|b| b.path).collect();
    assert_eq!(listed, vec![good]);
}

#[test]
fn backup_uses_a_single_handle_for_the_check_and_the_reads() {
    let e = env("d-one-handle", |f| vec![dongle_dev(&f.d_stock)]);
    flow::backup(&e.ctx(true), Kind::Dongle).unwrap();
    assert_eq!(e.with(0, |d| d.opens), 1, "identification and both reads must share the handle that was checked");
}

#[test]
fn a_partial_ledger_line_does_not_spoil_the_next_record() {
    let e = env("store-partial", |_| vec![]);
    let first = e.store.save("dongle", &[1u8; 16]).unwrap();
    // A disk-full append once left half a record without its newline.
    let sums = e.store.dir().join("SHA256SUMS");
    let mut text = std::fs::read_to_string(&sums).unwrap();
    text.push_str("deadbeef  dongle-9-00.b");
    std::fs::write(&sums, text).unwrap();
    let second = e.store.save("dongle", &[2u8; 16]).unwrap();
    let listed: Vec<_> = e.store.list("dongle", 16).into_iter().map(|b| b.path).collect();
    assert_eq!(listed, vec![second, first]);
}

#[test]
fn a_relative_store_path_saves() {
    let dir = std::path::PathBuf::from(format!("bd2c-test-rel-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let store = Store::new(dir.clone());
    let saved = store.save("controller", b"x").unwrap();
    assert!(saved.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn operations_are_logged_next_to_the_backups() {
    let e = env("log", |f| vec![dongle_dev(&f.d_stock)]);
    flow::backup(&e.ctx(true), Kind::Dongle).unwrap();
    let _ = flow::change(&e.ctx(true), Kind::Controller, Goal::Install, false, None); // refused: wrong kind
    let log = std::fs::read_to_string(e.store.dir().join("operations.log")).unwrap();
    assert!(log.contains("backup dongle ok: dongle-") && log.contains("check controller Install refused or failed"), "{log}");
    assert_eq!(log.lines().count(), 2);
}
