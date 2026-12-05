# 8BitDo Ultimate 2C battery tool

Installs custom firmware on the **8BitDo Ultimate 2C Wireless** controller (firmware 1.09) and its **2.4 GHz dongle**
(firmware 1.03), so the controller's battery level shows up in your operating system as a normal HID battery when you
play over the dongle. Linux and Windows, Rust + [GPUI](https://www.gpui.rs/). The original firmware can be put back
while you still have the backup (the dongle's original comes only from it: keep `bd2c-data/`).

> **Use at your own risk.** No warranty. Flashing probably voids your warranty and breaks 8BitDo's own apps while the
> custom firmware is installed. Not affiliated with or endorsed by 8BitDo.

## Use

1. Connect **one** device: the controller by USB cable, or the dongle alone with the controller turned off.
2. Tick the disclaimer and press **Install battery firmware**. The app backs the device up first if it has no backup,
   checks, and shows what it would change. **Write it** is a second, explicit click.
3. To undo: **Restore original firmware**, or **Restore latest backup** (it skips backups whose firmware the app doesn't
   recognise; for those use **Restore original firmware**).

Command line: `bd2c-cli devices | backup | install | restore` (dry run unless `--write --accept-disclaimer`). A dry run
never writes to the device, but `install` and `restore original` may save a backup into `bd2c-data/`.

Linux: install the udev rule, then replug the devices.

```sh
sudo cp packaging/70-8bitdo-2c.rules /etc/udev/rules.d/
sudo udevadm control --reload && sudo udevadm trigger
```

Windows: untested on real hardware. Try the checks (dry run) first.

## Safeguards

Every write passes these, in order:

1. The disclaimer is accepted.
2. Exactly one supported device is connected, and it is the one asked for (a dongle with a controller connected through
   it is never written).
3. A backup of that very unit exists; the app takes it when missing.
4. No firmware update is staged on the device.
5. The firmware on the device is recognised by SHA-256 (an unknown controller must report version 1.09).
6. The new image is built from the original firmware plus our patch and checked by hash.
7. All checks run again in update mode, before anything is erased.
8. Only bank A is written, then read back and compared. The bootloader, address and calibration are never touched.

If a write is interrupted, the device stays in update mode and **Restore** works from there.

The repository contains no 8BitDo code. The original controller firmware comes from your backup, or from 8BitDo's
update server when you click **Download** (used only if its SHA-256 matches). The dongle's original comes from your
backup.

## Data

The app is portable and writes only to a `bd2c-data/` folder next to the program: backups and `operations.log`. Delete
the folder to remove everything. Backups hold your controller's pairings: keep them private.

## Download

[Releases](../../releases): "Latest build" follows `main`, tags like `v0.1.0` are normal releases. Each has a checksum
file. Linux `.tar.zst`, Windows `.zip`.

## More

[build.md](build.md) to build it. [NOTICE.md](NOTICE.md) for credits. License: GPL-3.0-or-later, see [LICENSE](LICENSE).
