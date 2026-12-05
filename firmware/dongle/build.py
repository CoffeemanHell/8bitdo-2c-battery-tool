#!/usr/bin/env python3
"""Offline: build the patched dongle bank A from a stock backup. Writes nothing to any device."""
import os, subprocess, sys, hashlib, pathlib
T = str(pathlib.Path(os.environ["TC32_DIR"]) / "tc32-elf-")
here = pathlib.Path(__file__).resolve().parent
backup = pathlib.Path(sys.argv[1]).read_bytes()
BASE, END = 0x6000, 0x10000
bank = bytearray(backup[BASE:END])
stock = bytes(bank)

def run(*a): subprocess.run(a, check=True, cwd=here)
run(T + "as", "shim.s", "-o", "shim.o")
run(T + "ld", "-T", "shim.ld", "shim.o", "-o", "shim.elf")
for s in ("shim", "tramp"):
    run(T + "objcopy", "-O", "binary", "--only-section=." + s, "shim.elf", s + ".bin")
shim, tramp = (here / "shim.bin").read_bytes(), (here / "tramp.bin").read_bytes()

def put(addr, old, new):
    o = addr - BASE
    assert bank[o:o + len(old)] == old, f"{addr:#x}: expected {old.hex()}, found {bank[o:o+len(old)].hex()}"
    assert len(new) == len(old), f"{addr:#x}: {len(new)} != {len(old)}"
    bank[o:o + len(new)] = new

# 1. code: hook + shim (RF battery -> wire report byte 18 and EP2)
assert len(tramp) == 4 and len(shim) <= 176, (len(tramp), len(shim))
put(0x74be, bytes.fromhex("10a3b344"), tramp)
put(0x8350, bytes(len(shim)), shim)

# 2. interface 1 report descriptor (0xf460, 166 B): keep keyboard + consumer collections, drop the unused mouse
#    one, add Battery Strength (0..100, 8 bit) to the consumer collection's report 2.
old_desc = bytes(bank[0xf460 - BASE:0xf506 - BASE])
assert len(old_desc) == 166 and old_desc[:6].hex() == "05010906a101" and old_desc[-2:].hex() == "c0c0"
cut = 0xf4ba - 0xf460
assert old_desc[cut] == 0xC0 and old_desc[cut - 2:cut].hex() == "8100"   # consumer: ..., Input(Data,Array), End Collection
battery = bytes.fromhex("0506 0920 1500 2564 7508 9501 8102")
new_desc = old_desc[:cut] + battery + b"\xc0"
LEN = len(new_desc)
put(0xf460, old_desc, new_desc + bytes(166 - LEN))
put(0xf269, b"\xa6", bytes([LEN]))                   # HID class descriptor wDescriptorLength (low byte)
put(0xdacc, bytes.fromhex("a6a3"), bytes([LEN, 0xa3]))  # tmovs r3,#len in the GET_DESCRIPTOR(report) handler

out = here / "dongle-bankA-battery.bin"
out.write_bytes(bank)
print(f"shim {len(shim)} B, descriptor {LEN} B, changed bytes {sum(a != b for a, b in zip(stock, bank))}")
print("stock bankA sha256   ", hashlib.sha256(stock).hexdigest())
print("patched bankA sha256 ", hashlib.sha256(bank).hexdigest())
