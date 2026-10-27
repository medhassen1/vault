//! `push`: send local branches and tags to a remote.
//!
//! Safety rules, strictest first: a push that is not a fast-forward is
//! rejected unless forced; `--force-with-lease` forces only if the remote
//! still points where we last saw it; and every update carries the value we
//! saw when listing the remote so a concurrent change is noticed by the
//! server rather than silently overwritten.

use std::io::Write;
use std::time::Duration;

use crate::client::{Client, RemoteRefs};
use crate::error::{Error, Result};
use crate::history;
use crate::id::Id;
use crate::proto::Update;
use crate::refs::{check_ref_name, Head};
use crate::remote::Url;
use crate::repo::Repo;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// `src:dst`, `name`, or `:dst` (delete). Names are short (`main`, `v1`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefSpec {
    pub src: Option<String>,
    pub dst: String,
}

impl RefSpec {
    pub fn parse(text: &str) -> Result<RefSpec> {
        let text = text.strip_prefix('+').unwrap_or(text);
        let (src, dst) = match text.split_once(':') {
            Some((s, d)) => (
                if s.is_empty() {
                    None
                } else {
                    Some(s.to_string())
                },
                d.to_string(),
            ),
            None => (Some(text.to_string()), text.to_string()),
        };
        if dst.is_empty() {
            return Err(Error::invalid(format!(
                "bad refspec {text:?}: the destination is empty"
            )));
        }
        check_ref_name(
            dst.strip_prefix("refs/heads/")
                .or_else(|| dst.strip_prefix("refs/tags/"))
                .unwrap_or(&dst),
        )?;
        Ok(RefSpec { src, dst })
    }
}

#[derive(Clone, Debug, Default)]
pub struct PushOptions {
    /// Allow non-fast-forward updates.
    pub force: bool,
    /// Allow them only when the remote still matches our tracking branch.
    pub lease: bool,
    /// Record the remote branch as the upstream of the pushed branch.
    pub set_upstream: bool,
    /// Also push every local tag.
    pub tags: bool,
    /// Say what would happen without sending anything.
    pub dry_run: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Created,
    FastForward,
    Forced,
    Deleted,
    UpToDate,
    Rejected(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PushedRef {
    /// Full remote ref name.
    pub name: String,
    pub local: Option<String>,
    pub old: Option<Id>,
    pub new: Option<Id>,
    pub status: Status,
}

#[derive(Debug)]
pub struct PushReport {
    pub refs: Vec<PushedRef>,
}

impl PushReport {
    pub fn rejected(&self) -> usize {
        self.refs
            .iter()
            .filter(|r| matches!(r.status, Status::Rejected(_)))
            .count()
    }
}

/// Turn a short destination into a full ref name: an existing remote tag
/// keeps its namespace, a name the source is a tag for becomes a tag, and
/// anything else is a branch.
fn full_dst(repo: &Repo, spec: &RefSpec, remote: &RemoteRefs) -> String {
    if spec.dst.starts_with("refs/") {
        return spec.dst.clone();
    }
    let tag_here = spec.src.as_deref().is_some_and(|s| {
        repo.read_ref(&format!("refs/tags/{s}"))
            .ok()
            .flatten()
            .is_some()
            && repo
                .read_ref(&format!("refs/heads/{s}"))
                .ok()
                .flatten()
                .is_none()
    });
    if tag_here
        || (remote.get(&format!("refs/heads/{}", spec.dst)).is_none()
            && remote.get(&format!("refs/tags/{}", spec.dst)).is_some())
    {
        format!("refs/tags/{}", spec.dst)
    } else {
        format!("refs/heads/{}", spec.dst)
    }
}

fn local_target(repo: &Repo, src: &str) -> Result<Id> {
    repo.resolve(src)
        .map_err(|_| Error::invalid(format!("src refspec {src} does not match anything")))
}

/// The branch to push and where, when the user named nothing.
fn default_spec(repo: &Repo, remote: &str) -> Result<RefSpec> {
    let Head::Branch(b) = repo.head()? else {
        return Err(Error::invalid("you are not on a branch; name what to push"));
    };
    if let (Some(r), Some(m)) = (
        repo.config_get(&format!("branch.{b}.remote")),
        repo.config_get(&format!("branch.{b}.merge")),
    ) {
        if r == remote {
            return Ok(RefSpec {
                src: Some(b),
                dst: m,
            });
        }
    }
    Ok(RefSpec {
        src: Some(b.clone()),
        dst: b,
    })
}

pub fn push(
    repo: &Repo,
    remote: &str,
    specs: &[RefSpec],
    opts: &PushOptions,
    out: &mut dyn Write,
) -> Result<PushReport> {
    let r = repo.remote_get(remote)?;
    let url = Url::parse(&r.url)?;
    let mut client = Client::connect(&url, &repo.remote_token(remote), CONNECT_TIMEOUT)?;
    let report = push_with(repo, remote, &mut client, specs, opts, &r.url, out);
    client.close();
    report
}

pub fn push_with<S: std::io::Read + Write>(
    repo: &Repo,
    remote: &str,
    client: &mut Client<S>,
    specs: &[RefSpec],
    opts: &PushOptions,
    url: &str,
    out: &mut dyn Write,
) -> Result<PushReport> {
    let remote_refs = client.list_refs()?;
    let mut specs: Vec<RefSpec> = specs.to_vec();
    if specs.is_empty() && !opts.tags {
        specs.push(default_spec(repo, remote)?);
    }

    let mut planned: Vec<PushedRef> = Vec::new();
    let mut updates: Vec<Update> = Vec::new();
    let mut update_slots: Vec<usize> = Vec::new();

    let consider = |planned: &mut Vec<PushedRef>,
                    name: String,
                    local: Option<String>,
                    new: Option<Id>|
     -> Result<()> {
        let old = remote_refs.get(&name);
        let is_branch = name.starts_with("refs/heads/");
        let mut p = PushedRef {
            name: name.clone(),
            local,
            old,
            new,
            status: Status::Created,
        };
        match new {
            None => {
                if old.is_none() {
                    p.status = Status::Rejected("remote ref does not exist".into());
                } else {
                    p.status = Status::Deleted;
                }
            }
            Some(n) if old == Some(n) => p.status = Status::UpToDate,
            Some(n) => {
                if let Some(o) = old {
                    let forced_ok = opts.force || opts.lease;
                    if is_branch {
                        let known = repo.store.contains(&o);
                        let ff = known && history::is_ancestor(repo, &o, &n)?;
                        if ff {
                            p.status = Status::FastForward;
                        } else if forced_ok {
                            p.status = Status::Forced;
                        } else if !known {
                            p.status = Status::Rejected(
                                "fetch first: the remote has commits you do not have".into(),
                            );
                        } else {
                            p.status = Status::Rejected("non-fast-forward".into());
                        }
                    } else if opts.force {
                        p.status = Status::Forced;
                    } else {
                        p.status = Status::Rejected("tag already exists on the remote".into());
                    }
                }
            }
        }
        planned.push(p);
        Ok(())
    };

    for spec in &specs {
        let name = full_dst(repo, spec, &remote_refs);
        match &spec.src {
            Some(src) => {
                let id = local_target(repo, src)?;
                consider(&mut planned, name, Some(src.clone()), Some(id))?;
            }
            None => consider(&mut planned, name, None, None)?,
        }
    }
    if opts.tags {
        for (t, id) in repo.tags()? {
            consider(&mut planned, format!("refs/tags/{t}"), Some(t), Some(id))?;
        }
    }

    for (i, p) in planned.iter().enumerate() {
        if matches!(p.status, Status::Rejected(_) | Status::UpToDate) {
            continue;
        }
        let tracking = p
            .name
            .strip_prefix("refs/heads/")
            .map(|b| format!("refs/remotes/{remote}/{b}"));
        let lease_old = match (&tracking, opts.lease) {
            (Some(t), true) => repo.read_ref(t)?,
            _ => p.old,
        };
        updates.push(Update {
            name: p.name.clone(),
            old: lease_old,
            new: p.new,
            force: matches!(p.status, Status::Forced),
            check_old: true,
        });
        update_slots.push(i);
    }

    writeln!(out, "To {url}")?;
    if !updates.is_empty() && !opts.dry_run {
        let tips: Vec<Id> = remote_refs.refs.iter().map(|(_, id)| *id).collect();
        let results = client.push(&repo.store, &updates, &tips)?;
        for (slot, res) in update_slots.iter().zip(results) {
            if let Some(e) = res.error {
                planned[*slot].status = Status::Rejected(e);
            } else if let Some(b) = planned[*slot].name.strip_prefix("refs/heads/") {
                let t = format!("refs/remotes/{remote}/{b}");
                match planned[*slot].new {
                    Some(n) => repo.write_ref(&t, &n)?,
                    None => {
                        repo.delete_ref(&t)?;
                    }
                }
            }
        }
    }

    for p in &planned {
        writeln!(out, "{}", describe(p, opts.dry_run))?;
    }

    if opts.set_upstream && !opts.dry_run {
        for p in &planned {
            if let (Some(local), Some(b), false) = (
                &p.local,
                p.name.strip_prefix("refs/heads/"),
                matches!(p.status, Status::Rejected(_)),
            ) {
                if repo.read_ref(&format!("refs/heads/{local}"))?.is_some() {
                    repo.config_set(&format!("branch.{local}.remote"), remote)?;
                    repo.config_set(&format!("branch.{local}.merge"), b)?;
                    writeln!(out, "branch {local} set up to track {remote}/{b}")?;
                }
            }
        }
    }
    Ok(PushReport { refs: planned })
}

fn short(id: Option<Id>) -> String {
    id.map(|i| i.short(7)).unwrap_or_else(|| "0000000".into())
}

pub fn describe(p: &PushedRef, dry: bool) -> String {
    let src = p.local.clone().unwrap_or_else(|| "(none)".into());
    let dst = p
        .name
        .trim_start_matches("refs/heads/")
        .trim_start_matches("refs/tags/");
    let tag = if dry { " (dry run)" } else { "" };
    match &p.status {
        Status::Created => {
            let what = if p.name.starts_with("refs/tags/") {
                "new tag"
            } else {
                "new branch"
            };
            format!(" * [{what}]      {src} -> {dst}{tag}")
        }
        Status::FastForward => {
            format!("   {}..{}  {src} -> {dst}{tag}", short(p.old), short(p.new))
        }
        Status::Forced => format!(
            " + {}...{}  {src} -> {dst} (forced update){tag}",
            short(p.old),
            short(p.new)
        ),
        Status::Deleted => format!(" - [deleted]         {dst}{tag}"),
        Status::UpToDate => format!(" = [up to date]      {src} -> {dst}"),
        Status::Rejected(why) => format!(" ! [rejected]        {src} -> {dst} ({why})"),
    }
}
