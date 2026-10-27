//! The receiving side of a push: validate updates and apply them.
//!
//! Everything a peer sends is untrusted. Objects are verified before they
//! are stored, ref names are restricted to branches and tags, and updates
//! happen while holding the repository's receive lock so that two pushes
//! cannot both think they were fast-forwards.

use std::time::Duration;

use crate::error::{Error, Result};
use crate::history;
use crate::id::Id;
use crate::lockfile::LockFile;
use crate::object::Kind;
use crate::proto::{Update, UpdateResult};
use crate::refs::{check_ref_name, Head};
use crate::repo::Repo;
use crate::switch;
use crate::thinpack::{self, Unpacked};

pub const LOCK_NAME: &str = "receive.lock";
const LOCK_WAIT: Duration = Duration::from_secs(5);

/// `refs/heads/x` or `refs/tags/x` with a valid `x`; nothing else may be
/// touched remotely.
pub fn check_remote_ref(name: &str) -> Result<()> {
    let rest = name
        .strip_prefix("refs/heads/")
        .or_else(|| name.strip_prefix("refs/tags/"))
        .ok_or_else(|| {
            Error::invalid(format!(
                "refusing to update {name:?}: only branches and tags can be pushed"
            ))
        })?;
    check_ref_name(rest)
}

/// Verify, store and apply a push. Per-ref problems come back as results;
/// a malformed pack fails the whole push.
pub fn receive_push(
    repo: &Repo,
    updates: &[Update],
    objects: &[Unpacked],
) -> Result<Vec<UpdateResult>> {
    thinpack::check_closed(&repo.store, objects)?;
    thinpack::store_all(&repo.store, objects)?;
    let _lock = LockFile::acquire(&repo.dir, LOCK_NAME, LOCK_WAIT)?;
    let mut results = Vec::with_capacity(updates.len());
    for u in updates {
        let error = apply_one(repo, u).err().map(|e| e.to_string());
        results.push(UpdateResult {
            name: u.name.clone(),
            error,
        });
    }
    Ok(results)
}

fn current_branch(repo: &Repo) -> Option<String> {
    match repo.head() {
        Ok(Head::Branch(b)) => Some(b),
        _ => None,
    }
}

fn apply_one(repo: &Repo, u: &Update) -> Result<()> {
    check_remote_ref(&u.name)?;
    let current = repo.read_ref(&u.name)?;
    if u.check_old && current != u.old {
        return Err(Error::invalid(
            "stale info: the remote ref changed since it was last fetched",
        ));
    }
    let is_branch = u.name.starts_with("refs/heads/");
    let checked_out =
        is_branch && current_branch(repo).is_some_and(|b| u.name == format!("refs/heads/{b}"));

    let Some(new) = u.new else {
        if current.is_none() {
            return Err(Error::not_found(format!("ref {}", u.name)));
        }
        if checked_out {
            return Err(Error::invalid("refusing to delete the checked-out branch"));
        }
        repo.delete_ref(&u.name)?;
        return Ok(());
    };

    match repo.store.read(&new) {
        Ok((Kind::Commit, _)) => {}
        Ok(_) => return Err(Error::invalid(format!("{} is not a commit", new.short(12)))),
        Err(_) => return Err(Error::not_found(format!("object {}", new.short(12)))),
    }
    if current == Some(new) {
        return Ok(());
    }
    if let Some(cur) = current {
        if !u.force {
            if !is_branch {
                return Err(Error::invalid(format!(
                    "tag {} already exists; use force to move it",
                    u.name
                )));
            }
            if !history::is_ancestor(repo, &cur, &new)? {
                return Err(Error::invalid(
                    "non-fast-forward: fetch and integrate the remote changes first",
                ));
            }
        }
    }
    if checked_out {
        update_checked_out(repo, &u.name, &new)?;
    } else {
        repo.write_ref(&u.name, &new)?;
    }
    Ok(())
}

/// Moving the branch that is checked out here would leave the working tree
/// stale, so it is refused unless the repository opted in.
fn update_checked_out(repo: &Repo, name: &str, new: &Id) -> Result<()> {
    match repo.config_get("receive.denyCurrentBranch").as_deref() {
        Some("updateInstead") => {
            repo.ensure_no_operation()?;
            crate::apply::ensure_clean_tracked(repo)?;
            switch::switch_tree(repo, new)?;
            repo.write_ref(name, new)
        }
        _ => Err(Error::invalid(
            "refusing to update the checked-out branch; push another branch or set \
             `receive.denyCurrentBranch` to `updateInstead` on the remote",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::negotiate::select;
    use crate::testutil::{commit_file, raw_commit, repo};
    use crate::thinpack::Limits;

    fn up(name: &str, old: Option<Id>, new: Option<Id>) -> Update {
        Update {
            name: name.into(),
            old,
            new,
            force: false,
            check_old: false,
        }
    }

    /// Objects of `tip` (minus what `have` covers) ready to receive.
    fn pack(from: &Repo, to: &Repo, tip: Id, have: &[Id]) -> Vec<Unpacked> {
        let built =
            thinpack::build(&from.store, &select(&from.store, &[tip], have).unwrap()).unwrap();
        thinpack::parse(&to.store, &built.bytes, built.objects, &Limits::default()).unwrap()
    }

    fn err_of(r: &UpdateResult) -> String {
        r.error.clone().unwrap_or_default()
    }

    fn server(name: &str) -> Repo {
        let s = repo(name);
        s.set_head_branch("parking").unwrap();
        s
    }

    #[test]
    fn creating_and_fast_forwarding_a_branch() {
        let client = repo("rcv-ff-c");
        let c1 = commit_file(&client, "f", "1\n", "1");
        let c2 = commit_file(&client, "f", "2\n", "2");
        let s = server("rcv-ff-s");
        let res = receive_push(
            &s,
            &[up("refs/heads/main", None, Some(c1))],
            &pack(&client, &s, c1, &[]),
        )
        .unwrap();
        assert_eq!(res[0].error, None);
        assert_eq!(s.read_ref("refs/heads/main").unwrap(), Some(c1));
        let res = receive_push(
            &s,
            &[up("refs/heads/main", Some(c1), Some(c2))],
            &pack(&client, &s, c2, &[c1]),
        )
        .unwrap();
        assert_eq!(res[0].error, None);
        assert_eq!(s.read_ref("refs/heads/main").unwrap(), Some(c2));
        assert!(!s.dir.join(LOCK_NAME).exists());
    }

    #[test]
    fn non_fast_forward_stale_and_missing_updates_are_rejected() {
        let client = repo("rcv-nff-c");
        let base = commit_file(&client, "f", "1\n", "base");
        let mine = commit_file(&client, "f", "mine\n", "mine");
        let s = server("rcv-nff-s");
        let theirs = commit_file(&s, "g", "theirs\n", "theirs");
        s.write_ref("refs/heads/main", &theirs).unwrap();
        let objs = pack(&client, &s, mine, &[]);
        let res = receive_push(
            &s,
            &[up("refs/heads/main", Some(theirs), Some(mine))],
            &objs,
        )
        .unwrap();
        assert!(err_of(&res[0]).contains("non-fast-forward"), "{:?}", res[0]);
        assert_eq!(s.read_ref("refs/heads/main").unwrap(), Some(theirs));

        let mut forced = up("refs/heads/main", Some(theirs), Some(mine));
        forced.force = true;
        forced.check_old = true;
        assert_eq!(
            receive_push(&s, &[forced.clone()], &[]).unwrap()[0].error,
            None
        );
        assert_eq!(s.read_ref("refs/heads/main").unwrap(), Some(mine));

        // The lease now fails because the ref is no longer at `theirs`.
        let res = receive_push(&s, &[forced], &[]).unwrap();
        assert!(err_of(&res[0]).contains("stale"), "{:?}", res[0]);

        let res =
            receive_push(&s, &[up("refs/heads/ghost", None, Some(Id([4; 32])))], &[]).unwrap();
        assert!(err_of(&res[0]).contains("not found"), "{:?}", res[0]);
        let _ = base;
    }

    #[test]
    fn bad_names_non_commits_and_tag_moves_are_rejected() {
        let client = repo("rcv-bad-c");
        let c1 = commit_file(&client, "f", "1\n", "1");
        let c2 = commit_file(&client, "f", "2\n", "2");
        let s = server("rcv-bad-s");
        let objs = pack(&client, &s, c2, &[]);
        let tree = client.read_commit(&c2).unwrap().tree;
        let updates = vec![
            up("refs/heads/../escape", None, Some(c2)),
            up("refs/remotes/origin/x", None, Some(c2)),
            up("HEAD", None, Some(c2)),
            up("refs/heads/tree", None, Some(tree)),
            up("refs/tags/v1", None, Some(c1)),
            up("refs/tags/v1", Some(c1), Some(c2)),
        ];
        let res = receive_push(&s, &updates, &objs).unwrap();
        for i in 0..4 {
            assert!(
                res[i].error.is_some(),
                "update {i} should fail: {:?}",
                res[i]
            );
        }
        assert_eq!(res[4].error, None);
        assert!(err_of(&res[5]).contains("already exists"), "{:?}", res[5]);
        assert!(s.read_ref("refs/heads/tree").unwrap().is_none());
        assert!(!s.dir.join("escape").exists());
    }

    #[test]
    fn deleting_refs_but_not_the_checked_out_branch() {
        let client = repo("rcv-del-c");
        let c1 = commit_file(&client, "f", "1\n", "1");
        let s = server("rcv-del-s");
        let objs = pack(&client, &s, c1, &[]);
        receive_push(&s, &[up("refs/heads/topic", None, Some(c1))], &objs).unwrap();
        s.write_ref("refs/heads/parking", &c1).unwrap();
        let res = receive_push(
            &s,
            &[
                up("refs/heads/topic", None, None),
                up("refs/heads/parking", None, None),
                up("refs/heads/none", None, None),
            ],
            &[],
        )
        .unwrap();
        assert_eq!(res[0].error, None);
        assert!(
            err_of(&res[1]).contains("checked-out") || err_of(&res[1]).contains("refusing"),
            "{:?}",
            res[1]
        );
        assert!(res[2].error.is_some());
        assert!(s.read_ref("refs/heads/topic").unwrap().is_none());
    }

    #[test]
    fn the_checked_out_branch_is_protected_unless_the_repo_opts_in() {
        let client = repo("rcv-co-c");
        let c1 = commit_file(&client, "f", "1\n", "1");
        let c2 = commit_file(&client, "f", "2\n", "2");
        let s = repo("rcv-co-s"); // HEAD is main
        let objs = pack(&client, &s, c2, &[]);
        let res = receive_push(&s, &[up("refs/heads/main", None, Some(c1))], &objs).unwrap();
        assert!(err_of(&res[0]).contains("checked-out"), "{:?}", res[0]);

        s.config_set("receive.denyCurrentBranch", "updateInstead")
            .unwrap();
        let res = receive_push(&s, &[up("refs/heads/main", None, Some(c1))], &[]).unwrap();
        assert_eq!(res[0].error, None, "{:?}", res[0]);
        assert_eq!(crate::testutil::read(&s, "f"), "1\n");
        let res = receive_push(&s, &[up("refs/heads/main", Some(c1), Some(c2))], &[]).unwrap();
        assert_eq!(res[0].error, None, "{:?}", res[0]);
        assert_eq!(crate::testutil::read(&s, "f"), "2\n");

        // Local edits block the update and nothing changes.
        crate::testutil::put(&s, "f", "dirty\n");
        let c3 = commit_file(&client, "f", "3\n", "3");
        let objs = pack(&client, &s, c3, &[c2]);
        let res = receive_push(&s, &[up("refs/heads/main", Some(c2), Some(c3))], &objs).unwrap();
        assert!(res[0].error.is_some());
        assert_eq!(s.read_ref("refs/heads/main").unwrap(), Some(c2));
        assert_eq!(crate::testutil::read(&s, "f"), "dirty\n");
    }

    #[test]
    fn an_unclosed_pack_fails_the_whole_push() {
        let client = repo("rcv-open-c");
        commit_file(&client, "f", "1\n", "1");
        let c2 = commit_file(&client, "f", "2\n", "2");
        let s = server("rcv-open-s");
        let sel = crate::negotiate::Selection {
            commits: vec![c2],
            ..Default::default()
        };
        let built = thinpack::build(&client.store, &sel).unwrap();
        let objs =
            thinpack::parse(&s.store, &built.bytes, built.objects, &Limits::default()).unwrap();
        assert!(receive_push(&s, &[up("refs/heads/x", None, Some(c2))], &objs).is_err());
        assert!(
            !s.store.contains(&c2),
            "nothing may be stored from a pack that is not closed"
        );
        let _ = raw_commit;
    }

    #[test]
    fn remote_ref_names_are_checked() {
        for ok in ["refs/heads/main", "refs/heads/feature/x", "refs/tags/v1.0"] {
            check_remote_ref(ok).unwrap();
        }
        for bad in [
            "main",
            "refs/heads/",
            "refs/heads/a..b",
            "refs/heads/-x",
            "refs/other/x",
            "refs/heads/x.lock",
            "../x",
        ] {
            assert!(check_remote_ref(bad).is_err(), "{bad}");
        }
    }
}
