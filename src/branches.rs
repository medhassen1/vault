//! Branch and tag management.

use std::io::Write;

use crate::error::{Error, Result};
use crate::history;
use crate::id::Id;
use crate::refs::{check_ref_name, Head};
use crate::repo::Repo;

pub fn list_branches(repo: &Repo, out: &mut dyn Write) -> Result<()> {
    let head = repo.head()?;
    let branches = repo.branches()?;
    if let Head::Detached(id) = &head {
        writeln!(out, "* (HEAD detached at {})", id.short(8))?;
    }
    if branches.is_empty() {
        if let Head::Branch(name) = &head {
            writeln!(out, "* {name} (no commits yet)")?;
        }
    }
    for (name, _) in branches {
        let current = head == Head::Branch(name.clone());
        writeln!(out, "{} {name}", if current { '*' } else { ' ' })?;
    }
    Ok(())
}

/// `branch -v`: tip, subject and, when set, the upstream and how far apart.
pub fn list_branches_verbose(repo: &Repo, out: &mut dyn Write) -> Result<()> {
    let head = repo.head()?;
    let width = repo
        .branches()?
        .iter()
        .map(|(n, _)| n.len())
        .max()
        .unwrap_or(0);
    for (name, tip) in repo.branches()? {
        let current = head == Head::Branch(name.clone());
        let subject = repo
            .read_commit(&tip)?
            .message
            .lines()
            .next()
            .unwrap_or("")
            .to_string();
        let mut line = format!(
            "{} {name:<width$} {} {subject}",
            if current { '*' } else { ' ' },
            tip.short(8)
        );
        if let Some((up, rel)) = crate::upstream::relation(repo, &name)? {
            use crate::upstream::Relation::*;
            let state = match rel {
                UpToDate => String::new(),
                Ahead(n) => format!(": ahead {n}"),
                Behind(n) => format!(": behind {n}"),
                Diverged { ahead, behind } => format!(": ahead {ahead}, behind {behind}"),
                Gone => ": gone".to_string(),
            };
            line.push_str(&format!(" [{}{state}]", up.name()));
        }
        writeln!(out, "{line}")?;
    }
    Ok(())
}

/// `branch -r`: remote-tracking branches.
pub fn list_remote_branches(repo: &Repo, out: &mut dyn Write) -> Result<()> {
    for (name, _) in repo.remote_refs()? {
        writeln!(out, "  {name}")?;
    }
    Ok(())
}

/// List only branches whose tip is (`merged`) or is not (`!merged`) already
/// contained in `target`; branches without commits are skipped.
pub fn list_branches_by_merge(
    repo: &Repo,
    target: &str,
    merged: bool,
    out: &mut dyn Write,
) -> Result<usize> {
    let target = repo.resolve(target)?;
    let head = repo.head()?;
    let mut shown = 0;
    for (name, tip) in repo.branches()? {
        if history::is_ancestor(repo, &tip, &target)? != merged {
            continue;
        }
        let current = head == Head::Branch(name.clone());
        writeln!(out, "{} {name}", if current { '*' } else { ' ' })?;
        shown += 1;
    }
    Ok(shown)
}

pub fn create_branch(repo: &Repo, name: &str, start: &str) -> Result<Id> {
    check_ref_name(name)?;
    let full = format!("refs/heads/{name}");
    if repo.read_ref(&full)?.is_some() {
        return Err(Error::invalid(format!(
            "a branch named {name:?} already exists"
        )));
    }
    let id = repo.resolve(start)?;
    repo.read_commit(&id)?;
    repo.write_ref(&full, &id)?;
    Ok(id)
}

/// Delete a branch. Refuses the current branch, and unmerged branches
/// unless `force`.
pub fn delete_branch(repo: &Repo, name: &str, force: bool) -> Result<Id> {
    let full = format!("refs/heads/{name}");
    let id = repo
        .read_ref(&full)?
        .ok_or_else(|| Error::not_found(format!("branch {name:?}")))?;
    if repo.head()? == Head::Branch(name.to_string()) {
        return Err(Error::invalid(format!(
            "cannot delete the checked-out branch {name:?}"
        )));
    }
    if !force {
        let merged = match repo.head_commit()? {
            Some(head) => history::is_ancestor(repo, &id, &head)?,
            None => false,
        };
        if !merged {
            return Err(Error::invalid(format!(
                "branch {name:?} is not fully merged; use -D to delete it anyway"
            )));
        }
    }
    repo.delete_ref(&full)?;
    Ok(id)
}

pub fn list_tags(repo: &Repo, out: &mut dyn Write) -> Result<()> {
    for (name, _) in repo.tags()? {
        writeln!(out, "{name}")?;
    }
    Ok(())
}

pub fn create_tag(repo: &Repo, name: &str, rev: &str) -> Result<Id> {
    check_ref_name(name)?;
    let full = format!("refs/tags/{name}");
    if repo.read_ref(&full)?.is_some() {
        return Err(Error::invalid(format!("tag {name:?} already exists")));
    }
    let id = repo.resolve(rev)?;
    repo.read_commit(&id)?;
    repo.write_ref(&full, &id)?;
    Ok(id)
}

pub fn delete_tag(repo: &Repo, name: &str) -> Result<Id> {
    let full = format!("refs/tags/{name}");
    let id = repo
        .read_ref(&full)?
        .ok_or_else(|| Error::not_found(format!("tag {name:?}")))?;
    repo.delete_ref(&full)?;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stage::{self, CommitOptions};
    use crate::testutil::{capture, put, repo};

    fn commit(r: &Repo, f: &str, t: i64) -> Id {
        put(r, f, f);
        stage::add(r, &r.root, &[f.to_string()]).unwrap();
        let opts = CommitOptions {
            message: f.into(),
            all: false,
            allow_empty: false,
            time: Some(t),
            amend: false,
        };
        stage::commit(r, &opts, &mut Vec::new()).unwrap()
    }

    #[test]
    fn create_list_and_validate_branches() {
        let r = repo("branches-basic");
        assert!(capture(|o| list_branches(&r, o)).contains("* main (no commits yet)"));
        assert!(create_branch(&r, "dev", "HEAD").is_err());
        let c1 = commit(&r, "a", 1);
        assert_eq!(create_branch(&r, "dev", "HEAD").unwrap(), c1);
        assert!(create_branch(&r, "dev", "HEAD").is_err());
        assert!(create_branch(&r, "bad name", "HEAD").is_err());
        assert!(create_branch(&r, "x", "nonexistent").is_err());
        assert_eq!(capture(|o| list_branches(&r, o)), "  dev\n* main\n");
        r.set_head_detached(&c1).unwrap();
        assert!(capture(|o| list_branches(&r, o)).starts_with("* (HEAD detached at "));
    }

    #[test]
    fn delete_rules() {
        let r = repo("branches-delete");
        let c1 = commit(&r, "a", 1);
        create_branch(&r, "merged", "HEAD").unwrap();
        let c2 = commit(&r, "b", 2);
        r.write_ref("refs/heads/ahead", &c2).unwrap();
        r.write_ref("refs/heads/side", &c1).unwrap();
        r.set_head_branch("side").unwrap();
        assert!(delete_branch(&r, "side", true).is_err(), "current branch");
        assert!(delete_branch(&r, "ahead", false).is_err(), "unmerged");
        assert_eq!(delete_branch(&r, "ahead", true).unwrap(), c2);
        assert!(delete_branch(&r, "merged", false).is_ok());
        assert!(delete_branch(&r, "ghost", false).is_err());
    }

    #[test]
    fn tags() {
        let r = repo("branches-tags");
        let c1 = commit(&r, "a", 1);
        commit(&r, "b", 2);
        assert_eq!(create_tag(&r, "v1", "HEAD~1").unwrap(), c1);
        assert!(create_tag(&r, "v1", "HEAD").is_err());
        assert!(create_tag(&r, "bad..name", "HEAD").is_err());
        create_tag(&r, "v2", "HEAD").unwrap();
        assert_eq!(capture(|o| list_tags(&r, o)), "v1\nv2\n");
        assert_eq!(delete_tag(&r, "v1").unwrap(), c1);
        assert!(delete_tag(&r, "v1").is_err());
        assert_eq!(capture(|o| list_tags(&r, o)), "v2\n");
    }
}
