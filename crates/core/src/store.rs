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

    /// `bd2c-data/backups` next to the program's own executable: the app keeps everything it makes there and writes
    /// nothing anywhere else on the system. (If the executable's folder can't be found, the current directory is used.)
    pub fn default_location() -> Store {
        let exe_dir =
            std::env::current_exe().ok().and_then(|p| p.parent().map(std::path::Path::to_path_buf)).unwrap_or_else(|| PathBuf::from("."));
        Store::new(exe_dir.join("bd2c-data").join("backups"))
    }

    /// Appends one line to `operations.log` in the store: what was done and what came of it. Best effort, never an error:
    /// the log is a record, not a safeguard.
    pub fn log(&self, line: &str) {
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let _ = std::fs::create_dir_all(&self.dir);
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(self.dir.join("operations.log")) {
            let _ = writeln!(f, "t={secs} {}", line.replace('\n', " "));
        }
    }

    pub fn dir(&self) -> &std::path::Path {
        &self.dir
    }

    /// Saves `data` as `<prefix>-<unix seconds>-<nn>.bin`, in this order: write a hidden `.part` file (unique per save), flush
    /// and read it back; link it to the first free final name (a link never replaces an existing file, so a backup another
    /// save already committed can't be overwritten); flush the directory entries; and only then record its hash in
    /// SHA256SUMS. `list` accepts a file only if its hash is recorded, so a backup is never eligible before this function
    /// has finished, and a failure at any step leaves nothing that can authorize a write (a leftover is removed, or emptied
    /// if it can't be removed).
    pub fn save(&self, prefix: &str, data: &[u8]) -> Result<PathBuf> {
        let io = |e: std::io::Error| crate::error::Error::msg(format!("Can't save the backup in {}: {e}", self.dir.display()));
        let existing = self.dir.ancestors().find(|a| a.exists()).map(std::path::Path::to_path_buf);
        std::fs::create_dir_all(&self.dir).map_err(io)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&self.dir, std::fs::Permissions::from_mode(0o700)).map_err(io)?;
        }
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let tag = format!("{secs}-{}", std::process::id());
        let mut n = 0;
        let (part, mut file) = loop {
            let part = self.dir.join(format!(".{prefix}-{tag}-{n}.part"));
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&part) {
                Ok(f) => break (part, f),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
                Err(e) => return Err(io(e)),
            }
        };
        let mut published: Option<PathBuf> = None;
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
            let mut n = 0;
            let (name, path) = loop {
                let name = format!("{prefix}-{secs}-{n:02}.bin"); // sorts by time, then by order within a second
                let path = self.dir.join(&name);
                match std::fs::hard_link(&part, &path) {
                    Ok(()) => break (name, path),
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
                    Err(e) => {
                        let hint = if e.kind() == std::io::ErrorKind::AlreadyExists {
                            ""
                        } else {
                            " (this folder may not support hard links, as on FAT/exFAT drives and some network shares: copy the program to another folder)"
                        };
                        return Err(crate::error::Error::msg(format!("Can't save the backup in {}: {e}{hint}", self.dir.display())));
                    }
                }
            };
            published = Some(path);
            // The directory entries: the backup directory and every directory a first save had to create, up to the first
            // one that was already there. shortcut: std can't flush a directory on Windows, where this step is skipped and
            // only the file itself is flushed; durability of the entry is not verified there.
            #[cfg(unix)]
            for dir in self.dir.ancestors() {
                sync_dir(dir).map_err(io)?;
                if Some(dir) == existing.as_deref() {
                    break;
                }
            }
            #[cfg(not(unix))]
            let _ = &existing;
            // A previous failed append may have left a partial last line: start this record on a line of its own.
            let mut sums =
                std::fs::OpenOptions::new().read(true).append(true).create(true).open(self.dir.join("SHA256SUMS")).map_err(io)?;
            let mut last = *b"\n";
            let len = sums.metadata().map_err(io)?.len();
            if len > 0 {
                use std::io::{Read, Seek, SeekFrom};
                sums.seek(SeekFrom::Start(len - 1)).map_err(io)?;
                sums.read_exact(&mut last).map_err(io)?;
            }
            let lead = if last[0] == b'\n' { "" } else { "\n" };
            // One write call per record: an O_APPEND write of this size is not interleaved with another process's append.
            // shortcut: no lock between the CLI and the GUI saving at the very same moment beyond that.
            let record = format!("{lead}{}  {name}\n", hex(&sha256(data)));
            sums.write_all(record.as_bytes()).map_err(io)?;
            sums.sync_all().map_err(io)?;
            // The ledger may just have been created: its directory entry must survive a crash too.
            #[cfg(unix)]
            sync_dir(&self.dir).map_err(io)?;
            Ok(())
        };
        match finish() {
            Ok(()) => {
                // The hidden name is only a second link to the committed file: remove it, never touch its contents.
                let _ = std::fs::remove_file(&part);
                Ok(published.expect("published before the ledger"))
            }
            Err(e) => {
                // Both names share one inode: emptying the published one (if it can't be removed) empties the hidden one too.
                if let Some(p) = &published {
                    discard(p);
                }
                let _ = std::fs::remove_file(&part);
                Err(e)
            }
        }
    }

    /// Backups with this prefix and exactly `len` bytes whose SHA-256 is recorded in SHA256SUMS, newest first.
    pub fn list(&self, prefix: &str, len: usize) -> Vec<Backup> {
        let Ok(rd) = std::fs::read_dir(&self.dir) else { return vec![] };
        let mut names: Vec<_> = rd
            .filter_map(std::result::Result::ok)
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

/// Flush a directory to disk (Unix). An empty path means the current directory.
#[cfg(unix)]
fn sync_dir(dir: &std::path::Path) -> std::io::Result<()> {
    let dir = if dir.as_os_str().is_empty() { std::path::Path::new(".") } else { dir };
    std::fs::File::open(dir)?.sync_all()
}
