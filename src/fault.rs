//! Fault injection for maintenance commands, used by tests to prove that an
//! interrupted `repack` or `gc` leaves a repository that still works.

use crate::error::{Error, Result};

/// A point at which a maintenance operation can be told to fail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// After the new pack is fully written, before anything is deleted.
    AfterPackWritten,
    /// After the given number of loose objects have been deleted.
    AfterLooseDeleted(usize),
    /// After the old packs are removed, before cleanup finishes.
    AfterOldPacksRemoved,
}

/// Fail with an error if `armed` is the fault described by `at`.
pub fn trip(armed: &Option<Fault>, at: Fault) -> Result<()> {
    if *armed == Some(at) {
        return Err(Error::invalid(format!("injected fault: {at:?}")));
    }
    Ok(())
}
