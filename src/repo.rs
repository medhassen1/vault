//! A repository on disk: layout, discovery, configuration and identity.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::error::{Error, Result};
use crate::index::Index;
use crate::store::Store;

pub const VAULT_DIR: &str = ".vault";
pub const IGNORE_FILE: &str = ".vaultignore";

#[derive(Debug, Clone)]
pub struct Repo {
    /// Absolute path of the working tree root.
    pub root: PathBuf,
    /// `<root>/.vault`
    pub dir: PathBuf,
    pub store: Store,
}

impl Repo {
    /// Create a new repository at `path` (which is created if needed).
    pub fn init(path: &Path) -> Result<Repo> {
        fs::create_dir_all(path)?;
        let root = path.canonicalize()?;
        let dir = root.join(VAULT_DIR);
        if dir.exists() {
            return Err(Error::invalid(format!(
                "{} already contains a vault repository",
                root.display()
            )));
        }
        fs::create_dir_all(dir.join("objects"))?;
        fs::create_dir_all(dir.join("refs").join("heads"))?;
        fs::create_dir_all(dir.join("refs").join("tags"))?;
        fs::write(dir.join("HEAD"), "ref: refs/heads/main\n")?;
        Repo::open(&root)
    }

    /// Open the repository whose working tree root is exactly `root`.
    pub fn open(root: &Path) -> Result<Repo> {
        let root = root.canonicalize()?;
        let dir = root.join(VAULT_DIR);
        if !dir.is_dir() {
            return Err(Error::not_found(format!(
                "repository at {}",
                root.display()
            )));
        }
        let store = Store::new(dir.join("objects"));
        Ok(Repo { root, dir, store })
    }

    /// Find the repository containing `start`, searching parent directories.
    pub fn discover(start: &Path) -> Result<Repo> {
        let mut cur = start.canonicalize()?;
        loop {
            if cur.join(VAULT_DIR).is_dir() {
                return Repo::open(&cur);
            }
            if !cur.pop() {
                return Err(Error::invalid(
                    "not a vault repository (or any parent directory); run `vault init`",
                ));
            }
        }
    }

    pub fn index_path(&self) -> PathBuf {
        self.dir.join("index")
    }

    pub fn load_index(&self) -> Result<Index> {
        Index::load(&self.index_path())
    }

    pub fn save_index(&self, index: &Index) -> Result<()> {
        index.save(&self.index_path())
    }

    fn config_path(&self) -> PathBuf {
        self.dir.join("config")
    }

    fn read_config(&self) -> Vec<(String, String)> {
        let text = fs::read_to_string(self.config_path()).unwrap_or_default();
        text.lines()
            .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
            .filter_map(|l| l.split_once('='))
            .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
            .collect()
    }

    pub fn config_get(&self, key: &str) -> Option<String> {
        self.read_config()
            .into_iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
    }

    pub fn config_set(&self, key: &str, value: &str) -> Result<()> {
        if key.is_empty() || key.contains(['=', '\n', ' ']) || value.contains('\n') {
            return Err(Error::invalid("invalid config key or value"));
        }
        let mut entries = self.read_config();
        match entries.iter_mut().find(|(k, _)| k == key) {
            Some(e) => e.1 = value.to_string(),
            None => entries.push((key.to_string(), value.to_string())),
        }
        let text: String = entries
            .iter()
            .map(|(k, v)| format!("{k} = {v}\n"))
            .collect();
        fs::write(self.config_path(), text)?;
        Ok(())
    }

    /// Remove every entry whose key equals `key` or starts with `prefix`
    /// (pass `None` to match by exact key only). Returns how many went.
    pub fn config_unset(&self, key: &str, prefix: Option<&str>) -> Result<usize> {
        let entries = self.read_config();
        let before = entries.len();
        let kept: Vec<_> = entries
            .into_iter()
            .filter(|(k, _)| k != key && !prefix.is_some_and(|p| k.starts_with(p)))
            .collect();
        let removed = before - kept.len();
        if removed > 0 {
            let text: String = kept.iter().map(|(k, v)| format!("{k} = {v}\n")).collect();
            fs::write(self.config_path(), text)?;
        }
        Ok(removed)
    }

    pub fn config_list(&self) -> Vec<(String, String)> {
        self.read_config()
    }

    /// `Name <email>` from the environment or the repository config.
    pub fn author(&self) -> Result<String> {
        let name = std::env::var("VAULT_AUTHOR_NAME")
            .ok()
            .or_else(|| self.config_get("user.name"));
        let email = std::env::var("VAULT_AUTHOR_EMAIL")
            .ok()
            .or_else(|| self.config_get("user.email"));
        match (name, email) {
            (Some(n), Some(e)) if !n.is_empty() && !e.is_empty() => Ok(format!("{n} <{e}>")),
            _ => Err(Error::invalid(
                "author identity unknown; run `vault config user.name \"Your Name\"` and \
                 `vault config user.email you@example.com`",
            )),
        }
    }

    /// Commit timestamp: `VAULT_DATE` (unix seconds) if set, else the clock.
    pub fn now(&self) -> i64 {
        if let Some(t) = std::env::var("VAULT_DATE")
            .ok()
            .and_then(|s| s.trim().parse().ok())
        {
            return t;
        }
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::temp_dir;

    #[test]
    fn init_creates_layout_and_refuses_twice() {
        let dir = temp_dir("repo-init");
        let repo = Repo::init(&dir).unwrap();
        assert!(repo.dir.join("objects").is_dir());
        assert!(repo.dir.join("refs/heads").is_dir());
        assert_eq!(
            fs::read_to_string(repo.dir.join("HEAD")).unwrap(),
            "ref: refs/heads/main\n"
        );
        assert!(Repo::init(&dir).is_err());
    }

    #[test]
    fn discover_walks_up_from_subdirectories() {
        let dir = temp_dir("repo-discover");
        let repo = Repo::init(&dir).unwrap();
        let deep = dir.join("a/b/c");
        fs::create_dir_all(&deep).unwrap();
        assert_eq!(Repo::discover(&deep).unwrap().root, repo.root);
        let outside = temp_dir("repo-outside");
        assert!(Repo::discover(&outside).is_err());
    }

    #[test]
    fn config_set_get_and_update() {
        let repo = Repo::init(&temp_dir("repo-config")).unwrap();
        assert_eq!(repo.config_get("user.name"), None);
        repo.config_set("user.name", "Ada").unwrap();
        repo.config_set("user.email", "ada@example.com").unwrap();
        repo.config_set("user.name", "Ada L").unwrap();
        assert_eq!(repo.config_get("user.name").as_deref(), Some("Ada L"));
        assert_eq!(repo.config_list().len(), 2);
        assert!(repo.config_set("bad key", "v").is_err());
        assert!(repo.config_set("k", "line\nbreak").is_err());
    }
}

#[cfg(test)]
mod config_unset_tests {
    use crate::testutil::repo;

    #[test]
    fn unset_removes_exact_keys_and_prefixes() {
        let r = repo("cfg-unset");
        r.config_set("remote.origin.url", "u").unwrap();
        r.config_set("remote.origin.token", "t").unwrap();
        r.config_set("remote.other.url", "o").unwrap();
        assert_eq!(r.config_unset("remote.other.url", None).unwrap(), 1);
        assert_eq!(r.config_unset("x", Some("remote.origin.")).unwrap(), 2);
        assert_eq!(r.config_unset("missing", None).unwrap(), 0);
        assert!(r.config_get("remote.origin.url").is_none());
        assert_eq!(r.config_get("user.name").as_deref(), Some("Test User"));
    }
}
