# bd2c: design

**Intent:** turn the one-off scripts that put battery reporting on the 8BitDo Ultimate 2C (controller fw 1.09, dongle fw
1.03) into a simple, safe app for other owners. **Goals:** Rust + GPUI, Windows and Linux, flash both devices behind
enforced safeguards, English project, builds on GitHub Actions. **Non-goals:** the toolkit's other tweaks, Bluetooth
tweaks, macOS, auto-update. **Anti-goals:** shipping 8BitDo code; any write that was not checked first.

**Approaches considered:** (1) wrap the Python toolkit: rejected, not self-contained on Windows. (2) port the protocol and
safeguards to Rust, GPL-3.0 like the toolkit: chosen (user's decision on the license). (3) port from the MIT flake only:
slower and loses the tested safeguards.

**Decisions:** workspace `core` (no GUI, `Backend` trait, simulated-device tests) / `cli` / `gui`; patches are
`address length sha256(original) new-bytes` plus base and result hashes; backups in the per-user data dir; only bank A is
written; GUI = check first, then an explicit "Write it"; GUI style follows Zed's One Dark.

**Left to the builder / open:** Windows HID behavior is untested on hardware; GPUI on Windows is only proven by CI.
