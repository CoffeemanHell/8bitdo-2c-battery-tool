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

    /// Writes `<prefix>-<unix seconds>-<nn>.bin` (never over an existing file), reads it back, flushes the file and its
    /// directory to disk, and appends its hash to SHA256SUMS. A backup that fails any step is removed, so it can't
    /// authorize a write.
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
        let (path, mut file) = loop {
            let p = self.dir.join(format!("{prefix}-{secs}-{n:02}.bin")); // sorts by time, then by order within a second
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&p) {
                Ok(f) => break (p, f),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
                Err(e) => return Err(io(e)),
            }
        };
        let mut finish = || -> Result<()> {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(std::fs::Permissions::from_mode(0o600)).map_err(io)?;
            }
            file.write_all(data).map_err(io)?;
            file.sync_all().map_err(io)?;
            if std::fs::read(&path).map_err(io)? != data {
                bail!("{} didn't read back identically.", path.display());
            }
            #[cfg(unix)]
            std::fs::File::open(&self.dir).and_then(|d| d.sync_all()).map_err(io)?; // the directory entry too
            let mut sums = std::fs::OpenOptions::new().create(true).append(true).open(self.dir.join("SHA256SUMS")).map_err(io)?;
            writeln!(sums, "{}  {}", hex(&sha256(data)), path.file_name().unwrap().to_string_lossy()).map_err(io)?;
            sums.sync_all().map_err(io)
        };
        match finish() {
            Ok(()) => Ok(path),
            Err(e) => {
                let _ = std::fs::remove_file(&path);
                Err(e)
            }
        }
    }

    /// Backups with this prefix and exactly `len` bytes, newest first.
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
        names
            .into_iter()
            .filter_map(|path| {
                let data = std::fs::read(&path).ok()?;
                (data.len() == len).then_some(Backup { path, data })
            })
            .collect()
    }
}
