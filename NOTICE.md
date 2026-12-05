# Notices

This project is not affiliated with or endorsed by 8BitDo. "8BitDo" and "Ultimate 2C" belong to their owner. The
repository contains no 8BitDo firmware: `patches/` holds our own bytes and SHA-256 hashes only.

## Built on

| Work | License | How it is used |
|---|---|---|
| [arithon-f/8bitdo-ultimate-2c-toolkit](https://github.com/arithon-f/8bitdo-ultimate-2c-toolkit) | GPL-3.0-or-later | The bootloader/update-channel protocol, the flash layout, the safeguard design and the update-server lookup were ported from it to Rust. The controller patch also contains the compiled code of its tweaks (`firmware-src/`: settings, battery table, Home ring), which is why this project is GPL-3.0-or-later too. |
| [jgus-org/8bitdo-2c-re-flake](https://github.com/jgus-org/8bitdo-2c-re-flake) | MIT | Reverse-engineering of the update protocols and of both firmwares, which the battery relay builds on. |
| [flyskywhy/tc32](https://github.com/flyskywhy/tc32) | see that repository | Telink TC32 assembler, linker and objcopy, only to rebuild the patches (`firmware/`). Not distributed here. |
| [GPUI](https://crates.io/crates/gpui) (Zed Industries) | Apache-2.0 | The GUI toolkit. |
| [xattr](https://crates.io/crates/xattr) | MIT OR Apache-2.0 | `vendor/xattr`: a vendored copy with one line changed (ENOATTR to ENODATA). |
| hidapi, rusb, sha2, ureq, serde_json, dirs | MIT / Apache-2.0 / BSD | Crates from crates.io, see `Cargo.lock`. |

The color palette of the GUI follows Zed's One Dark theme.
