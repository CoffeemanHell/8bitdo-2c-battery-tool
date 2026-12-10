//! The operations: scan (read-only), backup, install, restore. Every write goes through the same checks, in this order:
//! the disclaimer is accepted; exactly one supported device is connected and it is the one asked for (never a dongle with
//! a controller connected through it); a backup of that very unit exists; no firmware update is staged; the firmware is
//! one this app knows (or, for the controller, reports version 1.09); the target image is checked by hash. Then the device
//! is put in update mode and the checks run again there, before anything is erased. Only bank A is ever written: never
//! the bootloader, the update record, bank B, the address or the calibration. After writing, bank A is read back and compared.

use crate::device::{self, Found, Mode};
use crate::error::{bail, Error, Result};
use crate::layout::{controller as c, dongle as d, SECTOR};
use crate::patch::{self, sha256, Patch};
use crate::proto::{app, boot, Channel, Progress, CHUNK};
use crate::store::{Backup, Store};
use crate::transport::Backend;
use std::time::{Duration, Instant};

pub use crate::proto::boot::Kind;

pub struct Patches {
    pub controller: Patch,
    pub dongle: Patch,
}

impl Patches {
    pub fn builtin() -> Patches {
        Patches { controller: patch::controller(), dongle: patch::dongle() }
    }
}

pub struct Ctx<'a> {
    pub backend: &'a dyn Backend,
    pub store: &'a Store,
    pub patches: &'a Patches,
    pub progress: Progress<'a>,
    /// The user has accepted the disclaimer. Nothing is written without it.
    pub accepted: bool,
    /// How often to look again while a device restarts.
    pub step: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FwState {
    /// 8BitDo's original firmware, by hash.
    Stock,
    /// This app's battery firmware, by hash.
    Battery,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Goal {
    Install,
    /// 8BitDo's original firmware.
    RestoreOriginal,
    /// The newest backup of this unit whose firmware the app recognises.
    RestoreBackup,
}

#[derive(Debug, Clone)]
pub struct Status {
    pub kind: Option<Kind>,
    pub mode: Mode,
    pub state: Option<FwState>,
    /// Firmware version times 100 (109 = 1.09), from the update record.
    pub version: Option<u8>,
    pub staged_update: bool,
    /// How many backups of this very unit are stored.
    pub backups: usize,
    pub note: String,
}

#[derive(Debug, Clone)]
pub struct Report {
    pub wrote: bool,
    /// A check found something to write: the same call with `write` set would change the device.
    pub pending: bool,
    /// SHA-256 of what identifies the unit that was checked (bootloader and address/calibration). Pass it back as
    /// `expect_unit` so a confirmed write can only reach that very unit.
    pub unit: [u8; 32],
    /// SHA-256 of the image a write would put in bank A. Pass it back as `expect.target` so a confirmed write can only
    /// put the image that was shown (a newer backup could otherwise change what "restore latest backup" restores).
    pub target: [u8; 32],
    pub message: String,
}

/// What a caller already showed the user: a write that does not match is refused.
#[derive(Debug, Clone, Copy, Default)]
pub struct Expect {
    pub unit: Option<[u8; 32]>,
    pub target: Option<[u8; 32]>,
}

const DONGLE_ALONE: &str = "This is the 2.4 GHz dongle with the controller connected through it. To change the dongle, turn the controller off. Nothing was written.";
const CONTROLLER_INTERRUPTED: &str = "The controller may not start until this is finished. Use Restore: the bootloader (update mode) is untouched, so it always works. Hold Home for about 12 seconds with the cable out to leave update mode.";
const DONGLE_INTERRUPTED: &str =
    "The dongle may stay in update mode until this is finished. Use Restore: the bootloader is untouched, so it always works.";

fn name(k: Kind) -> &'static str {
    match k {
        Kind::Controller => "controller",
        Kind::Dongle => "dongle",
    }
}

fn flash_size(k: Kind) -> usize {
    match k {
        Kind::Controller => c::FLASH_SIZE,
        Kind::Dongle => d::FLASH_SIZE,
    }
}

fn bank(k: Kind) -> (u32, usize) {
    match k {
        Kind::Controller => (c::BASE, c::APP_SIZE),
        Kind::Dongle => (d::BASE, d::SIZE),
    }
}

fn patch_of<'a>(ctx: &Ctx<'a>, k: Kind) -> &'a Patch {
    match k {
        Kind::Controller => &ctx.patches.controller,
        Kind::Dongle => &ctx.patches.dongle,
    }
}

// ---------------------------------------------------------------- reading

struct Dev {
    ch: Box<dyn Channel>,
    boot: bool,
}

impl Dev {
    fn open(ctx: &Ctx, f: &Found) -> Result<Dev> {
        let boot = f.mode == Mode::Boot;
        let mut ch = ctx.backend.open(&f.info, if boot { 0 } else { 0x81 })?;
        // Reads from a controller by cable work only once its update channel is open.
        if f.mode == Mode::Cable && !app::open_session(&mut *ch) {
            bail!("The controller isn't answering. Unplug it, plug it back in and try again.");
        }
        Ok(Dev { ch, boot })
    }

    fn read(&mut self, ctx: &Ctx, addr: u32, n: usize, label: &str) -> Result<Vec<u8>> {
        if self.boot {
            boot::read(&mut *self.ch, addr, n, Some(ctx.progress), label)
        } else {
            app::read_range(&mut *self.ch, addr, n, Some(ctx.progress), label)
        }
    }
}

struct Ident {
    kind: Kind,
    /// A dongle with a controller connected through it.
    paired: bool,
}

/// What a found device is. By cable, a paired dongle has the controller's USB ID, but its 0x10000 is blank.
fn identify(f: &Found, dev: &mut Dev) -> Result<Ident> {
    match f.mode {
        Mode::Dongle => Ok(Ident { kind: Kind::Dongle, paired: false }),
        Mode::DonglePaired => Ok(Ident { kind: Kind::Dongle, paired: true }),
        Mode::Boot => match boot::kind(&mut *dev.ch)? {
            Some(kind) => Ok(Ident { kind, paired: false }),
            None => bail!("The device in update mode can't be identified, so nothing was written to it."),
        },
        Mode::Cable => match app::read(&mut *dev.ch, 0x10000, 16, 3) {
            None => bail!("The controller isn't answering. Unplug it, plug it back in and try again."),
            Some(h) if h == [0xFF; 16] => Ok(Ident { kind: Kind::Dongle, paired: true }),
            Some(_) => Ok(Ident { kind: Kind::Controller, paired: false }),
        },
    }
}

/// What tells one unit from another, plus what the checks need.
struct Snapshot {
    /// controller: bootloader + address sector; dongle: bootloader + calibration bytes.
    unit: Vec<u8>,
    record: Vec<u8>,
    bank: Vec<u8>,
}

fn read_unit(ctx: &Ctx, dev: &mut Dev, k: Kind) -> Result<Vec<u8>> {
    let mut unit = dev.read(ctx, 0, c::BOOT_END as usize, "unit")?;
    match k {
        Kind::Controller => unit.extend(dev.read(ctx, c::MAC_SECTOR, SECTOR as usize, "unit")?),
        Kind::Dongle => unit.extend(dev.read(ctx, d::CAL, d::CAL_LEN, "unit")?),
    }
    Ok(unit)
}

fn snapshot(ctx: &Ctx, dev: &mut Dev, k: Kind) -> Result<Snapshot> {
    let (base, size) = bank(k);
    let unit = read_unit(ctx, dev, k)?;
    let record = match k {
        Kind::Controller => dev.read(ctx, c::UPDATE_RECORD, 0x24, "record")?,
        Kind::Dongle => dev.read(ctx, d::RECORD, 0x24, "record")?,
    };
    Ok(Snapshot { unit, record, bank: dev.read(ctx, base, size, "read")? })
}

/// Pairing again adds one to the 24-bit address at the start of the sector, so only that may differ.
fn same_address(a: &[u8], b: &[u8]) -> bool {
    let n = |x: &[u8]| i64::from(x[0]) | i64::from(x[1]) << 8 | i64::from(x[2]) << 16;
    (n(a) - n(b)).abs() <= 0x1000 && a[3..6] == b[3..6] && a[7..] == b[7..]
}

fn same_unit(k: Kind, unit: &[u8], backup: &[u8]) -> bool {
    let boot_end = c::BOOT_END as usize;
    if backup.len() != flash_size(k) || backup[..boot_end] != unit[..boot_end] {
        return false;
    }
    match k {
        Kind::Controller => {
            let m = c::MAC_SECTOR as usize;
            same_address(&backup[m..m + SECTOR as usize], &unit[boot_end..])
        }
        Kind::Dongle => backup[d::CAL as usize..d::CAL as usize + d::CAL_LEN] == unit[boot_end..],
    }
}

fn unit_backups(ctx: &Ctx, k: Kind, unit: &[u8]) -> Vec<Backup> {
    ctx.store.list(name(k), flash_size(k)).into_iter().filter(|b| same_unit(k, unit, &b.data)).collect()
}

/// A staged update would replace what is written at the next start.
fn staged(k: Kind, r: &[u8]) -> bool {
    match k {
        Kind::Controller => [&r[0x18..0x1C], &r[0x20..0x24]].iter().any(|f| **f != [0; 4] && **f != [0xFF; 4]),
        Kind::Dongle => {
            r[0x18..0x1C] == 0xAEB14D6Cu32.to_le_bytes() && (1..=0x3EFFF).contains(&u32::from_le_bytes(r[0x20..0x24].try_into().unwrap()))
        }
    }
}

fn version(record: &[u8]) -> Option<u8> {
    Some(record[0x0C]).filter(|v| *v != 0 && *v != 0xFF)
}

fn classify(p: &Patch, bank: &[u8]) -> FwState {
    if bank.len() != p.size {
        FwState::Unknown
    } else if sha256(bank) == p.result_sha {
        FwState::Battery
    } else if sha256(&bank[..p.base_len]) == p.base_sha && bank[p.base_len..].iter().all(|b| *b == 0xFF) {
        FwState::Stock
    } else {
        FwState::Unknown
    }
}

/// The original firmware, from the device itself or from any stored backup (bank A, or bank B for the controller).
fn find_stock(p: &Patch, k: Kind, cur: &[u8], backups: &[Backup]) -> Option<Vec<u8>> {
    let stock_in = |b: &[u8]| (b.len() >= p.base_len && sha256(&b[..p.base_len]) == p.base_sha).then(|| b[..p.base_len].to_vec());
    let (base, size) = bank(k);
    if classify(p, cur) == FwState::Stock {
        return stock_in(cur);
    }
    backups.iter().find_map(|b| {
        stock_in(&b.data[base as usize..base as usize + size])
            .or_else(|| (k == Kind::Controller).then(|| stock_in(&b.data[c::BANK_B as usize..])).flatten())
    })
}

fn describe(s: FwState) -> &'static str {
    match s {
        FwState::Stock => "8BitDo's original firmware",
        FwState::Battery => "the battery firmware",
        FwState::Unknown => "firmware this app doesn't recognise",
    }
}

fn diff_bytes(a: &[u8], b: &[u8]) -> usize {
    a.iter().zip(b).filter(|(x, y)| x != y).count()
}

// ---------------------------------------------------------------- finding the one device

fn wait_for(ctx: &Ctx, seconds: u64, pred: &dyn Fn(&[Found]) -> Option<Found>) -> Result<Option<Found>> {
    let end = Instant::now() + Duration::from_secs(seconds);
    loop {
        if let Some(f) = pred(&device::find(ctx.backend)?) {
            return Ok(Some(f));
        }
        if Instant::now() >= end {
            return Ok(None);
        }
        std::thread::sleep(ctx.step);
    }
}

/// Exactly one supported device must be connected: with two, a write could reach the wrong one.
fn only_device(ctx: &Ctx) -> Result<Found> {
    let mut all = device::find(ctx.backend)?;
    match all.len() {
        0 => bail!("No controller or dongle found. Connect the controller by USB cable, or the dongle on its own with the controller off."),
        1 => Ok(all.remove(0)),
        _ => bail!("More than one controller or dongle is connected. Connect only the one you want to change, so nothing can reach the wrong device."),
    }
}

/// The one connected device, opened once: the same handle is used to identify it and for everything that follows.
fn target_device(ctx: &Ctx, want: Kind) -> Result<(Found, Dev)> {
    let f = only_device(ctx)?;
    let mut dev = Dev::open(ctx, &f)?;
    let id = identify(&f, &mut dev)?;
    if id.paired {
        bail!("{DONGLE_ALONE}");
    }
    if id.kind != want {
        bail!("The connected device is the {}, not the {}. Nothing was done.", name(id.kind), name(want));
    }
    Ok((f, dev))
}

// ---------------------------------------------------------------- scan

pub fn scan(ctx: &Ctx) -> Result<Vec<Status>> {
    let mut out = vec![];
    for f in device::find(ctx.backend)? {
        let mut dev = match Dev::open(ctx, &f) {
            Ok(d) => d,
            Err(e) => {
                out.push(Status {
                    kind: None,
                    mode: f.mode,
                    state: None,
                    version: None,
                    staged_update: false,
                    backups: 0,
                    note: e.to_string(),
                });
                continue;
            }
        };
        let id = match identify(&f, &mut dev) {
            Ok(i) => i,
            Err(e) => {
                out.push(Status {
                    kind: None,
                    mode: f.mode,
                    state: None,
                    version: None,
                    staged_update: false,
                    backups: 0,
                    note: e.to_string(),
                });
                continue;
            }
        };
        if id.paired {
            out.push(Status {
                kind: Some(Kind::Dongle),
                mode: Mode::DonglePaired,
                state: None,
                version: None,
                staged_update: false,
                backups: 0,
                note: DONGLE_ALONE.into(),
            });
            continue;
        }
        let snap = snapshot(ctx, &mut dev, id.kind)?;
        let state = classify(patch_of(ctx, id.kind), &snap.bank);
        out.push(Status {
            kind: Some(id.kind),
            mode: f.mode,
            state: Some(state),
            version: version(&snap.record),
            staged_update: staged(id.kind, &snap.record),
            backups: unit_backups(ctx, id.kind, &snap.unit).len(),
            note: format!("Running {}.", describe(state)),
        });
    }
    Ok(out)
}

// ---------------------------------------------------------------- backup

/// The whole flash, read twice and compared, kept in the store. Read-only: the device is left as it is.
pub fn backup(ctx: &Ctx, k: Kind) -> Result<std::path::PathBuf> {
    backup_image(ctx, k).map(|(path, _)| path)
}

/// `backup`, and the image that was saved.
fn backup_image(ctx: &Ctx, k: Kind) -> Result<(std::path::PathBuf, Vec<u8>)> {
    let r = read_flash(ctx, k).and_then(|img| Ok((ctx.store.save(name(k), &img)?, img)));
    match &r {
        Ok((p, _)) => ctx.store.log(&format!(
            "backup {} ok: {}",
            name(k),
            p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
        )),
        Err(e) => ctx.store.log(&format!("backup {} failed: {e}", name(k))),
    }
    r
}

/// A backup taken by `ensure_backup`.
pub struct Saved {
    pub path: std::path::PathBuf,
    /// The firmware it holds isn't one the app recognises: the raw image is kept, but "restore latest backup" skips it.
    /// "Restore original" can still get the device back to stock, but only if an original image is available
    /// (on the device, in a backup, or for the controller by download).
    pub unrecognised: bool,
}

impl Saved {
    /// One line for the user: where it went, and what it can and cannot be used for.
    pub fn note(&self) -> String {
        let extra = if self.unrecognised {
            " Its firmware isn't one this app recognises: the image is kept, but Restore latest backup won't restore it. Restore original firmware works only if an original image is available (in a backup, or for the controller by download)."
        } else {
            ""
        };
        format!("Backed up this device first: {}.{extra}", self.path.display())
    }
}

/// `ensure_backup` for a goal. Restoring a backup is the way out of trouble, so there a failed backup doesn't stop it.
pub fn ensure_backup_for(ctx: &Ctx, k: Kind, goal: Goal) -> Result<Option<Saved>> {
    let r = ensure_backup(ctx, k);
    if goal == Goal::RestoreBackup {
        Ok(r.unwrap_or(None))
    } else {
        r
    }
}

/// The backup a write needs, taken when the unit has none, or when it runs firmware this app doesn't recognise (an
/// older backup doesn't hold that image, and an identical one isn't saved twice). A unit with a backup and recognised firmware gets no extra copy.
/// `None`: nothing was taken, either because one exists, an update is staged, or there isn't exactly one device of
/// this kind (the checks that follow say why).
pub fn ensure_backup(ctx: &Ctx, k: Kind) -> Result<Option<Saved>> {
    let all = scan(ctx)?;
    let [s] = all.as_slice() else { return Ok(None) };
    // A staged update is refused by the checks that follow: no image is exported for an operation that cannot go ahead.
    if s.kind != Some(k) || s.staged_update || (s.backups > 0 && s.state != Some(FwState::Unknown)) {
        return Ok(None);
    }
    if s.backups > 0 {
        // Unrecognised firmware with an older backup: one pass over bank A, saved only if no backup holds that bank already.
        let (base, size) = bank(k);
        let (_, mut dev) = target_device(ctx, k)?;
        let cur = dev.read(ctx, base, size, "read")?;
        let (lo, hi) = (base as usize, base as usize + size);
        if ctx.store.list(name(k), flash_size(k)).iter().any(|b| b.data[lo..hi] == cur[..]) {
            return Ok(None);
        }
    }
    // Classified from the image that was saved, not from the earlier scan (the unit could have been swapped).
    let (path, img) = backup_image(ctx, k)?;
    let (base, size) = bank(k);
    let unrecognised = classify(patch_of(ctx, k), &img[base as usize..base as usize + size]) == FwState::Unknown;
    Ok(Some(Saved { path, unrecognised }))
}

fn read_flash(ctx: &Ctx, k: Kind) -> Result<Vec<u8>> {
    let (_, mut dev) = target_device(ctx, k)?;
    let n = flash_size(k);
    let a = dev.read(ctx, 0, n, "backup pass 1")?;
    let b = dev.read(ctx, 0, n, "backup pass 2")?;
    if a != b {
        bail!("The two reads of the {}'s memory differ, so nothing was saved. Try again with another cable or USB port.", name(k));
    }
    Ok(a)
}

// ---------------------------------------------------------------- change (install / restore)

struct Plan {
    target: Vec<u8>,
    cur: Vec<u8>,
    unit: Vec<u8>,
    summary: String,
}

/// All checks and the target image, from what the device holds right now. Run once through the update channel (or the
/// idle dongle) and again in update mode, right before the write.
fn plan(ctx: &Ctx, dev: &mut Dev, k: Kind, goal: Goal, given_stock: Option<&[u8]>) -> Result<Plan> {
    let p = patch_of(ctx, k);
    let snap = snapshot(ctx, dev, k)?;
    let backups = unit_backups(ctx, k, &snap.unit);
    if staged(k, &snap.record) {
        bail!("A firmware update is staged on this {}, and it would replace the new firmware at the next start. Start it normally once, unplug it, plug it back in and try again. Nothing was written.", name(k));
    }
    if backups.is_empty() {
        bail!(
            "There's no backup of this {}. Check again with it connected on its own: the app takes the backup first. Nothing was written.",
            name(k)
        );
    }
    let state = classify(p, &snap.bank);
    // Firmware this app doesn't know is replaced only if the controller says it is 1.09; never another version.
    if state == FwState::Unknown && k == Kind::Controller && goal != Goal::RestoreBackup {
        match version(&snap.record) {
            Some(c::SUPPORTED_VERSION) => {}
            Some(v) => bail!("This controller has firmware {:.2}, and this app only supports 1.09. Update it with 8BitDo's own updater first. Nothing was written.", f64::from(v) / 100.0),
            None => bail!("This controller's firmware isn't recognised and its version can't be identified, so nothing was written. Restoring your own backup still works."),
        }
    }
    if state == FwState::Unknown && k == Kind::Dongle && goal == Goal::Install {
        bail!("The dongle isn't running 8BitDo's original firmware 1.03 or this app's firmware, so nothing was written. Restore the original first.");
    }
    let stock = || -> Result<Vec<u8>> {
        if let Some(s) = given_stock.filter(|s| s.len() == p.base_len && sha256(s) == p.base_sha) {
            return Ok(s.to_vec());
        }
        find_stock(p, k, &snap.bank, &backups).ok_or(if k == Kind::Controller {
            Error::NeedStock { unit: sha256(&snap.unit) }
        } else {
            Error::msg("No copy of 8BitDo's original dongle firmware 1.03 is available (the dongle and its backups don't hold it), so nothing was prepared.")
        })
    };
    let (target, what) = match goal {
        Goal::Install => (p.apply(bank(k).0, &stock()?)?, format!("This installs the battery firmware on the {}.", name(k))),
        Goal::RestoreOriginal => {
            let mut t = stock()?;
            t.resize(p.size, 0xFF);
            (t, format!("This installs 8BitDo's original firmware on the {}.", name(k)))
        }
        Goal::RestoreBackup => {
            let (base, size) = bank(k);
            let b = backups.iter().find(|b| classify(p, &b.data[base as usize..base as usize + size]) != FwState::Unknown);
            let Some(b) = b else {
                bail!("None of this {}'s backups holds firmware this app recognises, so nothing was written. You can restore the original firmware instead.", name(k));
            };
            let file = b.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            (b.data[base as usize..base as usize + size].to_vec(), format!("This restores the {}'s backup {file}.", name(k)))
        }
    };
    let n = diff_bytes(&snap.bank, &target);
    let summary = format!(
        "{what} It changes {n} byte{} of the firmware (bank A only); the {} was running {}.",
        if n == 1 { "" } else { "s" },
        name(k),
        describe(state)
    );
    Ok(Plan { target, cur: snap.bank, unit: snap.unit, summary })
}

/// Install the battery firmware, or restore. Without `write` it only checks and says what it would do.
/// `stock` is the original controller firmware if the caller downloaded it (see `fetch`).
pub fn change(ctx: &Ctx, k: Kind, goal: Goal, write: bool, stock: Option<&[u8]>) -> Result<Report> {
    change_for(ctx, k, goal, write, stock, &Expect::default())
}

/// `change`, but the connected unit and the image to write must be the ones the caller already showed (`expect`, from an
/// earlier `Report`): anything else is refused before the device is touched.
pub fn change_for(ctx: &Ctx, k: Kind, goal: Goal, write: bool, stock: Option<&[u8]>, expect: &Expect) -> Result<Report> {
    let r = change_inner(ctx, k, goal, write, stock, expect);
    let what = format!("{} {} {goal:?}", if write { "write" } else { "check" }, name(k));
    match &r {
        Ok(rep) => ctx.store.log(&format!("{what} ok: {}", rep.message)),
        Err(e) => ctx.store.log(&format!("{what} refused or failed: {e}")),
    }
    r
}

fn change_inner(ctx: &Ctx, k: Kind, goal: Goal, write: bool, stock: Option<&[u8]>, expect: &Expect) -> Result<Report> {
    if write && !ctx.accepted {
        bail!("Accept the disclaimer first. Nothing was written.");
    }
    let (f, mut dev) = target_device(ctx, k)?;
    let first = plan(ctx, &mut dev, k, goal, stock)?;
    let (unit, target) = (sha256(&first.unit), sha256(&first.target));
    if expect.unit.is_some_and(|e| e != unit) {
        bail!("The connected {} isn't the one that was checked, so nothing was written. Check again.", name(k));
    }
    if expect.target.is_some_and(|e| e != target) {
        bail!("The firmware to write is not the one that was shown (a newer backup, perhaps), so nothing was written. Check again.");
    }
    if first.target == first.cur {
        return Ok(Report {
            wrote: false,
            pending: false,
            unit,
            target,
            message: format!("The {} already has this firmware, so nothing was written.", name(k)),
        });
    }
    if !write {
        return Ok(Report {
            wrote: false,
            pending: true,
            unit,
            target,
            message: format!("Checked. {} Nothing was written yet.", first.summary),
        });
    }

    // Update mode. If the device was running, it is restarted into its bootloader and the checks run again there.
    let entered = f.mode != Mode::Boot;
    let boot_found = if entered {
        app::enter_update_mode(&mut *dev.ch);
        drop(dev);
        match wait_for(ctx, 8, &|all| (all.len() == 1 && all[0].mode == Mode::Boot).then(|| all[0].clone()))? {
            Some(b) => b,
            None => bail!("The {} didn't restart into update mode, so nothing was written. Unplug it and plug it back in.", name(k)),
        }
    } else {
        drop(dev);
        f
    };
    let mut bdev = Dev::open(ctx, &boot_found)?;
    // `confirmed`: the bootloader is known to belong to the checked unit. Only such a bootloader is ever restarted as cleanup.
    let (mut erasing, mut confirmed) = (false, false);
    let result = (|| -> Result<()> {
        if boot::kind(&mut *bdev.ch)? != Some(k) {
            bail!("The device in update mode isn't the {}, so nothing was written and it was left as it is.", name(k));
        }
        // Another unit could have taken the place of the checked one while the device restarted: compare identities
        // before anything that can fail for a reason of its own (no backup, staged update, unknown firmware).
        if read_unit(ctx, &mut bdev, k)? != first.unit {
            bail!("The device in update mode isn't the {} that was checked, so nothing was written and it was left as it is.", name(k));
        }
        confirmed = true;
        let second = plan(ctx, &mut bdev, k, goal, stock)?;
        if second.target != first.target {
            bail!("The {} changed between the checks, so nothing was written. Try again.", name(k));
        }
        erasing = true;
        write_bank(ctx, &mut *bdev.ch, k, &second.target)
    })();
    // A device that entered update mode and was not touched is started again; one that failed after the erase stays
    // in update mode, where Restore works.
    if result.is_ok() || (entered && !erasing && confirmed) {
        boot::restart(&mut *bdev.ch);
    }
    drop(bdev);
    result?;
    // The write is done and verified: a failure to look for the restart must not hide that.
    let back = wait_for(ctx, 15, &|all| all.iter().find(|f| f.mode != Mode::Boot).cloned()).map(|f| f.is_some()).unwrap_or(false);
    let done = if back { "It restarted on its own." } else { "Unplug it and plug it back in." };
    Ok(Report { wrote: true, pending: false, unit, target, message: format!("{} Done and read back identically. {done}", first.summary) })
}

fn is_blank(b: &[u8]) -> bool {
    b.iter().all(|x| *x == 0xFF)
}

fn write_bank(ctx: &Ctx, ch: &mut dyn Channel, k: Kind, target: &[u8]) -> Result<()> {
    let tell = |e: Error| -> Error {
        let tail = if k == Kind::Controller { CONTROLLER_INTERRUPTED } else { DONGLE_INTERRUPTED };
        Error::msg(format!("{e}. {tail}"))
    };
    let mismatch = || {
        Error::msg(format!(
            "The firmware read back from the {} doesn't match what was written. {}",
            name(k),
            if k == Kind::Controller { CONTROLLER_INTERRUPTED } else { DONGLE_INTERRUPTED }
        ))
    };
    let (base, size) = bank(k);
    assert_eq!(target.len(), size);
    let progress = |done: usize| (ctx.progress)("write", done as u64, size as u64);
    match k {
        Kind::Controller => {
            boot::erase(ch, base, size as u32).map_err(tell)?;
            for (i, blk) in target.chunks(CHUNK).enumerate() {
                let a = base + (i * CHUNK) as u32;
                // Inside the 1.09 payload every block is written; the room past it (blank on stock) only where used.
                if a < c::BANK_A_END || !is_blank(blk) {
                    boot::write_chunk(ch, a, c::BANK_A_SIZE, blk).map_err(tell)?;
                }
                progress(i * CHUNK + blk.len());
            }
            if boot::read(ch, base, size, None, "").map_err(tell)? != target {
                return Err(mismatch());
            }
        }
        Kind::Dongle => {
            // The first CHUNK bytes hold the app header: written last, so an interrupted write leaves no valid app and
            // the bootloader stays in update mode.
            boot::erase(ch, base, size as u32).map_err(tell)?;
            for (i, blk) in target[CHUNK..].chunks(CHUNK).enumerate() {
                if !is_blank(blk) {
                    boot::write_chunk(ch, base + (CHUNK + i * CHUNK) as u32, size as u32, blk).map_err(tell)?;
                }
                progress(CHUNK + i * CHUNK + blk.len());
            }
            if boot::read(ch, base + CHUNK as u32, size - CHUNK, None, "").map_err(tell)? != target[CHUNK..] {
                return Err(mismatch());
            }
            boot::write_chunk(ch, base, size as u32, &target[..CHUNK]).map_err(tell)?;
            progress(size);
            if boot::read(ch, base, size, None, "").map_err(tell)? != target {
                return Err(mismatch());
            }
        }
    }
    Ok(())
}
