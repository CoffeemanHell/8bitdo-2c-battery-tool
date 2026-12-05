//! Backups: whole-flash reads, kept per user. They hold the controller's pairings, address and calibration: private.

use crate::error::{bail, Result};
use crate::patch::{hex, sha256};
use std::io::Write;
use std::path::PathBuf;

pub struct Backup {
    pub path: PathBuf,
    pub data: Vec<u8>,
}

pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn new(dir: PathBuf) -> Store {
        Store { dir }
    }

    pub fn default_location() -> Store {
        Store::new(dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")).join("bd2c").join("backups"))
    }

    pub fn dir(&self) -> &std::path::Path {
        &self.dir
    }

    /// Writes `<prefix>-<unix seconds>-<nn>.bin`: first to a hidden `.part` file (never over an existing one), read back and
    /// flushed to disk, then its hash goes into SHA256SUMS, and only then is it renamed to its final name and the
    /// directory flushed. A reader therefore never sees an unfinished backup, and `list` only trusts files whose hash is in
    /// SHA256SUMS. A backup that fails any step is removed, so it can't authorize a write.
    pub fn save(&self, prefix: &str, data: &[u8]) -> Result<PathBuf> {
        let io = |e: std::io::Error| crate::error::Error::msg(format!("Can't save the backup in {}: {e}", self.dir.display()));
        std::fs::create_dir_all(&self.dir).map_err(io)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&self.dir, std::fs::Permissions::from_mode(0o700)).map_err(io)?;
        }
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let mut n = 0;
        let (name, part, mut file) = loop {
            let name = format!("{prefix}-{secs}-{n:02}.bin"); // sorts by time, then by order within a second
            let part = self.dir.join(format!(".{name}.part"));
            let taken = self.dir.join(&name).exists();
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&part) {
                Ok(f) if !taken => break (name, part, f),
                Ok(_) => {
                    let _ = std::fs::remove_file(&part);
                    n += 1;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
                Err(e) => return Err(io(e)),
            }
        };
        let path = self.dir.join(&name);
        let mut finish = || -> Result<()> {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(std::fs::Permissions::from_mode(0o600)).map_err(io)?;
            }
            file.write_all(data).map_err(io)?;
            file.sync_all().map_err(io)?;
            if std::fs::read(&part).map_err(io)? != data {
                bail!("{} didn't read back identically.", part.display());
            }
            let mut sums = std::fs::OpenOptions::new().create(true).append(true).open(self.dir.join("SHA256SUMS")).map_err(io)?;
            writeln!(sums, "{}  {name}", hex(&sha256(data))).map_err(io)?;
            sums.sync_all().map_err(io)?;
            std::fs::rename(&part, &path).map_err(io)?;
            // The directory entry too, and (a first save may have created it) the backup directory's own entry in its parent.
            // shortcut: std can't flush a directory on Windows; there NTFS journals the entry and the file itself is flushed.
            #[cfg(unix)]
            for dir in [Some(self.dir.as_path()), self.dir.parent()].into_iter().flatten() {
                std::fs::File::open(dir).and_then(|d| d.sync_all()).map_err(io)?;
            }
            Ok(())
        };
        match finish() {
            Ok(()) => Ok(path),
            Err(e) => {
                discard(&part);
                discard(&path);
                Err(e)
            }
        }
    }

    /// Backups with this prefix and exactly `len` bytes whose SHA-256 is recorded in SHA256SUMS, newest first.
    pub fn list(&self, prefix: &str, len: usize) -> Vec<Backup> {
        let Ok(rd) = std::fs::read_dir(&self.dir) else { return vec![] };
        let mut names: Vec<_> = rd
            .filter_map(|e| e.ok())
            .filter(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                n.starts_with(&format!("{prefix}-")) && n.ends_with(".bin")
            })
            .map(|e| e.path())
            .collect();
        names.sort_by(|a, b| b.cmp(a));
        let ledger = std::fs::read_to_string(self.dir.join("SHA256SUMS")).unwrap_or_default();
        names
            .into_iter()
            .filter_map(|path| {
                let data = std::fs::read(&path).ok()?;
                let recorded = format!("{}  {}", hex(&sha256(&data)), path.file_name()?.to_string_lossy());
                (data.len() == len && ledger.lines().any(|l| l == recorded)).then_some(Backup { path, data })
            })
            .collect()
    }
}

/// Remove a file of a failed save. If it can't be removed it is emptied, so a full-length leftover can never pass `list`.
fn discard(path: &std::path::Path) {
    if std::fs::remove_file(path).is_err() && path.exists() {
        let _ = std::fs::OpenOptions::new().write(true).truncate(true).open(path);
    }
}
