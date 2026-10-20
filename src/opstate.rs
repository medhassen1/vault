//! Bookkeeping for operations that can stop half way (merge, cherry-pick,
//! revert, rebase): small files inside the repository directory.

use std::fs;
use std::path::PathBuf;

use crate::error::{Error, Result};
use crate::id::Id;
use crate::repo::Repo;

pub const MERGE_HEAD: &str = "MERGE_HEAD";
pub const MERGE_MSG: &str = "MERGE_MSG";
/// Message prepared by `merge --squash` for the next ordinary commit.
pub const SQUASH_MSG: &str = "SQUASH_MSG";
pub const CHERRY_PICK_HEAD: &str = "CHERRY_PICK_HEAD";
pub const REVERT_HEAD: &str = "REVERT_HEAD";
pub const REBASE_DIR: &str = "rebase";

/// Names of the single-commit operation markers, in the order they are checked.
const MARKERS: [(&str, &str); 3] = [
    (MERGE_HEAD, "merge"),
    (CHERRY_PICK_HEAD, "cherry-pick"),
    (REVERT_HEAD, "revert"),
];

impl Repo {
    fn state_path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    pub fn state_exists(&self, name: &str) -> bool {
        self.state_path(name).exists()
    }

    pub fn write_state(&self, name: &str, text: &str) -> Result<()> {
        fs::write(self.state_path(name), text)?;
        Ok(())
    }

    pub fn read_state(&self, name: &str) -> Result<Option<String>> {
        match fs::read_to_string(self.state_path(name)) {
            Ok(text) => Ok(Some(text)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub fn read_state_id(&self, name: &str) -> Result<Option<Id>> {
        match self.read_state(name)? {
            Some(text) => Ok(Some(Id::from_hex(text.trim())?)),
            None => Ok(None),
        }
    }

    pub fn clear_state(&self, name: &str) -> Result<()> {
        match fs::remove_file(self.state_path(name)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    /// The operation currently waiting to be continued or aborted, if any.
    pub fn operation_in_progress(&self) -> Option<&'static str> {
        if self.state_path(REBASE_DIR).is_dir() {
            return Some("rebase");
        }
        MARKERS
            .iter()
            .find(|(file, _)| self.state_exists(file))
            .map(|(_, name)| *name)
    }

    /// Fail unless the repository is between operations.
    pub fn ensure_no_operation(&self) -> Result<()> {
        match self.operation_in_progress() {
            Some(op) => Err(Error::invalid(format!(
                "a {op} is in progress; finish it or run `vault {op} --abort` first"
            ))),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::repo;

    #[test]
    fn state_files_round_trip() {
        let r = repo("opstate-files");
        assert_eq!(r.read_state("X").unwrap(), None);
        r.write_state("X", "hello\n").unwrap();
        assert!(r.state_exists("X"));
        assert_eq!(r.read_state("X").unwrap().as_deref(), Some("hello\n"));
        r.clear_state("X").unwrap();
        r.clear_state("X").unwrap();
        assert!(!r.state_exists("X"));
    }

    #[test]
    fn ids_are_parsed_and_validated() {
        let r = repo("opstate-ids");
        let id = Id([5; 32]);
        r.write_state(MERGE_HEAD, &format!("{id}\n")).unwrap();
        assert_eq!(r.read_state_id(MERGE_HEAD).unwrap(), Some(id));
        r.write_state(MERGE_HEAD, "garbage").unwrap();
        assert!(r.read_state_id(MERGE_HEAD).is_err());
    }

    #[test]
    fn detects_which_operation_is_running() {
        let r = repo("opstate-running");
        assert_eq!(r.operation_in_progress(), None);
        r.ensure_no_operation().unwrap();
        r.write_state(CHERRY_PICK_HEAD, "x").unwrap();
        assert_eq!(r.operation_in_progress(), Some("cherry-pick"));
        let err = r.ensure_no_operation().unwrap_err().to_string();
        assert!(err.contains("cherry-pick --abort"), "{err}");
        r.clear_state(CHERRY_PICK_HEAD).unwrap();
        std::fs::create_dir(r.dir.join(REBASE_DIR)).unwrap();
        assert_eq!(r.operation_in_progress(), Some("rebase"));
    }
}
