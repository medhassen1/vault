//! Vault: a Git-like version control system.
//!
//! Modules are layered bottom-up: `hex`, `sha256` and `compress` know nothing
//! about repositories; `object`, `store`, `tree` and `commit` define and
//! persist the data model; `index`, `refs` and `repo` build the working
//! state; `ops` implements the user-facing operations and `cli` parses
//! command lines.

#![forbid(unsafe_code)]

pub mod apply;
pub mod args;
pub mod blame;
pub mod branches;
pub mod cli;
pub mod cli_ops;
pub mod cli_remote;
pub mod cli_store;
pub mod client;
pub mod clone;
pub mod commit;
pub mod compress;
pub mod conn;
pub mod counts;
pub mod crc32;
pub mod delta;
pub mod diff;
pub mod diffview;
pub mod error;
pub mod expiry;
pub mod fault;
pub mod fetch;
pub mod fileops;
pub mod frame;
pub mod fsck;
pub mod gc;
pub mod graph;
pub mod help;
pub mod hex;
pub mod history;
pub mod id;
pub mod ignore;
pub mod index;
pub mod inspect;
pub mod lockfile;
pub mod merge;
pub mod merge3;
pub mod mergebase;
pub mod negotiate;
pub mod object;
pub mod opstate;
pub mod pack;
pub mod packidx;
pub mod packread;
pub mod packwrite;
pub mod pick;
pub mod proto;
pub mod prune;
pub mod pull;
pub mod push;
pub mod reach;
pub mod rebase;
pub mod receive;
pub mod reflog;
pub mod refs;
pub mod remote;
pub mod rename;
pub mod repack;
pub mod repo;
pub mod resolve;
pub mod serve;
pub mod sha256;
pub mod stage;
pub mod stash;
pub mod status;
pub mod store;
pub mod switch;
#[cfg(test)]
pub(crate) mod testnet;
#[cfg(test)]
pub(crate) mod testutil;
pub mod thinpack;
pub mod timefmt;
pub mod transport;
pub mod tree;
pub mod treemerge;
pub mod upstream;
pub mod wire;
pub mod worktree;

pub use error::{Error, Result};
pub use id::Id;
