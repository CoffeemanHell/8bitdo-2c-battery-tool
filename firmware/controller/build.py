#!/usr/bin/env python3
"""Offline: toolkit tweaks without any Bluetooth ones (ring_normal, battery_alerts, settings, battery_table) + our battery relay.
Writes nothing to any device. argv: stock-payload toolkit-repo-dir"""
import os, subprocess, sys, hashlib, pathlib
T = str(pathlib.Path(os.environ["TC32_DIR"]) / "tc32-elf-")
here = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, sys.argv[2])
from u2c_customfw.firmware import recipes as R
from u2c_customfw.ops import with_hidden
stock = pathlib.Path(sys.argv[1]).read_bytes()
BASE = 0x6000
keys = [k for k in with_hidden(["ring_normal", "battery_alerts", "settings"]) if k != "ble_interval"]   # ble_interval is Bluetooth-only
assert not {"bt_xbox", "bt_rumble", "cpu_rest"} & set(keys)
img = bytearray(R.build(stock, keys))
toolkit_only = bytes(img)

def run(*a): subprocess.run(a, check=True, cwd=here)
run(T + "as", "shim.s", "-o", "shim.o")
run(T + "ld", "-T", "shim.ld", "shim.o", "-o", "shim.elf")
for s in ("shim", "idle", "tramp", "tramp2"):
    run(T + "objcopy", "-O", "binary", "--only-section=." + s, "shim.elf", s + ".bin")
shim, tramp = (here / "shim.bin").read_bytes(), (here / "tramp.bin").read_bytes()
idle, tramp2 = (here / "idle.bin").read_bytes(), (here / "tramp2.bin").read_bytes()
assert len(tramp) == 4 and len(shim) == 40 and len(tramp2) == 4 and len(idle) == 16

def put(addr, old, new):
    o = addr - BASE
    assert img[o:o + len(old)] == old, f"{addr:#x}: expected {old.hex()}, found {bytes(img[o:o+len(old)]).hex()}"
    img[o:o + len(new)] = new
put(0xc8f0, bytes.fromhex("11080450"), tramp)
put(0x18280, bytes(40), shim)
put(0x182a8, bytes(16), idle)
put(0xd19e, bytes.fromhex("32582b58"), tramp2)
for k in keys:
    for e in R.RECIPES[k].edits:
        for lo, hi in ((0x18280, 0x182b8), (0xc8f0, 0xc8f4), (0xd19e, 0xd1a2)):
            assert not (e.addr < hi and lo < e.addr + e.size), (k, hex(e.addr))
(here / "ctrl-lean-app.bin").write_bytes(img)
diff = [i for i in range(len(img)) if img[i] != toolkit_only[i]]
print("keys:", keys)
print(f"app area {len(img):#x} B; bytes differing from the toolkit-only image: {len(diff)}")
stk = stock + b"\xff" * (len(img) - len(stock))
print("bytes differing from stock:", sum(a != b for a, b in zip(stk, img)))
print("toolkit-only sha256", hashlib.sha256(toolkit_only).hexdigest())
print("lean         sha256", hashlib.sha256(img).hexdigest())
