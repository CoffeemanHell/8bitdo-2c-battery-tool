//! Command line front end: the same checks as the GUI. Everything is a dry run unless `--write` is given.

use bd2c_core::flow::{self, Ctx, Expect, Goal, Kind, Patches};
use bd2c_core::patch::Patch;
use bd2c_core::store::Store;
use bd2c_core::transport::SystemBackend;
use bd2c_core::{fetch, Error};
use std::time::Duration;

const USAGE: &str = "usage:
  bd2c-cli devices
  bd2c-cli backup  <controller|dongle>      (install and restore original take one first when the unit has none)
  bd2c-cli install <controller|dongle> [--write --accept-disclaimer] [--download]
  bd2c-cli restore <controller|dongle> <original|backup> [--write --accept-disclaimer] [--download]
  bd2c-cli make-patch <controller|dongle> <base-address> <stock.bin> <patched.bin> <out.patch>   (maintainers; no device)
The device commands are a dry run (checks only) unless --write is given; make-patch writes <out.patch>
and touches no device. --download fetches 8BitDo's original controller firmware 1.09 if no copy is stored locally. Run it with one device connected: the controller by USB cable, or the
dongle alone with the controller off.";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |f: &str| args.iter().any(|a| a == f);
    let words: Vec<&str> = args.iter().map(String::as_str).filter(|a| !a.starts_with("--")).collect();
    let kind = |s: &str| match s {
        "controller" => Some(Kind::Controller),
        "dongle" => Some(Kind::Dongle),
        _ => None,
    };
    // Maintainer command: needs neither the stored backups nor the embedded patches, so it runs before they are set up.
    if let ["make-patch", k, base, stock, patched, out] = words.as_slice() {
        let r = (|| -> Result<String, Error> {
            let base = base.strip_prefix("0x").map_or(base.parse().ok(), |h| u32::from_str_radix(h, 16).ok());
            let base = base.ok_or_else(|| Error::msg(USAGE))?;
            if kind(k).is_none() {
                return Err(Error::msg(USAGE));
            }
            let read = |p: &str| std::fs::read(p).map_err(|e| Error::msg(format!("{p}: {e}")));
            let patch = Patch::diff(k, base, &read(stock)?, &read(patched)?)?;
            std::fs::write(out, patch.to_text()).map_err(|e| Error::msg(format!("{out}: {e}")))?;
            Ok(format!("{out}: {} edits", patch.edits.len()))
        })();
        match r {
            Ok(m) => println!("{m}"),
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
        return;
    }
    let store = Store::default_location();
    let patches = Patches::builtin();
    let progress = |label: &str, done: u64, total: u64| eprint!("\r{label:<16} {:>3}%", done * 100 / total.max(1));
    let ctx = Ctx {
        backend: &SystemBackend,
        store: &store,
        patches: &patches,
        progress: &progress,
        accepted: flag("--accept-disclaimer"),
        step: Duration::from_millis(300),
    };
    let run = || -> Result<String, Error> {
        match words.as_slice() {
            ["devices"] => {
                let all = flow::scan(&ctx)?;
                if all.is_empty() {
                    return Ok("No controller or dongle found.".into());
                }
                Ok(all
                    .iter()
                    .map(|s| {
                        format!(
                            "{:?} ({:?}): {} Backups of this unit: {}.{}",
                            s.kind,
                            s.mode,
                            s.note,
                            s.backups,
                            if s.staged_update { " An update is staged." } else { "" }
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n"))
            }
            ["backup", k] if kind(k).is_some() => flow::backup(&ctx, kind(k).unwrap()).map(|p| format!("Saved {}", p.display())),
            [verb @ ("install" | "restore"), k, rest @ ..] if kind(k).is_some() => {
                let k = kind(k).unwrap();
                let goal = match (*verb, rest) {
                    ("install", []) => Goal::Install,
                    ("restore", ["original"]) => Goal::RestoreOriginal,
                    ("restore", ["backup"]) => Goal::RestoreBackup,
                    _ => return Err(Error::msg(USAGE)),
                };
                let write = flag("--write");
                if goal != Goal::RestoreBackup {
                    if let Some(p) = flow::ensure_backup(&ctx, k)? {
                        eprintln!("\nBacked up this device first: {}", p.display());
                    }
                }
                let mut r = flow::change(&ctx, k, goal, write, None);
                if let (Err(Error::NeedStock { unit }), true) = (&r, flag("--download")) {
                    // The retry may only reach the unit that asked for the download.
                    let expect = Expect { unit: Some(*unit), ..Default::default() };
                    eprintln!("Downloading 8BitDo's original firmware 1.09...");
                    let stock = fetch::controller_stock()?;
                    r = flow::change_for(&ctx, k, goal, write, Some(&stock), &expect);
                }
                r.map(|r| r.message)
            }
            _ => Err(Error::msg(USAGE)),
        }
    };
    match run() {
        Ok(m) => println!("\n{m}"),
        Err(e) => {
            eprintln!("\n{e}");
            std::process::exit(1);
        }
    }
}
