//! Named remotes: URLs and their configuration.
//!
//! A remote URL looks like `vault://host:port/path/to/repo`. The path is
//! relative to the directory the server was started with (`vault serve
//! --root`). An access token can be stored with the remote
//! (`remote.<name>.token`) or supplied in the `VAULT_TOKEN` environment
//! variable.

use crate::error::{Error, Result};
use crate::repo::Repo;

pub const DEFAULT_PORT: u16 = 4177;
const SCHEME: &str = "vault://";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Url {
    pub host: String,
    pub port: u16,
    /// Repository path under the server's root, without leading slash.
    pub path: String,
}

impl Url {
    pub fn parse(text: &str) -> Result<Url> {
        let rest = text.strip_prefix(SCHEME).ok_or_else(|| {
            Error::invalid(format!(
                "unsupported remote url {text:?}; expected vault://host[:port]/path"
            ))
        })?;
        let (authority, path) = match rest.split_once('/') {
            Some((a, p)) => (a, p),
            None => (rest, ""),
        };
        if authority.is_empty() {
            return Err(Error::invalid(format!("remote url {text:?} has no host")));
        }
        let (host, port) = match authority.rsplit_once(':') {
            Some((h, p)) if !h.ends_with(']') || h.starts_with('[') => {
                let port: u16 = p.parse().map_err(|_| {
                    Error::invalid(format!("bad port {p:?} in remote url {text:?}"))
                })?;
                (h.to_string(), port)
            }
            _ => (authority.to_string(), DEFAULT_PORT),
        };
        let host = host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_string();
        if host.is_empty() || host.contains(char::is_whitespace) {
            return Err(Error::invalid(format!(
                "remote url {text:?} has an invalid host"
            )));
        }
        let path = path.trim_matches('/').to_string();
        if path
            .split('/')
            .any(|c| c == ".." || c == "." && !path.is_empty())
            || path.contains('\0')
        {
            return Err(Error::invalid(format!(
                "remote url {text:?} has an invalid path"
            )));
        }
        Ok(Url { host, port, path })
    }

    /// `host:port`, bracketing IPv6 literals, ready for `TcpStream::connect`.
    pub fn address(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }
}

impl std::fmt::Display for Url {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{SCHEME}{}/{}", self.address(), self.path)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Remote {
    pub name: String,
    pub url: String,
}

/// Remote names appear in config keys and ref paths, so keep them plain.
pub fn check_name(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        && !name.starts_with('-');
    if ok {
        Ok(())
    } else {
        Err(Error::invalid(format!(
            "invalid remote name {name:?}: use letters, digits, - and _"
        )))
    }
}

impl Repo {
    pub fn remote_add(&self, name: &str, url: &str) -> Result<()> {
        check_name(name)?;
        Url::parse(url)?;
        if self.config_get(&format!("remote.{name}.url")).is_some() {
            return Err(Error::invalid(format!("remote {name} already exists")));
        }
        self.config_set(&format!("remote.{name}.url"), url)
    }

    pub fn remote_get(&self, name: &str) -> Result<Remote> {
        let url = self
            .config_get(&format!("remote.{name}.url"))
            .ok_or_else(|| Error::not_found(format!("remote {name}")))?;
        Ok(Remote {
            name: name.to_string(),
            url,
        })
    }

    pub fn remote_list(&self) -> Vec<Remote> {
        let mut out: Vec<Remote> = self
            .config_list()
            .into_iter()
            .filter_map(|(k, v)| {
                let name = k.strip_prefix("remote.")?.strip_suffix(".url")?;
                Some(Remote {
                    name: name.to_string(),
                    url: v,
                })
            })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out.dedup_by(|a, b| a.name == b.name);
        out
    }

    /// Forget a remote together with its tracking branches and any upstream
    /// settings that pointed at it.
    pub fn remote_remove(&self, name: &str) -> Result<()> {
        self.remote_get(name)?;
        self.config_unset("", Some(&format!("remote.{name}.")))?;
        let tracking = self.dir.join("refs").join("remotes").join(name);
        if tracking.is_dir() {
            std::fs::remove_dir_all(&tracking)?;
        }
        let stale: Vec<String> = self
            .config_list()
            .into_iter()
            .filter(|(k, v)| k.starts_with("branch.") && k.ends_with(".remote") && v == name)
            .map(|(k, _)| k)
            .collect();
        for k in stale {
            let base = k.trim_end_matches(".remote").to_string();
            self.config_unset(&k, None)?;
            self.config_unset(&format!("{base}.merge"), None)?;
        }
        Ok(())
    }

    /// The token to present to a remote, from its config or the environment.
    pub fn remote_token(&self, name: &str) -> String {
        self.config_get(&format!("remote.{name}.token"))
            .or_else(|| std::env::var("VAULT_TOKEN").ok())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::repo;

    #[test]
    fn urls_parse_with_defaults_and_paths() {
        let u = Url::parse("vault://example.com:9000/team/app").unwrap();
        assert_eq!(
            (u.host.as_str(), u.port, u.path.as_str()),
            ("example.com", 9000, "team/app")
        );
        let u = Url::parse("vault://localhost/").unwrap();
        assert_eq!((u.port, u.path.as_str()), (DEFAULT_PORT, ""));
        let u = Url::parse("vault://[::1]:80/r").unwrap();
        assert_eq!((u.host.as_str(), u.port), ("::1", 80));
        assert_eq!(u.address(), "[::1]:80");
        assert_eq!(Url::parse("vault://h:1/a/b/").unwrap().path, "a/b");
        assert_eq!(
            Url::parse("vault://h:1/a").unwrap().to_string(),
            "vault://h:1/a"
        );
    }

    #[test]
    fn bad_urls_are_rejected() {
        for bad in [
            "http://x/y",
            "vault://",
            "vault:///path",
            "vault://h:99999/x",
            "vault://h:1/../etc",
            "vault://h:1/a/./b",
            "vault://h h:1/x",
            "plain/path",
            "",
        ] {
            assert!(Url::parse(bad).is_err(), "{bad:?} was accepted");
        }
    }

    #[test]
    fn names_are_restricted() {
        for ok in ["origin", "up-stream", "r_2"] {
            check_name(ok).unwrap();
        }
        for bad in ["", "-x", "a b", "a.b", "a/b", "é"] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn add_list_get_and_remove() {
        let r = repo("remote-config");
        r.remote_add("origin", "vault://h:1/a").unwrap();
        r.remote_add("backup", "vault://h:2/b").unwrap();
        assert!(r.remote_add("origin", "vault://h:3/c").is_err());
        assert!(r.remote_add("bad", "ftp://x").is_err());
        let names: Vec<_> = r.remote_list().into_iter().map(|x| x.name).collect();
        assert_eq!(names, vec!["backup", "origin"]);
        assert_eq!(r.remote_get("origin").unwrap().url, "vault://h:1/a");
        std::fs::create_dir_all(r.dir.join("refs/remotes/origin")).unwrap();
        std::fs::write(r.dir.join("refs/remotes/origin/main"), "x").unwrap();
        r.config_set("branch.main.remote", "origin").unwrap();
        r.config_set("branch.main.merge", "main").unwrap();
        r.remote_remove("origin").unwrap();
        assert!(r.remote_get("origin").is_err());
        assert!(!r.dir.join("refs/remotes/origin").exists());
        assert!(r.config_get("branch.main.remote").is_none());
        assert!(r.config_get("branch.main.merge").is_none());
        assert!(r.remote_remove("origin").is_err());
        assert_eq!(r.remote_list().len(), 1);
    }

    #[test]
    fn tokens_come_from_config_first() {
        let r = repo("remote-token");
        r.remote_add("origin", "vault://h:1/a").unwrap();
        r.config_set("remote.origin.token", "abc").unwrap();
        assert_eq!(r.remote_token("origin"), "abc");
    }
}
