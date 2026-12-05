#!/usr/bin/env python3
"""Maintainer tool: diff a stock image against a patched one and write a .patch file for the app.

Only bytes that differ are included (no unchanged stock bytes in between).
The patch holds our new bytes and only the SHA-256 of each stock range it replaces, so no 8BitDo code is distributed.
Usage: gen_patches.py <target> <base> <stock.bin> <patched.bin> <out.patch>
  target: controller | dongle;  base: flash address of the image start (0x6000 for both)
"""
import hashlib, sys

def runs(a: bytes, b: bytes, gap: int = 1):
    out, i = [], 0
    while i < len(a):
        if a[i] == b[i]:
            i += 1
            continue
        j = i
        while j < len(a) and any(a[k] != b[k] for k in range(j, min(j + gap, len(a)))):
            j += 1
        out.append((i, j))
        i = j
    return out

target, base, stock_p, new_p, out_p = sys.argv[1:]
base = int(base, 0)
stock, new = open(stock_p, "rb").read(), open(new_p, "rb").read()
padded = stock.ljust(len(new), b"\xff")
assert len(new) >= len(stock)
lines = [
    "# bd2c patch v1: <flash address> <length> <sha256 of the original bytes> <new bytes, hex>",
    f"target {target}",
    f"base-len {len(stock)}",
    f"base-sha256 {hashlib.sha256(stock).hexdigest()}",
    f"size {len(new)}",
    f"result-sha256 {hashlib.sha256(new).hexdigest()}",
]
for i, j in runs(padded, new):
    lines.append(f"{base + i:#x} {j - i} {hashlib.sha256(padded[i:j]).hexdigest()} {new[i:j].hex()}")
open(out_p, "w").write("\n".join(lines) + "\n")
print(out_p, len(lines) - 6, "edits")
