//! A running server over a scratch directory, for unit tests.

use std::path::PathBuf;
use std::time::Duration;

use crate::remote::Url;
use crate::repo::Repo;
use crate::serve::{ServeOptions, Server};
use crate::store::temp_dir;

/// A server on 127.0.0.1 serving `<root>/proj`. The served repository has
/// an unborn `parking` branch checked out so pushes to `main` are accepted.
pub struct Net {
    pub root: PathBuf,
    pub origin: Repo,
    pub server: Option<Server>,
}

impl Net {
    pub fn start(name: &str) -> Net {
        Net::with(name, |_| {})
    }

    pub fn with(name: &str, tweak: impl FnOnce(&mut ServeOptions)) -> Net {
        let root = temp_dir(name);
        let origin = Repo::init(&root.join("proj")).unwrap();
        origin.config_set("user.name", "Origin").unwrap();
        origin
            .config_set("user.email", "origin@example.com")
            .unwrap();
        origin.set_head_branch("parking").unwrap();
        let mut o = ServeOptions::new(&root);
        o.addr = "127.0.0.1:0".into();
        tweak(&mut o);
        Net {
            root,
            origin,
            server: Some(Server::start(o).unwrap()),
        }
    }

    pub fn url(&self) -> String {
        self.url_for("proj")
    }

    pub fn url_for(&self, path: &str) -> String {
        let port = self.server.as_ref().unwrap().local_addr().port();
        Url {
            host: "127.0.0.1".into(),
            port,
            path: path.into(),
        }
        .to_string()
    }

    pub fn stop(&mut self) {
        if let Some(s) = self.server.take() {
            s.shutdown(Duration::from_secs(5));
        }
    }
}

impl Drop for Net {
    fn drop(&mut self) {
        self.stop();
    }
}
