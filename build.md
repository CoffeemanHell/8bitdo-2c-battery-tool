# Building

Needs a current stable Rust toolchain. On Linux also:

```sh
sudo apt install pkg-config libudev-dev libusb-1.0-0-dev libxkbcommon-dev libxkbcommon-x11-dev \
  libwayland-dev libxcb1-dev libx11-xcb-dev libxcb-xkb-dev libfontconfig-dev libvulkan-dev
```

```sh
cargo test --workspace --locked        # the core is tested against a simulated device
cargo run --release -p bd2c            # the app
cargo run --release -p bd2c-cli -- devices
```

`vendor/xattr` is a one-line patch of a GPUI dependency that no longer compiles on Linux (see `Cargo.toml`).

CI builds and tests Linux and Windows on every push. Every push to `main` refreshes the "Latest build" pre-release; a
tag like `v0.1.0` publishes a normal release.

## Layout

```
crates/core   protocol, patch format, safeguards, flows, simulated-device tests
crates/cli    command-line front end (also `make-patch`, which builds a patch file from two images)
crates/gui    the GPUI app
patches/      our firmware changes, as hashes + new bytes
firmware/     TC32 assembly sources and the scripts that build the patched images (need the TC32 toolchain)
packaging/    Linux udev rules
```
