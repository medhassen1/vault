//! `fetch`: bring a remote's branches and tags into this repository.
//!
//! Remote branches land in `refs/remotes/<name>/<branch>`; local branches
//! are never touched. Tags are added when absent and left alone when a
//! local tag of the same name points somewhere else.

use std::io::Write;
use std::time::Duration;

use crate::client::{Client, RemoteRefs};
use crate::error::Result;
use crate::history;
use crate::id::Id;
use crate::remote::Url;
use crate::repo::Repo;
use crate::thinpack;

/// How many first-parent ancestors of each local tip are offered as haves.
const HAVE_DEPTH: usize = 32;
const MAX_HAVES: usize = 256;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, Default)]
pub struct FetchOptions {
    /// Delete tracking branches the remote no longer has.
    pub prune: bool,
    /// Do not fetch tags.
    pub no_tags: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeKind {
    NewBranch,
    FastForward,
    Forced,
    NewTag,
    Deleted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefChange {
    pub kind: ChangeKind,
    /// Short name on the remote (`main`, `v1`).
    pub name: String,
    /// The local ref that was written, e.g. `origin/main`.
    pub local: String,
    pub old: Option<Id>,
    pub new: Option<Id>,
}

#[derive(Debug)]
pub struct FetchReport {
    pub changes: Vec<RefChange>,
    pub objects: usize,
    pub refs: RemoteRefs,
    /// Tags that were skipped because a different local tag exists.
    pub skipped_tags: Vec<String>,
}

/// Commit ids to offer the server: our branch, tracking and tag tips plus a
/// few first-parent ancestors of each.
pub fn collect_haves(repo: &Repo) -> Result<Vec<Id>> {
    let mut tips: Vec<Id> = Vec::new();
    tips.extend(repo.head_commit()?);
    tips.extend(repo.branches()?.into_iter().map(|(_, id)| id));
    tips.extend(repo.remote_refs()?.into_iter().map(|(_, id)| id));
    tips.extend(repo.tags()?.into_iter().map(|(_, id)| id));
    let mut haves: Vec<Id> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for tip in tips {
        let mut cur = Some(tip);
        for _ in 0..HAVE_DEPTH {
            let Some(id) = cur else { break };
            if !seen.insert(id) {
                break;
            }
            haves.push(id);
            cur = repo
                .read_commit(&id)
                .ok()
                .and_then(|c| c.parents.first().copied());
        }
        if haves.len() >= MAX_HAVES {
            break;
        }
    }
    haves.truncate(MAX_HAVES);
    Ok(haves)
}

/// Fetch from the named remote.
pub fn fetch(
    repo: &Repo,
    remote: &str,
    opts: &FetchOptions,
    out: &mut dyn Write,
) -> Result<FetchReport> {
    let r = repo.remote_get(remote)?;
    let url = Url::parse(&r.url)?;
    let mut client = Client::connect(&url, &repo.remote_token(remote), CONNECT_TIMEOUT)?;
    let report = fetch_with(repo, remote, &mut client, opts, &r.url, out);
    client.close();
    report
}

/// Fetch over an established connection.
pub fn fetch_with<S: std::io::Read + Write>(
    repo: &Repo,
    remote: &str,
    client: &mut Client<S>,
    opts: &FetchOptions,
    url: &str,
    out: &mut dyn Write,
) -> Result<FetchReport> {
    let refs = client.list_refs()?;

    let mut wants: Vec<Id> = Vec::new();
    for (_, id) in refs.branches() {
        wants.push(id);
    }
    if !opts.no_tags {
        for (_, id) in refs.tags() {
            wants.push(id);
        }
    }
    wants.sort();
    wants.dedup();
    wants.retain(|id| !repo.store.contains(id));

    let mut object_count = 0;
    if !wants.is_empty() {
        let haves = collect_haves(repo)?;
        let objects = client.fetch(&repo.store, &wants, &haves)?;
        object_count = thinpack::store_all(&repo.store, &objects)?;
    }

    let mut changes: Vec<RefChange> = Vec::new();
    let mut skipped_tags: Vec<String> = Vec::new();
    let mut headline = false;
    let mut announce = |out: &mut dyn Write| -> Result<()> {
        if !headline {
            writeln!(out, "From {url}")?;
            headline = true;
        }
        Ok(())
    };

    let mut remote_branches: Vec<(&str, Id)> = refs.branches().collect();
    remote_branches.sort();
    for (name, new) in remote_branches {
        let full = format!("refs/remotes/{remote}/{name}");
        let old = repo.read_ref(&full)?;
        if old == Some(new) {
            continue;
        }
        let kind = match old {
            None => ChangeKind::NewBranch,
            Some(o) if history::is_ancestor(repo, &o, &new)? => ChangeKind::FastForward,
            Some(_) => ChangeKind::Forced,
        };
        repo.write_ref(&full, &new)?;
        let change = RefChange {
            kind,
            name: name.to_string(),
            local: format!("{remote}/{name}"),
            old,
            new: Some(new),
        };
        announce(out)?;
        writeln!(out, "{}", describe(&change))?;
        changes.push(change);
    }

    if !opts.no_tags {
        let mut tags: Vec<(&str, Id)> = refs.tags().collect();
        tags.sort();
        for (name, new) in tags {
            let full = format!("refs/tags/{name}");
            match repo.read_ref(&full)? {
                None => {
                    repo.write_ref(&full, &new)?;
                    let change = RefChange {
                        kind: ChangeKind::NewTag,
                        name: name.to_string(),
                        local: name.to_string(),
                        old: None,
                        new: Some(new),
                    };
                    announce(out)?;
                    writeln!(out, "{}", describe(&change))?;
                    changes.push(change);
                }
                Some(existing) if existing != new => skipped_tags.push(name.to_string()),
                Some(_) => {}
            }
        }
    }

    if opts.prune {
        for (name, old) in repo.tracking_refs(remote)? {
            if refs.get(&format!("refs/heads/{name}")).is_none() {
                repo.delete_ref(&format!("refs/remotes/{remote}/{name}"))?;
                let change = RefChange {
                    kind: ChangeKind::Deleted,
                    name: name.clone(),
                    local: format!("{remote}/{name}"),
                    old: Some(old),
                    new: None,
                };
                announce(out)?;
                writeln!(out, "{}", describe(&change))?;
                changes.push(change);
            }
        }
    }
    for t in &skipped_tags {
        writeln!(
            out,
            "warning: tag {t} differs from the remote's and was left alone"
        )?;
    }
    Ok(FetchReport {
        changes,
        objects: object_count,
        refs,
        skipped_tags,
    })
}

/// One summary line in the style ` * [new branch]  main -> origin/main`.
pub fn describe(c: &RefChange) -> String {
    match c.kind {
        ChangeKind::NewBranch => format!(" * [new branch]      {} -> {}", c.name, c.local),
        ChangeKind::NewTag => format!(" * [new tag]         {} -> {}", c.name, c.local),
        ChangeKind::FastForward => {
            format!(
                "   {}..{}  {} -> {}",
                short(c.old),
                short(c.new),
                c.name,
                c.local
            )
        }
        ChangeKind::Forced => {
            format!(
                " + {}...{}  {} -> {} (forced update)",
                short(c.old),
                short(c.new),
                c.name,
                c.local
            )
        }
        ChangeKind::Deleted => format!(" - [deleted]         (none) -> {}", c.local),
    }
}

fn short(id: Option<Id>) -> String {
    id.map(|i| i.short(7))
        .unwrap_or_else(|| "0000000".to_string())
}
