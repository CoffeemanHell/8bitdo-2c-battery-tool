//! Patch files: our new bytes plus the SHA-256 of every stock range they replace, so the repository carries no 8BitDo code.
//!
//! Format (written by `Patch::to_text`, made by `Patch::diff`; `bd2c-cli make-patch` is the maintainer front end):
//! ```text
//! target controller|dongle
//! base-len N / base-sha256 H     the stock image the patch applies to (padded with 0xFF up to `size`)
//! size N / result-sha256 H       the patched image
//! <flash address> <length> <sha256 of the original bytes> <new bytes, hex>
//! ```

use crate::error::{bail, Result};
use sha2::{Digest, Sha256};

pub fn sha256(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

pub fn hex(data: &[u8]) -> String {
    data.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || !s.is_ascii() {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
}

fn hash(s: &str) -> Option<[u8; 32]> {
    unhex(s)?.try_into().ok()
}

#[derive(Debug, Clone)]
pub struct Edit {
    pub addr: u32,
    pub orig_sha: [u8; 32],
    pub new: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct Patch {
    pub target: String,
    pub base_len: usize,
    pub base_sha: [u8; 32],
    pub size: usize,
    pub result_sha: [u8; 32],
    pub edits: Vec<Edit>,
}

impl Patch {
    /// The patch that turns `stock` into `new` (maintainer side). Only contiguous runs of differing bytes become edits;
    /// `stock` is padded with 0xFF up to `new`'s length first. `base` is the flash address of the image start.
    pub fn diff(target: &str, base: u32, stock: &[u8], new: &[u8]) -> Result<Patch> {
        if new.len() < stock.len() {
            bail!("The patched image is shorter than the stock image.");
        }
        let mut padded = stock.to_vec();
        padded.resize(new.len(), 0xFF);
        let mut edits = vec![];
        let mut i = 0;
        while i < new.len() {
            if padded[i] == new[i] {
                i += 1;
                continue;
            }
            let j = (i..new.len()).find(|&k| padded[k] == new[k]).unwrap_or(new.len());
            let Some(addr) = u32::try_from(i).ok().and_then(|o| base.checked_add(o)) else {
                bail!("The edit at offset {i:#x} does not fit in a 32-bit flash address from base {base:#x}.");
            };
            edits.push(Edit { addr, orig_sha: sha256(&padded[i..j]), new: new[i..j].to_vec() });
            i = j;
        }
        Ok(Patch { target: target.into(), base_len: stock.len(), base_sha: sha256(stock), size: new.len(), result_sha: sha256(new), edits })
    }

    /// The patch file text, in the format `parse` reads.
    pub fn to_text(&self) -> String {
        let mut out = format!(
            "# bd2c patch v1: <flash address> <length> <sha256 of the original bytes> <new bytes, hex>\ntarget {}\nbase-len {}\nbase-sha256 {}\nsize {}\nresult-sha256 {}\n",
            self.target,
            self.base_len,
            hex(&self.base_sha),
            self.size,
            hex(&self.result_sha)
        );
        for e in &self.edits {
            out += &format!("{:#x} {} {} {}\n", e.addr, e.new.len(), hex(&e.orig_sha), hex(&e.new));
        }
        out
    }

    pub fn parse(text: &str) -> Result<Patch> {
        let (mut target, mut base_len, mut base_sha, mut size, mut result_sha) = (None, None, None, None, None);
        let mut edits = vec![];
        for line in text.lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty()) {
            let w: Vec<&str> = line.split_whitespace().collect();
            match w.as_slice() {
                ["target", t] => target = Some(t.to_string()),
                ["base-len", n] => base_len = n.parse().ok(),
                ["base-sha256", h] => base_sha = hash(h),
                ["size", n] => size = n.parse().ok(),
                ["result-sha256", h] => result_sha = hash(h),
                [addr, len, orig, new] => {
                    let addr = addr.strip_prefix("0x").and_then(|a| u32::from_str_radix(a, 16).ok());
                    let (orig, new) = (hash(orig), unhex(new));
                    match (addr, len.parse::<usize>(), orig, new) {
                        (Some(addr), Ok(len), Some(orig_sha), Some(new)) if len == new.len() && len > 0 => {
                            edits.push(Edit { addr, orig_sha, new })
                        }
                        _ => bail!("Bad patch line: {line}"),
                    }
                }
                _ => bail!("Bad patch line: {line}"),
            }
        }
        match (target, base_len, base_sha, size, result_sha) {
            (Some(target), Some(base_len), Some(base_sha), Some(size), Some(result_sha)) if base_len <= size => {
                Ok(Patch { target, base_len, base_sha, size, result_sha, edits })
            }
            _ => bail!("The patch file is incomplete."),
        }
    }

    /// The patched image for a stock image at flash address `base`. Every step is checked: the stock image's hash, each
    /// replaced range's hash, and the result's hash. Any mismatch means nothing is returned.
    pub fn apply(&self, base: u32, stock: &[u8]) -> Result<Vec<u8>> {
        if stock.len() != self.base_len || sha256(stock) != self.base_sha {
            bail!("This is not the original firmware the patch was made for, so nothing was prepared.");
        }
        let mut img = stock.to_vec();
        img.resize(self.size, 0xFF);
        for e in &self.edits {
            let lo = e.addr.checked_sub(base).map(|o| o as usize);
            match lo {
                Some(lo) if lo + e.new.len() <= img.len() => {
                    if sha256(&img[lo..lo + e.new.len()]) != e.orig_sha {
                        bail!("The firmware differs from the original at {:#x}, so nothing was prepared.", e.addr);
                    }
                    img[lo..lo + e.new.len()].copy_from_slice(&e.new);
                }
                _ => bail!("The patch edit at {:#x} is outside the image.", e.addr),
            }
        }
        if sha256(&img) != self.result_sha {
            bail!("The patched firmware doesn't match its known checksum, so nothing was prepared.");
        }
        Ok(img)
    }
}

pub fn controller() -> Patch {
    Patch::parse(include_str!("../../../patches/controller-battery.patch")).expect("controller patch")
}

pub fn dongle() -> Patch {
    Patch::parse(include_str!("../../../patches/dongle-battery.patch")).expect("dongle patch")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn make(stock: &[u8], size: usize, edits: &[(u32, &[u8])]) -> Patch {
        let mut padded = stock.to_vec();
        padded.resize(size, 0xFF);
        let mut new = padded.clone();
        let mut out = vec![];
        for (addr, bytes) in edits {
            let lo = (*addr - 0x6000) as usize;
            out.push(Edit { addr: *addr, orig_sha: sha256(&padded[lo..lo + bytes.len()]), new: bytes.to_vec() });
            new[lo..lo + bytes.len()].copy_from_slice(bytes);
        }
        Patch { target: "t".into(), base_len: stock.len(), base_sha: sha256(stock), size, result_sha: sha256(&new), edits: out }
    }

    #[test]
    fn real_patches_parse_and_fit_the_layout() {
        let c = controller();
        assert_eq!((c.target.as_str(), c.base_len, c.size), ("controller", 0x12400, crate::layout::controller::APP_SIZE));
        let d = dongle();
        assert_eq!((d.target.as_str(), d.base_len, d.size), ("dongle", 0xA000, crate::layout::dongle::SIZE));
        for (p, base) in [(&c, 0x6000u32), (&d, 0x6000)] {
            for e in &p.edits {
                assert!(e.addr >= base && (e.addr - base) as usize + e.new.len() <= p.size);
            }
        }
    }

    #[test]
    fn apply_checks_every_step() {
        let stock: Vec<u8> = (0..64u32).map(|i| (i * 7) as u8).collect();
        let p = make(&stock, 96, &[(0x6004, &[1, 2, 3]), (0x6040, &[9; 8])]);
        let img = p.apply(0x6000, &stock).unwrap();
        assert_eq!(&img[4..7], &[1, 2, 3]);
        assert_eq!(&img[64..72], &[9; 8]);
        let mut other = stock.clone();
        other[0] ^= 1;
        assert!(p.apply(0x6000, &other).is_err(), "wrong stock image");
        let mut bad = p.clone();
        bad.edits[0].orig_sha[0] ^= 1;
        assert!(bad.apply(0x6000, &stock).is_err(), "replaced range differs");
        let mut bad = p.clone();
        bad.result_sha[0] ^= 1;
        assert!(bad.apply(0x6000, &stock).is_err(), "result checksum");
        let mut bad = p;
        bad.edits[1].addr = 0x6060;
        assert!(bad.apply(0x6000, &stock).is_err(), "edit outside the image");
    }

    #[test]
    fn parse_roundtrip_from_text() {
        let stock = vec![5u8; 16];
        let p = make(&stock, 16, &[(0x6002, &[0xAA, 0xBB])]);
        let text = format!(
            "target t\nbase-len 16\nbase-sha256 {}\nsize 16\nresult-sha256 {}\n0x6002 2 {} aabb\n",
            hex(&p.base_sha),
            hex(&p.result_sha),
            hex(&p.edits[0].orig_sha)
        );
        let q = Patch::parse(&text).unwrap();
        assert_eq!(q.apply(0x6000, &stock).unwrap(), p.apply(0x6000, &stock).unwrap());
        assert!(Patch::parse("target t\n").is_err());
        assert!(Patch::parse(&text.replace("aabb", "aab")).is_err());
    }

    #[test]
    fn diff_to_text_parse_apply_roundtrip() {
        let stock: Vec<u8> = (0..64u32).map(|i| (i * 7) as u8).collect();
        let mut new = stock.clone();
        new[3..6].copy_from_slice(&[0, 0, 0]);
        new[10] ^= 0xFF;
        new.extend_from_slice(&[1, 2, 0xFF, 4]);
        let p = Patch::diff("t", 0x6000, &stock, &new).unwrap();
        let spans: Vec<_> = p.edits.iter().map(|e| (e.addr, e.new.len())).collect();
        assert_eq!(spans, [(0x6003, 3), (0x600A, 1), (0x6040, 2), (0x6043, 1)], "unchanged bytes between runs are left out");
        let q = Patch::parse(&p.to_text()).unwrap();
        assert_eq!(q.apply(0x6000, &stock).unwrap(), new);
        assert!(Patch::diff("t", 0x6000, &stock, &stock[..8]).is_err());
        assert!(Patch::diff("t", 0xFFFF_FFFF, &[0, 0], &[0, 1]).is_err(), "address overflow is an error, not a wrap");
    }
}
