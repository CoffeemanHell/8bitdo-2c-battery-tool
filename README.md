# 8BitDo Ultimate 2C battery tool

A small desktop app (Rust + [GPUI](https://www.gpui.rs/), Linux and Windows) that installs custom firmware on the
**8BitDo Ultimate 2C Wireless** controller and its **2.4 GHz dongle**, so the controller's battery level reaches your
operating system as a normal HID battery (`power_supply` on Linux) when you play over the dongle.

It does that behind a set of safeguards: it refuses to write anything it hasn't checked, it works only on firmware it
recognises, and it can always put the original firmware back.

> **Use at your own risk.** No warranty. Flashing probably voids your warranty and breaks 8BitDo's own apps while the
> custom firmware is installed. This project is not affiliated with or endorsed by 8BitDo.

## What it changes

| Device | Works with | What the custom firmware does |
|---|---|---|
| Controller | firmware **1.09** | Puts the battery percentage into spare bits of the button report, and keeps the 15-minute idle shutdown working (a changing percentage used to reset the idle timer). Also includes the arithon-f toolkit tweaks it was built on (see [NOTICE](NOTICE.md)). |
| Dongle | firmware **1.03** | Reads the percentage from the radio frame and exposes it as a HID *Battery Strength* report, which the Linux kernel turns into a `power_supply` (UPower shows it). |

Not solved: the charging state is not conveyed, and Steam still shows the dongle as a wired Xbox controller without a
battery. See [docs/how-it-works.md](docs/how-it-works.md).

## Safeguards

Enforced in `bd2c-core`, not just recommended. Every write goes through these, in order:

1. The disclaimer is accepted (the GUI checkbox, or `--accept-disclaimer`). A check (dry run) needs no acceptance.
2. **Exactly one** supported device is connected, and it is the one asked for. A dongle with a controller connected
   through it is never written.
3. A **backup of that very unit** exists (same bootloader, same address/calibration). The app takes it for you when the unit has none (CLI: `backup`).
4. No firmware update is **staged** on the device (it would overwrite the new firmware at the next start).
5. The firmware on the device is one the app **recognises by SHA-256**. For an unrecognised controller it must report
   version 1.09; any other version is refused.
6. The new image is built from 8BitDo's original firmware plus the patch in `patches/` and **checked by hash**: the
   original's hash, the hash of every replaced range, and the hash of the result.
7. The device is put in update mode and **all checks run again there, before anything is erased**.
8. Only **bank A** is written, never the bootloader, the update record, bank B, the address or the calibration. The
   dongle's app header is written last. Afterwards bank A is **read back** and compared.

If a write is interrupted the device stays in update mode (the bootloader is never modified), and **Restore** works
from there. This repository contains **no 8BitDo code**: the patches hold only our new bytes and hashes of what they
replace. The original controller firmware comes from your own backup, or is downloaded from 8BitDo's update server
**only when you click Download** and only accepted if its SHA-256 matches.

The app is portable and leaves nothing behind on the system: backups and a log of every operation
(`operations.log`) are kept in a `bd2c-data/` folder **next to the program itself**, and nothing is written anywhere
else (no config, no home-directory files). Put the program in a folder you can write to; to remove everything, delete
that folder. The backups contain your controller's pairings and addresses: keep them private. (The GPU driver may keep
its own shader cache, which the app does not control.)

## Download

Builds are on the [Releases page](../../releases): every push to `main` refreshes the **Latest build** pre-release, and a tag
like `v0.1.0` publishes a normal release. Files are named `bd2c-<version or commit>-<os>-x64`: Linux `.tar.zst` (`tar --zstd -xf <file>`), Windows `.zip`. Each release
has a checksum file for them (`SHA256SUMS`, or `SHA256SUMS-<commit>` on the rolling build). Pre-releases are untagged work in progress: back up first and read the safeguards above.

## Using it

1. **Controller:** connect it by USB cable. **Dongle:** plug it in alone, with the controller turned off. Only one
   device at a time.
2. Tick the disclaimer and press **Install battery firmware**. The app backs the device up first if it has no backup,
   then *checks* and shows what it would change; **Write it** is a second, explicit click.
3. To undo: **Restore original firmware**, or **Restore latest backup**.

The command line does the same: `bd2c-cli devices`, `backup`, `install`, `restore` (dry run unless `--write`).

### Linux

Install the udev rule so your user can open the devices, then replug them:

```sh
sudo cp packaging/70-8bitdo-2c.rules /etc/udev/rules.d/
sudo udevadm control --reload && sudo udevadm trigger
```

### Windows

Windows builds come from CI. The HID access path is written for Windows but **has not been tested on real Windows
hardware yet**: use the dry-run and backup (read-only) steps first and report what you see.

## Building

Needs a current stable Rust toolchain. On Linux also: `pkg-config libudev-dev libusb-1.0-0-dev libxkbcommon-dev
libxkbcommon-x11-dev libwayland-dev libxcb1-dev libx11-xcb-dev libxcb-xkb-dev libfontconfig-dev libvulkan-dev`.

```sh
cargo test --workspace --locked      # the core is tested against a simulated device
cargo run --release -p bd2c          # the app
cargo run --release -p bd2c-cli -- devices
```

`vendor/xattr` is a one-line patch of a GPUI dependency that no longer compiles on Linux (see `Cargo.toml`).
GitHub Actions builds and tests both platforms on every push; pushing a tag like `v0.1.0` publishes a release.

## Layout

```
crates/core      protocol, patch format, safeguards, flows, simulated-device tests (no GUI)
crates/cli       command-line front end
crates/gui       the GPUI app
patches/         our firmware changes, as hashes + new bytes
firmware/        TC32 assembly sources of the changes and the scripts that build the patched images
packaging/       Linux udev rules
docs/            design and notes
```

## License

GPL-3.0-or-later, see [LICENSE](LICENSE). Credits and third-party notices are in [NOTICE](NOTICE.md).
