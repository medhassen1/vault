//! Reflogs: a record of where each ref (and HEAD) used to point.
//!
//! One file per ref under `.vault/logs/`, for example `logs/HEAD` and
//! `logs/refs/heads/main`. Each line is
//! `<old id> <new id> <unix time> <message>`; a missing side is 64 zeros.
//! Lines are appended in chronological order.

use std::cell::RefCell;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};
use crate::id::Id;
use crate::repo::Repo;

pub const LOGS_DIR: &str = "logs";
const ZERO: &str = "0000000000000000000000000000000000000000000000000000000000000000";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub old: Option<Id>,
    pub new: Option<Id>,
    pub time: i64,
    pub message: String,
}

thread_local! {
    static NOTE: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Set the message recorded for ref updates made on this thread from now on.
pub fn set_note(note: &str) {
    NOTE.with(|n| *n.borrow_mut() = Some(note.to_string()));
}

/// Forget the current note; later updates are logged as plain "update".
pub fn clear_note() {
    NOTE.with(|n| *n.borrow_mut() = None);
}

fn current_note() -> String {
    NOTE.with(|n| n.borrow().clone())
        .unwrap_or_else(|| "update".to_string())
}

fn side(id: &Option<Id>) -> String {
    match id {
        Some(id) => id.to_hex(),
        None => ZERO.to_string(),
    }
}

fn parse_side(text: &str) -> Result<Option<Id>> {
    if text == ZERO {
        Ok(None)
    } else {
        Ok(Some(Id::from_hex(text)?))
    }
}

impl Entry {
    pub fn to_line(&self) -> String {
        let msg = self.message.replace(['\n', '\r'], " ");
        format!(
            "{} {} {} {}\n",
            side(&self.old),
            side(&self.new),
            self.time,
            msg
        )
    }

    pub fn parse(line: &str) -> Result<Entry> {
        let mut parts = line.splitn(4, ' ');
        let bad = || Error::corrupt(format!("unreadable reflog line {line:?}"));
        let old = parse_side(parts.next().ok_or_else(bad)?)?;
        let new = parse_side(parts.next().ok_or_else(bad)?)?;
        let time = parts.next().ok_or_else(bad)?.parse().map_err(|_| bad())?;
        let message = parts.next().unwrap_or("").trim_end().to_string();
        Ok(Entry {
            old,
            new,
            time,
            message,
        })
    }
}

impl Repo {
    fn log_path(&self, refname: &str) -> PathBuf {
        self.dir.join(LOGS_DIR).join(refname)
    }

    /// Append one entry to the reflog of `refname` (`HEAD` or `refs/...`).
    pub fn reflog_append(&self, refname: &str, old: Option<Id>, new: Option<Id>) -> Result<()> {
        let entry = Entry {
            old,
            new,
            time: self.now(),
            message: current_note(),
        };
        let path = self.log_path(refname);
        fs::create_dir_all(path.parent().expect("log path has a parent"))?;
        let mut f = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        f.write_all(entry.to_line().as_bytes())?;
        Ok(())
    }

    /// Entries of a reflog, oldest first. A missing log is empty.
    pub fn reflog_read(&self, refname: &str) -> Result<Vec<Entry>> {
        match fs::read_to_string(self.log_path(refname)) {
            Ok(text) => text
                .lines()
                .filter(|l| !l.trim().is_empty())
                .map(Entry::parse)
                .collect(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(e.into()),
        }
    }

    /// Remove the reflog of a ref that no longer exists.
    pub fn reflog_delete(&self, refname: &str) -> Result<()> {
        match fs::remove_file(self.log_path(refname)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    /// Drop entries at least as old as `expiry` from every reflog. Returns
    /// how many were removed. Logs that become empty are deleted.
    pub fn reflog_expire(&self, expiry: crate::expiry::Expiry) -> Result<usize> {
        let now = self.now();
        let mut removed = 0;
        for name in self.reflog_names()? {
            let entries = self.reflog_read(&name)?;
            let keep: Vec<&Entry> = entries
                .iter()
                .filter(|e| !expiry.is_expired(e.time, now))
                .collect();
            if keep.len() == entries.len() {
                continue;
            }
            removed += entries.len() - keep.len();
            if keep.is_empty() {
                self.reflog_delete(&name)?;
            } else {
                let text: String = keep.iter().map(|e| e.to_line()).collect();
                let path = self.log_path(&name);
                let tmp = path.with_extension("tmp");
                fs::write(&tmp, text)?;
                fs::rename(&tmp, &path)?;
            }
        }
        Ok(removed)
    }

    /// Names of every ref that has a reflog.
    pub fn reflog_names(&self) -> Result<Vec<String>> {
        let base = self.dir.join(LOGS_DIR);
        let mut out = Vec::new();
        collect(&base, "", &mut out)?;
        out.sort();
        Ok(out)
    }
}

fn collect(base: &Path, prefix: &str, out: &mut Vec<String>) -> Result<()> {
    let dir = if prefix.is_empty() {
        base.to_path_buf()
    } else {
        base.join(prefix)
    };
    let rd = match fs::read_dir(&dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    for e in rd {
        let e = e?;
        let name = e.file_name().to_string_lossy().into_owned();
        let rel = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        if e.path().is_dir() {
            collect(base, &rel, out)?;
        } else {
            out.push(rel);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::expiry::Expiry;
    use crate::testutil;

    #[test]
    fn entries_round_trip_through_a_line() {
        let e = Entry {
            old: None,
            new: Some(Id([0xab; 32])),
            time: 1_700_000_000,
            message: "commit: first change".into(),
        };
        let line = e.to_line();
        assert!(line.starts_with(ZERO));
        assert_eq!(Entry::parse(&line).unwrap(), e);
        let both = Entry {
            old: Some(Id([1; 32])),
            ..e
        };
        assert_eq!(Entry::parse(&both.to_line()).unwrap(), both);
    }

    #[test]
    fn newlines_in_messages_cannot_split_an_entry() {
        let e = Entry {
            old: None,
            new: None,
            time: 5,
            message: "a\nb\rc".into(),
        };
        let back = Entry::parse(e.to_line().trim_end()).unwrap();
        assert_eq!(back.message, "a b c");
    }

    #[test]
    fn malformed_lines_are_rejected() {
        for bad in [
            "",
            "abc",
            "zz zz 1 m",
            &format!("{ZERO} {ZERO} notanumber msg"),
        ] {
            assert!(Entry::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn commits_and_checkouts_are_logged_for_head_and_the_branch() {
        let r = testutil::repo("reflog-basic");
        let a = testutil::commit_file(&r, "f.txt", "one\n", "first");
        let b = testutil::commit_file(&r, "f.txt", "two\n", "second");
        let head = r.reflog_read("HEAD").unwrap();
        assert_eq!(head.len(), 2);
        assert_eq!((head[0].old, head[0].new), (None, Some(a)));
        assert_eq!((head[1].old, head[1].new), (Some(a), Some(b)));
        let branch = r.reflog_read("refs/heads/main").unwrap();
        assert_eq!(branch.len(), 2);
        assert_eq!(r.reflog_names().unwrap(), vec!["HEAD", "refs/heads/main"]);
        assert_eq!(r.resolve("HEAD@{0}").unwrap(), b);
        assert_eq!(r.resolve("HEAD@{1}").unwrap(), a);
        assert_eq!(r.resolve("main@{1}").unwrap(), a);
        assert_eq!(r.resolve("@{0}").unwrap(), b);
        assert!(r.resolve("HEAD@{2}").is_err());
        assert!(r.resolve("HEAD@{x}").is_err());
    }

    #[test]
    fn deleting_a_branch_deletes_its_log() {
        let r = testutil::repo("reflog-delete");
        let a = testutil::commit_file(&r, "f", "1\n", "c");
        r.write_ref("refs/heads/topic", &a).unwrap();
        assert_eq!(r.reflog_read("refs/heads/topic").unwrap().len(), 1);
        r.delete_ref("refs/heads/topic").unwrap();
        assert!(r.reflog_read("refs/heads/topic").unwrap().is_empty());
    }

    #[test]
    fn expiry_removes_only_old_entries() {
        let r = testutil::repo("reflog-expire");
        testutil::commit_file(&r, "f", "1\n", "c1");
        assert_eq!(r.reflog_expire(Expiry::Never).unwrap(), 0);
        assert_eq!(r.reflog_expire(Expiry::Age(3600)).unwrap(), 0);
        assert_eq!(r.reflog_expire(Expiry::Now).unwrap(), 2);
        assert!(r.reflog_names().unwrap().is_empty());
    }
}
