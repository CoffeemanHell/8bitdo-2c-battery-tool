# How it works

Addresses are flash addresses; the app base is `0x6000` on both devices.

## The firmware changes

**Controller (1.09)**
- Hook at `0xc8f0` + shim at `0x18280`: the battery percentage (RAM `0x843415`) is written into spare bits of the button
  word: low 5 bits to bits 19-23, top 2 bits to bits 29-30. L4/R4/Square (bits 25-27) pass through untouched.
- Hook at `0xd19e` + function at `0x182a8`: the idle task compares the button word with its previous copy and resets its
  counter on any change. A changing percentage therefore kept the controller on for 15 more minutes. The comparison now
  masks bits 19-23 and 29-30 (`0x9f07ffff`) first.
- The patch also holds the arithon-f toolkit tweaks it is built on (`ring_normal`, `battery_alerts`, `settings`,
  `battery_table`); no Bluetooth tweaks.

**Dongle (1.03)**
- Hook at `0x74be` + shim at `0x8350`: the percentage is taken from the radio frame (`RF[5]>>3 | RF[6]&0x60`) and sent as
  a HID report 2 (`02 00 00 <percent>`) on endpoint `0x82`; values of 0 or above 100 are not sent.
- The interface-1 report descriptor (`0xf460`, with its length at `0xf269` and `0xdacc`) shrinks from 166 to 105 bytes:
  keyboard and media stay, the unused mouse collection goes, and the media report gains a *Battery Strength* field. The
  kernel's `hid-input` driver turns that into a `power_supply` by itself (`CONFIG_HID_BATTERY_STRENGTH`).

The assembly sources are in `firmware/`; `tools/gen_patches.py` turns "stock image + patched image" into the patch
files under `patches/`.

## Protocols (64-byte HID reports)

- **App channel** (running controller by cable, or idle dongle): output report `0x81`, input report `0x02`. Reads are
  `81 05 05` (up to 46 bytes at any address). `81 05 00 51 00` restarts the device into its bootloader.
- **Bootloader** (`2dc8:3208`, unnumbered reports): identify (cmd 8: `0x301b` controller, `0x301c` dongle), read (5),
  erase (4), write (3, up to 46 bytes, CRC-16/MODBUS), restart (7).

Linux reaches the wired controller's vendor interface (`045e:028e`, interface 2) through hidraw when the kernel exposes
it, or through libusb (claiming only interface 2, never detaching xpad from interface 0).

## Design decisions

- **Why byte patches with hashes:** the repository must not carry 8BitDo's code, and the app must still produce an
  image that is verifiably the one tested on hardware (the result hash).
- **Why a portable data folder:** the app writes only `bd2c-data/` next to its executable (backups, `SHA256SUMS`,
  `operations.log`), so using it leaves no trace elsewhere and removing it is deleting one folder.
- **Why only bank A:** it is all the changes need, and everything else on the flash is either 8BitDo's recovery path or
  per-unit data (pairings, address, calibration).
- **Why the core is a separate crate behind a `Backend` trait:** the safeguards are tested against a simulated device
  (`crates/core/src/sim.rs`), including refusals, interrupted writes and restores, without touching hardware.
- **Shortcut:** no cross-process lock; two copies of the app talking to the device at once could interleave. Close other
  copies, including `bd2c-cli`, first.
