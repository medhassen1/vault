//! Short-lived advisory locks inside a repository's `.vault` directory.
//!
//! A lock is a file created exclusively. Whoever creates it owns the lock
//! and removes the file on drop. A lock older than `STALE_AFTER` is assumed
//! to belong to a crashed process and is taken over.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime};

use crate::error::{Error, Result};

pub const STALE_AFTER: Duration = Duration::from_secs(120);

/// The lock every command that changes a repository holds while it runs,
/// and that a server holds while applying a push.
pub const REPO_LOCK: &str = "vault.lock";

#[derive(Debug)]
pub struct LockFile {
    path: PathBuf,
}

impl LockFile {
    /// Try for up to `wait` to create `dir/name`.
    pub fn acquire(dir: &Path, name: &str, wait: Duration) -> Result<LockFile> {
        let path = dir.join(name);
        let start = Instant::now();
        loop {
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut f) => {
                    let _ = writeln!(f, "{}", std::process::id());
                    return Ok(LockFile { path });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    if is_stale(&path) {
                        let _ = fs::remove_file(&path);
                        continue;
                    }
                    if start.elapsed() >= wait {
                        return Err(Error::invalid(format!(
                            "{} is locked by another operation; try again in a moment",
                            path.display()
                        )));
                    }
                    sleep(Duration::from_millis(10));
                }
                Err(e) => return Err(Error::io_at(&path, e)),
            }
        }
    }
}

fn is_stale(path: &Path) -> bool {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| SystemTime::now().duration_since(t).ok())
        .is_some_and(|age| age > STALE_AFTER)
}

impl Drop for LockFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::temp_dir;

    #[test]
    fn a_held_lock_blocks_others_until_dropped() {
        let d = temp_dir("lockfile");
        let a = LockFile::acquire(&d, "x.lock", Duration::from_millis(0)).unwrap();
        assert!(LockFile::acquire(&d, "x.lock", Duration::from_millis(30)).is_err());
        assert!(LockFile::acquire(&d, "y.lock", Duration::from_millis(0)).is_ok());
        drop(a);
        assert!(!d.join("x.lock").exists());
        assert!(LockFile::acquire(&d, "x.lock", Duration::from_millis(0)).is_ok());
    }

    #[test]
    fn a_waiter_gets_the_lock_when_it_is_released() {
        let d = temp_dir("lockfile-wait");
        let first = LockFile::acquire(&d, "z.lock", Duration::from_millis(0)).unwrap();
        let d2 = d.clone();
        let t = std::thread::spawn(move || {
            LockFile::acquire(&d2, "z.lock", Duration::from_secs(5)).is_ok()
        });
        sleep(Duration::from_millis(50));
        drop(first);
        assert!(t.join().unwrap());
    }

    #[test]
    fn a_stale_lock_is_taken_over() {
        let d = temp_dir("lockfile-stale");
        fs::write(d.join("s.lock"), "999999\n").unwrap();
        let old = SystemTime::now() - STALE_AFTER - Duration::from_secs(5);
        let f = OpenOptions::new()
            .write(true)
            .open(d.join("s.lock"))
            .unwrap();
        f.set_modified(old).unwrap();
        drop(f);
        assert!(LockFile::acquire(&d, "s.lock", Duration::from_millis(0)).is_ok());
    }
}
