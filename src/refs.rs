//! HEAD, branches, tags and revision parsing.

use std::fs;
use std::path::Path;

use crate::commit::Commit;
use crate::error::{Error, Result};
use crate::id::Id;
use crate::repo::Repo;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Head {
    Branch(String),
    Detached(Id),
}

/// Reject names that would be unsafe or ambiguous as ref names.
pub fn check_ref_name(name: &str) -> Result<()> {
    let bad = name.is_empty()
        || name.starts_with(['-', '/', '.'])
        || name.ends_with(['/', '.'])
        || name.ends_with(".lock")
        || name.contains("..")
        || name.contains("//")
        || name.contains("/.")
        || name
            .chars()
            .any(|c| c.is_control() || " ~^:?*[\\".contains(c))
        || name == "HEAD"
        || name == "@";
    if bad {
        return Err(Error::invalid(format!("invalid name: {name:?}")));
    }
    Ok(())
}

fn list_dir(base: &Path, rel: &str, out: &mut Vec<String>) -> Result<()> {
    let dir = if rel.is_empty() {
        base.to_path_buf()
    } else {
        base.join(rel)
    };
    if !dir.is_dir() {
        return Ok(());
    }
    let mut names: Vec<_> = fs::read_dir(&dir)?.collect::<std::io::Result<Vec<_>>>()?;
    names.sort_by_key(|e| e.file_name());
    for e in names {
        let name = e.file_name().to_string_lossy().into_owned();
        let path = if rel.is_empty() {
            name.clone()
        } else {
            format!("{rel}/{name}")
        };
        if e.path().is_dir() {
            list_dir(base, &path, out)?;
        } else if !name.ends_with(".tmp") {
            out.push(path);
        }
    }
    Ok(())
}

impl Repo {
    pub fn head(&self) -> Result<Head> {
        let text = fs::read_to_string(self.dir.join("HEAD"))?;
        let text = text.trim();
        if let Some(r) = text.strip_prefix("ref: refs/heads/") {
            check_ref_name(r)
                .map_err(|_| Error::corrupt(format!("HEAD names an invalid branch {r:?}")))?;
            return Ok(Head::Branch(r.to_string()));
        }
        Ok(Head::Detached(
            Id::from_hex(text).map_err(|_| Error::corrupt("HEAD is unreadable"))?,
        ))
    }

    pub fn set_head_branch(&self, name: &str) -> Result<()> {
        let old = self.head_commit().ok().flatten();
        fs::write(self.dir.join("HEAD"), format!("ref: refs/heads/{name}\n"))?;
        let new = self.read_ref(&format!("refs/heads/{name}"))?;
        if old != new {
            self.reflog_append("HEAD", old, new)?;
        }
        Ok(())
    }

    pub fn set_head_detached(&self, id: &Id) -> Result<()> {
        let old = self.head_commit().ok().flatten();
        fs::write(self.dir.join("HEAD"), format!("{id}\n"))?;
        if old != Some(*id) {
            self.reflog_append("HEAD", old, Some(*id))?;
        }
        Ok(())
    }

    pub fn read_ref(&self, full: &str) -> Result<Option<Id>> {
        match fs::read_to_string(self.dir.join(full)) {
            Ok(t) => Id::from_hex(t.trim())
                .map(Some)
                .map_err(|_| Error::corrupt(format!("ref {full} does not contain an object id"))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub fn write_ref(&self, full: &str, id: &Id) -> Result<()> {
        let old = self.read_ref(full).ok().flatten();
        let path = self.dir.join(full);
        fs::create_dir_all(path.parent().expect("ref path has a parent"))?;
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, format!("{id}\n"))?;
        fs::rename(&tmp, &path)?;
        if old != Some(*id) && full.starts_with("refs/heads/") {
            self.reflog_append(full, old, Some(*id))?;
            if let Ok(Head::Branch(b)) = self.head() {
                if full == format!("refs/heads/{b}") {
                    self.reflog_append("HEAD", old, Some(*id))?;
                }
            }
        }
        Ok(())
    }

    pub fn delete_ref(&self, full: &str) -> Result<bool> {
        let path = self.dir.join(full);
        if !path.is_file() {
            return Ok(false);
        }
        fs::remove_file(&path)?;
        if full.starts_with("refs/heads/") {
            self.reflog_delete(full)?;
        }
        // Drop now-empty namespace directories such as refs/heads/feature.
        let stop = self.dir.join("refs");
        let mut cur = path.parent().map(Path::to_path_buf);
        while let Some(d) = cur {
            if d.starts_with(&stop)
                && d != stop.join("heads")
                && d != stop.join("tags")
                && d != stop
            {
                if fs::remove_dir(&d).is_err() {
                    break;
                }
                cur = d.parent().map(Path::to_path_buf);
            } else {
                break;
            }
        }
        Ok(true)
    }

    fn list_refs(&self, namespace: &str) -> Result<Vec<(String, Id)>> {
        let base = self.dir.join("refs").join(namespace);
        let mut names = Vec::new();
        list_dir(&base, "", &mut names)?;
        let mut out = Vec::new();
        for n in names {
            if let Some(id) = self.read_ref(&format!("refs/{namespace}/{n}"))? {
                out.push((n, id));
            }
        }
        Ok(out)
    }

    pub fn branches(&self) -> Result<Vec<(String, Id)>> {
        self.list_refs("heads")
    }

    pub fn tags(&self) -> Result<Vec<(String, Id)>> {
        self.list_refs("tags")
    }

    /// Remote-tracking branches as `("origin/main", id)`.
    pub fn remote_refs(&self) -> Result<Vec<(String, Id)>> {
        self.list_refs("remotes")
    }

    /// Remote-tracking branches of one remote as `("main", id)`.
    pub fn tracking_refs(&self, remote: &str) -> Result<Vec<(String, Id)>> {
        let prefix = format!("{remote}/");
        Ok(self
            .list_refs("remotes")?
            .into_iter()
            .filter_map(|(n, id)| n.strip_prefix(&prefix).map(|b| (b.to_string(), id)))
            .collect())
    }

    /// The commit HEAD points at, or `None` on an unborn branch.
    pub fn head_commit(&self) -> Result<Option<Id>> {
        match self.head()? {
            Head::Branch(name) => self.read_ref(&format!("refs/heads/{name}")),
            Head::Detached(id) => Ok(Some(id)),
        }
    }

    /// Point the current branch (or detached HEAD) at `id`.
    pub fn advance_head(&self, id: &Id) -> Result<()> {
        match self.head()? {
            Head::Branch(name) => self.write_ref(&format!("refs/heads/{name}"), id),
            Head::Detached(_) => self.set_head_detached(id),
        }
    }

    pub fn read_commit(&self, id: &Id) -> Result<Commit> {
        Commit::read(&self.store, id)
    }

    /// Resolve `HEAD`, a branch, a tag, a (prefix of an) id, optionally
    /// followed by `~N` or `^` to step back along first parents.
    pub fn resolve(&self, spec: &str) -> Result<Id> {
        let (base, back) = match spec.find(['~', '^']) {
            None => (spec, 0usize),
            Some(i) => {
                let rest = &spec[i..];
                let n = if let Some(num) = rest.strip_prefix('~') {
                    if num.is_empty() {
                        1
                    } else {
                        num.parse()
                            .map_err(|_| Error::invalid(format!("bad revision {spec:?}")))?
                    }
                } else if rest == "^" {
                    1
                } else {
                    return Err(Error::invalid(format!("bad revision {spec:?}")));
                };
                (&spec[..i], n)
            }
        };
        let mut id = self.resolve_base(base, spec)?;
        for _ in 0..back {
            let c = self.read_commit(&id)?;
            id = *c.parents.first().ok_or_else(|| {
                Error::not_found(format!("{spec}: commit {} has no parent", id.short(8)))
            })?;
        }
        Ok(id)
    }

    /// `HEAD@{n}` or `branch@{n}`: where the ref pointed `n` moves ago.
    fn resolve_reflog(&self, base: &str, whole: &str) -> Result<Option<Id>> {
        let Some(at) = base.find("@{") else {
            return Ok(None);
        };
        let Some(num) = base[at + 2..].strip_suffix('}') else {
            return Ok(None);
        };
        let n: usize = num
            .parse()
            .map_err(|_| Error::invalid(format!("bad reflog index in {whole:?}")))?;
        let name = &base[..at];
        let refname = if name.is_empty() || name == "HEAD" || name == "@" {
            "HEAD".to_string()
        } else {
            format!("refs/heads/{name}")
        };
        let entries = self.reflog_read(&refname)?;
        let entry = entries.iter().rev().nth(n).ok_or_else(|| {
            Error::not_found(format!(
                "{whole}: the reflog for {refname} has only {} entries",
                entries.len()
            ))
        })?;
        entry
            .new
            .map(Some)
            .ok_or_else(|| Error::not_found(format!("{whole}: that entry deleted the ref")))
    }

    fn resolve_base(&self, base: &str, whole: &str) -> Result<Id> {
        if let Some(id) = self.resolve_reflog(base, whole)? {
            return Ok(id);
        }
        if base == "HEAD" || base == "@" {
            return self
                .head_commit()?
                .ok_or_else(|| Error::not_found("HEAD (no commits yet)".to_string()));
        }
        if let Some(id) = self.read_ref(&format!("refs/heads/{base}")).ok().flatten() {
            return Ok(id);
        }
        if let Some(id) = self.read_ref(&format!("refs/tags/{base}")).ok().flatten() {
            return Ok(id);
        }
        if let Some(id) = self
            .read_ref(&format!("refs/remotes/{base}"))
            .ok()
            .flatten()
        {
            return Ok(id);
        }
        if base.len() == 64 {
            if let Ok(id) = Id::from_hex(base) {
                if self.store.contains(&id) {
                    return Ok(id);
                }
            }
        }
        if base.len() >= 4 && base.bytes().all(|b| b.is_ascii_hexdigit()) {
            return self.store.resolve_prefix(base);
        }
        Err(Error::not_found(format!("revision {whole}")))
    }

    /// Like `resolve`, but also loads the commit (and checks it is one).
    pub fn resolve_commit(&self, spec: &str) -> Result<(Id, Commit)> {
        let id = self.resolve(spec)?;
        let commit = self.read_commit(&id)?;
        Ok((id, commit))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::temp_dir;
    use crate::tree::{self, FileMap};

    fn commit(repo: &Repo, parents: Vec<Id>, msg: &str) -> Id {
        let tree = tree::build(&repo.store, &FileMap::new()).unwrap();
        Commit {
            tree,
            parents,
            author: "T <t@t>".into(),
            time: 1,
            message: msg.into(),
        }
        .write(&repo.store)
        .unwrap()
    }

    #[test]
    fn ref_name_validation() {
        for ok in ["main", "feature/x", "v1.0", "a-b_c"] {
            assert!(check_ref_name(ok).is_ok(), "{ok}");
        }
        for bad in [
            "", "-x", "/x", "x/", ".x", "x.", "a..b", "a b", "a//b", "x.lock", "HEAD", "a~1",
            "a:b", "a/.b",
        ] {
            assert!(check_ref_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn head_and_branches() {
        let repo = Repo::init(&temp_dir("refs-head")).unwrap();
        assert_eq!(repo.head().unwrap(), Head::Branch("main".into()));
        assert_eq!(repo.head_commit().unwrap(), None);
        let c1 = commit(&repo, vec![], "one");
        repo.advance_head(&c1).unwrap();
        assert_eq!(repo.head_commit().unwrap(), Some(c1));
        repo.write_ref("refs/heads/feature/x", &c1).unwrap();
        let names: Vec<String> = repo.branches().unwrap().into_iter().map(|b| b.0).collect();
        assert_eq!(names, ["feature/x", "main"]);
        assert!(repo.delete_ref("refs/heads/feature/x").unwrap());
        assert!(!repo.delete_ref("refs/heads/feature/x").unwrap());
        assert!(!repo.dir.join("refs/heads/feature").exists());
        repo.set_head_detached(&c1).unwrap();
        assert_eq!(repo.head().unwrap(), Head::Detached(c1));
        repo.set_head_branch("main").unwrap();
        assert_eq!(repo.head().unwrap(), Head::Branch("main".into()));
    }

    #[test]
    fn resolve_variants() {
        let repo = Repo::init(&temp_dir("refs-resolve")).unwrap();
        let c1 = commit(&repo, vec![], "one");
        let c2 = commit(&repo, vec![c1], "two");
        let c3 = commit(&repo, vec![c2], "three");
        repo.advance_head(&c3).unwrap();
        repo.write_ref("refs/tags/v1", &c1).unwrap();
        assert_eq!(repo.resolve("HEAD").unwrap(), c3);
        assert_eq!(repo.resolve("main").unwrap(), c3);
        assert_eq!(repo.resolve("HEAD~1").unwrap(), c2);
        assert_eq!(repo.resolve("HEAD^").unwrap(), c2);
        assert_eq!(repo.resolve("main~2").unwrap(), c1);
        assert_eq!(repo.resolve("v1").unwrap(), c1);
        assert_eq!(repo.resolve(&c2.to_hex()).unwrap(), c2);
        assert_eq!(repo.resolve(&c2.to_hex()[..10]).unwrap(), c2);
        assert!(repo.resolve("HEAD~3").is_err());
        assert!(repo.resolve("HEAD~x").is_err());
        assert!(repo.resolve("nonsense").is_err());
        assert_eq!(repo.resolve_commit("HEAD~1").unwrap().1.message, "two");
    }

    #[test]
    fn unborn_head_does_not_resolve() {
        let repo = Repo::init(&temp_dir("refs-unborn")).unwrap();
        assert!(repo.resolve("HEAD").is_err());
    }
}

#[cfg(test)]
mod remote_ref_tests {
    use crate::testutil::{commit_file, repo};

    #[test]
    fn tracking_refs_are_listed_resolved_and_kept_by_gc() {
        let r = repo("remote-refs");
        let a = commit_file(&r, "f", "1\n", "1");
        let b = commit_file(&r, "f", "2\n", "2");
        r.write_ref("refs/remotes/origin/main", &a).unwrap();
        r.write_ref("refs/remotes/origin/feature/x", &b).unwrap();
        r.write_ref("refs/remotes/other/main", &b).unwrap();
        assert_eq!(r.remote_refs().unwrap().len(), 3);
        let t = r.tracking_refs("origin").unwrap();
        assert_eq!(
            t,
            vec![("feature/x".to_string(), b), ("main".to_string(), a)]
        );
        assert_eq!(r.resolve("origin/main").unwrap(), a);
        assert_eq!(r.resolve("origin/feature/x").unwrap(), b);
        assert!(r.resolve("origin/nope").is_err());
        assert!(crate::reach::roots(&r).unwrap().contains(&a));
        // A commit only reachable through a tracking ref must survive gc.
        r.write_ref("refs/heads/main", &b).unwrap();
        r.delete_ref("refs/remotes/other/main").unwrap();
        r.delete_ref("refs/remotes/origin/feature/x").unwrap();
        assert_eq!(r.tracking_refs("origin").unwrap().len(), 1);
        assert!(!r.dir.join("refs/remotes/origin/feature").exists());
    }
}

#[cfg(test)]
mod corrupt_ref_tests {
    use crate::testutil::{commit_file, repo};

    #[test]
    fn damaged_head_and_ref_files_are_reported_by_name() {
        let r = repo("corrupt-refs");
        commit_file(&r, "f", "1\n", "1");
        std::fs::write(r.dir.join("HEAD"), "ref: refs/heads/../../x\n").unwrap();
        assert!(r.head().unwrap_err().to_string().contains("invalid branch"));
        std::fs::write(r.dir.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(r.dir.join("refs/heads/main"), "zzzz\n").unwrap();
        let err = r.read_ref("refs/heads/main").unwrap_err().to_string();
        assert!(
            err.contains("refs/heads/main") && err.contains("object id"),
            "{err}"
        );
        assert!(r.branches().is_err());
    }
}
