//! Command-line front ends for the network commands.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::cli::{open, parse, usage, Fail, Outcome};
use crate::clone::{self, CloneOptions};
use crate::error::Error;
use crate::fetch::{self, FetchOptions};
use crate::pull::{self, PullOptions, PullOutcome};
use crate::push::{self, PushOptions, RefSpec};
use crate::repo::Repo;
use crate::serve::{self, ServeOptions, Server};
use crate::transport;

pub fn cmd_remote(rest: &[String], cwd: &Path, out: &mut dyn Write) -> Outcome {
    let p = parse(rest, &[], &["-v", "--verbose"])?;
    let repo = open(cwd)?;
    match p.positional.as_slice() {
        [] => {
            let verbose = p.flag("-v") || p.flag("--verbose");
            for r in repo.remote_list() {
                if verbose {
                    writeln!(out, "{}\t{}", r.name, r.url)?;
                } else {
                    writeln!(out, "{}", r.name)?;
                }
            }
            Ok(())
        }
        [cmd, name, url] if cmd == "add" => {
            Ok(repo.remote_add(name, &transport::normalize(url, cwd)?)?)
        }
        [cmd, name] if cmd == "remove" || cmd == "rm" => Ok(repo.remote_remove(name)?),
        [cmd, name, url] if cmd == "set-url" => {
            repo.remote_get(name)?;
            let url = transport::normalize(url, cwd)?;
            Ok(repo.config_set(&format!("remote.{name}.url"), &url)?)
        }
        [cmd, old, new] if cmd == "rename" => Ok(repo.remote_rename(old, new)?),
        [cmd, name] if cmd == "show" => remote_show(&repo, name, out),
        [cmd, name] if cmd == "get-url" => {
            writeln!(out, "{}", repo.remote_get(name)?.url)?;
            Ok(())
        }
        _ => Err(usage(
            "remote takes `add <name> <url>`, `remove <name>`, `rename <old> <new>`, `set-url <name> <url>`, \
             `get-url <name>`, `show <name>` or nothing",
        )),
    }
}

/// Ask the remote what it has and compare with our tracking branches.
fn remote_show(repo: &Repo, name: &str, out: &mut dyn Write) -> Outcome {
    let r = repo.remote_get(name)?;
    let mut client = transport::connect(
        &r.url,
        &repo.remote_token(name),
        &repo.root,
        Duration::from_secs(10),
    )?;
    let refs = client.list_refs()?;
    client.close();
    writeln!(out, "* remote {name}")?;
    writeln!(out, "  URL: {}", r.url)?;
    writeln!(
        out,
        "  HEAD branch: {}",
        refs.head.as_deref().unwrap_or("(unknown)")
    )?;
    writeln!(out, "  Remote branches:")?;
    let mut branches: Vec<(&str, crate::id::Id)> = refs.branches().collect();
    branches.sort();
    for (b, id) in branches {
        let state = match repo.read_ref(&format!("refs/remotes/{name}/{b}"))? {
            Some(t) if t == id => "tracked",
            Some(_) => "tracked (out of date; run fetch)",
            None => "new (next fetch will store it)",
        };
        writeln!(out, "    {b:<20} {state}")?;
    }
    for (b, _) in repo.tracking_refs(name)? {
        if refs.get(&format!("refs/heads/{b}")).is_none() {
            writeln!(out, "    {b:<20} stale (run fetch --prune)")?;
        }
    }
    Ok(())
}

/// The remote to use when the command line does not name one.
fn default_remote(repo: &Repo) -> Result<String, Fail> {
    if let Ok(crate::refs::Head::Branch(b)) = repo.head() {
        if let Some(r) = repo.config_get(&format!("branch.{b}.remote")) {
            return Ok(r);
        }
    }
    if repo.remote_get("origin").is_ok() {
        return Ok("origin".into());
    }
    match repo.remote_list().as_slice() {
        [only] => Ok(only.name.clone()),
        [] => Err(Fail::Error(Error::invalid(
            "no remote configured; add one with `vault remote add <name> <url>`",
        ))),
        _ => Err(Fail::Error(Error::invalid(
            "several remotes exist; name the one to use",
        ))),
    }
}

pub fn cmd_fetch(rest: &[String], cwd: &Path, out: &mut dyn Write) -> Outcome {
    let p = parse(rest, &[], &["--prune", "-p", "--no-tags", "-a"])?;
    let repo = open(cwd)?;
    let opts = FetchOptions {
        prune: p.flag("--prune") || p.flag("-p"),
        no_tags: p.flag("--no-tags"),
    };
    if p.flag("-a") {
        if !p.positional.is_empty() {
            return Err(usage("fetch --all does not take a remote"));
        }
        let remotes = repo.remote_list();
        if remotes.is_empty() {
            return Err(Fail::Error(Error::invalid("no remote configured")));
        }
        for r in remotes {
            fetch::fetch(&repo, &r.name, &opts, out)?;
        }
        return Ok(());
    }
    let remote = match p.positional.as_slice() {
        [] => default_remote(&repo)?,
        [r] => r.clone(),
        _ => return Err(usage("fetch takes at most one remote")),
    };
    fetch::fetch(&repo, &remote, &opts, out)?;
    Ok(())
}

pub fn cmd_clone(rest: &[String], cwd: &Path, out: &mut dyn Write) -> Outcome {
    let p = parse(rest, &["--branch", "-b", "--token", "--origin", "-o"], &[])?;
    let (url, dir) = match p.positional.as_slice() {
        [url] => (url.clone(), default_dir(url)),
        [url, dir] => (url.clone(), dir.clone()),
        _ => return Err(usage("clone needs a url and optionally a directory")),
    };
    let opts = CloneOptions {
        branch: p
            .value("--branch")
            .or_else(|| p.value("-b"))
            .map(str::to_string),
        token: p.value("--token").map(str::to_string),
        remote: p
            .value("--origin")
            .or_else(|| p.value("-o"))
            .map(str::to_string),
    };
    let url = transport::normalize(&url, cwd)?;
    clone::clone(&url, &cwd.join(dir), &opts, out)?;
    Ok(())
}

/// `vault://host:port/team/app` clones into `app`.
fn default_dir(url: &str) -> String {
    let last = url
        .trim_end_matches('/')
        .rsplit(['/', ':'])
        .next()
        .unwrap_or("");
    let last = last.trim_end_matches(".vault");
    if last.is_empty() || last.chars().all(|c| c.is_ascii_digit()) {
        "repo".to_string()
    } else {
        last.to_string()
    }
}

pub fn cmd_push(rest: &[String], cwd: &Path, out: &mut dyn Write) -> Outcome {
    let p = parse(
        rest,
        &[],
        &[
            "-f",
            "--force",
            "--force-with-lease",
            "-u",
            "--set-upstream",
            "--tags",
            "-n",
            "--dry-run",
            "-d",
        ],
    )?;
    if p.flag("-d") && p.positional.len() < 2 {
        return Err(usage(
            "push --delete needs a remote and the branch or tag to delete",
        ));
    }
    let repo = open(cwd)?;
    let (remote, spec_args): (String, &[String]) = match p.positional.split_first() {
        None => (default_remote(&repo)?, &[]),
        Some((r, rest)) => (r.clone(), rest),
    };
    let mut specs = Vec::new();
    for s in spec_args {
        specs.push(if p.flag("-d") {
            RefSpec {
                src: None,
                dst: s.clone(),
            }
        } else {
            RefSpec::parse(s)?
        });
    }
    let opts = PushOptions {
        force: p.flag("-f") || p.flag("--force"),
        lease: p.flag("--force-with-lease"),
        set_upstream: p.flag("-u") || p.flag("--set-upstream"),
        tags: p.flag("--tags"),
        dry_run: p.flag("-n") || p.flag("--dry-run"),
    };
    let report = push::push(&repo, &remote, &specs, &opts, out)?;
    if report.rejected() > 0 {
        return Err(Fail::Error(Error::invalid(format!(
            "failed to push some refs to {remote}"
        ))));
    }
    Ok(())
}

pub fn cmd_pull(rest: &[String], cwd: &Path, out: &mut dyn Write) -> Outcome {
    let p = parse(
        rest,
        &[],
        &["--ff-only", "--rebase", "--prune", "--no-tags"],
    )?;
    let repo = open(cwd)?;
    let (remote, branch) = match p.positional.as_slice() {
        [] => (None, None),
        [r] => (Some(r.as_str()), None),
        [r, b] => (Some(r.as_str()), Some(b.as_str())),
        _ => return Err(usage("pull takes a remote and optionally a branch")),
    };
    let opts = PullOptions {
        ff_only: p.flag("--ff-only"),
        rebase: p.flag("--rebase"),
        fetch: FetchOptions {
            prune: p.flag("--prune"),
            no_tags: p.flag("--no-tags"),
        },
        time: None,
    };
    let (_, outcome) = pull::pull(&repo, remote, branch, &opts, out)?;
    match outcome {
        PullOutcome::Conflicted(paths) => {
            writeln!(out, "Automatic integration stopped; fix the conflicts in:")?;
            for path in paths {
                writeln!(out, "\t{path}")?;
            }
            Err(Fail::Stopped)
        }
        _ => Ok(()),
    }
}

pub fn cmd_ls_remote(rest: &[String], cwd: &Path, out: &mut dyn Write) -> Outcome {
    let p = parse(rest, &["--token"], &[])?;
    let [target] = p.positional.as_slice() else {
        return Err(usage("ls-remote needs a remote name or url"));
    };
    let (url_text, token) = match open(cwd)
        .ok()
        .and_then(|r| r.remote_get(target).ok().map(|x| (r, x)))
    {
        Some((repo, r)) => (r.url, repo.remote_token(&r.name)),
        None => (
            target.clone(),
            std::env::var("VAULT_TOKEN").unwrap_or_default(),
        ),
    };
    let token = p.value("--token").map(str::to_string).unwrap_or(token);
    let base = open(cwd)
        .map(|r| r.root)
        .unwrap_or_else(|_| cwd.to_path_buf());
    let mut client = transport::connect(&url_text, &token, &base, Duration::from_secs(10))?;
    let refs = client.list_refs()?;
    client.close();
    if let Some(h) = &refs.head {
        if let Some(id) = refs.get(&format!("refs/heads/{h}")) {
            writeln!(out, "{id}\tHEAD")?;
        }
    }
    let mut all = refs.refs.clone();
    all.sort();
    for (name, id) in all {
        writeln!(out, "{id}\t{name}")?;
    }
    Ok(())
}

pub fn cmd_serve(rest: &[String], cwd: &Path, out: &mut dyn Write) -> Outcome {
    let p = parse(
        rest,
        &[
            "--root",
            "--addr",
            "--token",
            "--port-file",
            "--exit-after",
            "--max-connections",
        ],
        &["--read-only", "--quiet"],
    )?;
    let root: PathBuf = p
        .value("--root")
        .map(|r| cwd.join(r))
        .unwrap_or_else(|| cwd.to_path_buf());
    let mut opts = ServeOptions::new(root);
    if let Some(a) = p.value("--addr") {
        opts.addr = a.to_string();
    }
    opts.read_only = p.flag("--read-only");
    opts.token = p
        .value("--token")
        .map(str::to_string)
        .or_else(|| std::env::var("VAULT_SERVE_TOKEN").ok())
        .filter(|t| !t.is_empty());
    if let Some(n) = p.value("--max-connections") {
        opts.max_connections = n
            .parse()
            .map_err(|_| usage("--max-connections needs a number"))?;
    }
    let exit_after: Option<usize> = match p.value("--exit-after") {
        Some(n) => Some(
            n.parse()
                .map_err(|_| usage("--exit-after needs a number"))?,
        ),
        None => None,
    };
    if !p.flag("--quiet") {
        opts.log = Some(serve::log_to_stderr());
    }
    let server = Server::start(opts)?;
    let addr = server.local_addr();
    writeln!(out, "listening on {addr}")?;
    out.flush()?;
    if let Some(f) = p.value("--port-file") {
        std::fs::write(cwd.join(f), format!("{addr}\n"))?;
    }
    match exit_after {
        Some(n) => {
            server.wait_served(n);
            server.shutdown(Duration::from_secs(10));
        }
        None => loop {
            std::thread::sleep(Duration::from_secs(3600));
        },
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clone_directories_are_derived_from_the_url() {
        assert_eq!(default_dir("vault://host:4177/team/app"), "app");
        assert_eq!(default_dir("vault://host:4177/team/app/"), "app");
        assert_eq!(default_dir("vault://host:4177/app.vault"), "app");
        assert_eq!(default_dir("vault://host:4177/"), "repo");
        assert_eq!(default_dir("vault://host:4177"), "repo");
        assert_eq!(default_dir("vault://host/x"), "x");
    }
}
