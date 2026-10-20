//! Plumbing commands: `cat-file`, `hash-object`, `ls-tree`, `ls-files`.

use std::io::Write;
use std::path::Path;

use crate::error::{Error, Result};
use crate::id::Id;
use crate::object::{self, Kind};
use crate::repo::Repo;
use crate::tree::{self, Mode};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CatMode {
    Type,
    Size,
    Pretty,
}

pub fn cat_file(repo: &Repo, mode: CatMode, spec: &str, out: &mut dyn Write) -> Result<()> {
    let id = repo.resolve(spec)?;
    let (kind, body) = repo.store.read(&id)?;
    match mode {
        CatMode::Type => writeln!(out, "{}", kind.name())?,
        CatMode::Size => writeln!(out, "{}", body.len())?,
        CatMode::Pretty => match kind {
            Kind::Blob | Kind::Commit => out.write_all(&body)?,
            Kind::Tree => {
                for e in tree::decode(&body)? {
                    writeln!(
                        out,
                        "{} {} {}\t{}",
                        e.mode.octal(),
                        e.mode.kind().name(),
                        e.id,
                        e.name
                    )?;
                }
            }
        },
    }
    Ok(())
}

/// Hash a file as a blob, optionally storing it.
pub fn hash_object(repo: &Repo, cwd: &Path, path: &str, write: bool) -> Result<Id> {
    let full = if Path::new(path).is_absolute() {
        Path::new(path).to_path_buf()
    } else {
        cwd.join(path)
    };
    let data =
        std::fs::read(&full).map_err(|e| Error::invalid(format!("cannot read {path}: {e}")))?;
    if write {
        repo.store.write(Kind::Blob, &data)
    } else {
        Ok(object::hash(Kind::Blob, &data))
    }
}

/// List a tree (or the tree of a commit). With `recursive`, expands
/// directories and prints only files.
pub fn ls_tree(repo: &Repo, spec: &str, recursive: bool, out: &mut dyn Write) -> Result<()> {
    let id = repo.resolve(spec)?;
    let tree_id = match repo.store.read(&id)? {
        (Kind::Commit, body) => crate::commit::Commit::decode(&body)?.tree,
        (Kind::Tree, _) => id,
        (kind, _) => {
            return Err(Error::invalid(format!(
                "{spec} is a {}, not a tree",
                kind.name()
            )))
        }
    };
    if recursive {
        for (path, (mode, id)) in tree::flatten(&repo.store, &tree_id)? {
            writeln!(out, "{} blob {id}\t{path}", mode.octal())?;
        }
    } else {
        for e in tree::read(&repo.store, &tree_id)? {
            writeln!(
                out,
                "{} {} {}\t{}",
                e.mode.octal(),
                e.mode.kind().name(),
                e.id,
                e.name
            )?;
        }
    }
    Ok(())
}

/// Print every path in the index.
pub fn ls_files(repo: &Repo, out: &mut dyn Write) -> Result<()> {
    for path in repo.load_index()?.files.keys() {
        writeln!(out, "{path}")?;
    }
    Ok(())
}

pub fn mode_name(mode: Mode) -> &'static str {
    match mode {
        Mode::File => "file",
        Mode::Exec => "executable",
        Mode::Dir => "directory",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stage::{self, CommitOptions};
    use crate::testutil::{capture, put, repo};

    fn setup(name: &str) -> Repo {
        let r = repo(name);
        put(&r, "a.txt", "alpha\n");
        put(&r, "dir/b.txt", "beta\n");
        stage::add(&r, &r.root, &[".".to_string()]).unwrap();
        let opts = CommitOptions {
            message: "init".into(),
            all: false,
            allow_empty: false,
            time: Some(1),
            amend: false,
        };
        stage::commit(&r, &opts, &mut Vec::new()).unwrap();
        r
    }

    #[test]
    fn cat_file_modes() {
        let r = setup("inspect-cat");
        assert_eq!(
            capture(|o| cat_file(&r, CatMode::Type, "HEAD", o)),
            "commit\n"
        );
        let body = capture(|o| cat_file(&r, CatMode::Pretty, "HEAD", o));
        assert!(
            body.starts_with("tree ") && body.contains("\n\ninit\n"),
            "{body}"
        );
        let size = capture(|o| cat_file(&r, CatMode::Size, "HEAD", o));
        assert_eq!(size.trim().parse::<usize>().unwrap(), body.len());
        let tree_id = r.read_commit(&r.resolve("HEAD").unwrap()).unwrap().tree;
        let listing = capture(|o| cat_file(&r, CatMode::Pretty, &tree_id.to_hex(), o));
        assert!(
            listing.contains("blob")
                && listing.contains("\ta.txt")
                && listing.contains("40000 tree"),
            "{listing}"
        );
        let mut sink = Vec::new();
        assert!(cat_file(&r, CatMode::Type, "nope", &mut sink).is_err());
    }

    #[test]
    fn hash_object_matches_stored_blob() {
        let r = setup("inspect-hash");
        let plain = hash_object(&r, &r.root, "a.txt", false).unwrap();
        assert_eq!(plain, object::hash(Kind::Blob, b"alpha\n"));
        assert!(r.store.contains(&plain));
        put(&r, "new.txt", "unstored\n");
        let id = hash_object(&r, &r.root, "new.txt", false).unwrap();
        assert!(!r.store.contains(&id));
        assert_eq!(hash_object(&r, &r.root, "new.txt", true).unwrap(), id);
        assert!(r.store.contains(&id));
        assert!(hash_object(&r, &r.root, "missing", false).is_err());
    }

    #[test]
    fn ls_tree_and_ls_files() {
        let r = setup("inspect-ls");
        let flat = capture(|o| ls_tree(&r, "HEAD", false, o));
        let names: Vec<&str> = flat
            .lines()
            .map(|l| l.rsplit('\t').next().unwrap())
            .collect();
        assert_eq!(names, ["a.txt", "dir"]);
        let deep = capture(|o| ls_tree(&r, "HEAD", true, o));
        let names: Vec<&str> = deep
            .lines()
            .map(|l| l.rsplit('\t').next().unwrap())
            .collect();
        assert_eq!(names, ["a.txt", "dir/b.txt"]);
        assert_eq!(capture(|o| ls_files(&r, o)), "a.txt\ndir/b.txt\n");
        let blob = r
            .resolve(
                &crate::tree::flatten(
                    &r.store,
                    &r.read_commit(&r.resolve("HEAD").unwrap()).unwrap().tree,
                )
                .unwrap()["a.txt"]
                    .1
                    .to_hex(),
            )
            .unwrap();
        let mut sink = Vec::new();
        assert!(ls_tree(&r, &blob.to_hex(), false, &mut sink).is_err());
    }

    #[test]
    fn mode_names() {
        assert_eq!(mode_name(Mode::Exec), "executable");
        assert_eq!(mode_name(Mode::Dir), "directory");
    }
}
