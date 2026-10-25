//! Command-line front ends for storage maintenance: repack, gc, prune,
//! fsck, count-objects and reflog.

use std::io::Write;
use std::path::Path;

use crate::cli::{open, parse, usage, Fail, Outcome};
use crate::counts::{self, kib};
use crate::expiry::Expiry;
use crate::fsck;
use crate::gc::{self, GcOptions};
use crate::packwrite::WriteOptions;
use crate::prune::{self, PruneOptions};
use crate::repack::{self, RepackOptions};

fn number(text: &str, what: &str) -> Result<usize, Fail> {
    text.parse()
        .map_err(|_| usage(&format!("{what} must be a whole number, got {text:?}")))
}

fn write_options(p: &crate::args::Parsed) -> Result<WriteOptions, Fail> {
    let mut w = WriteOptions::default();
    if p.flag("--no-delta") {
        w.deltas = false;
    }
    if let Some(n) = p.value("--window") {
        w.window = number(n, "--window")?;
    }
    if let Some(n) = p.value("--depth") {
        w.max_depth = number(n, "--depth")?;
    }
    Ok(w)
}

pub fn cmd_repack(rest: &[String], cwd: &Path, out: &mut dyn Write) -> Outcome {
    let p = parse(
        rest,
        &["--window", "--depth"],
        &["-a", "-d", "-q", "--no-delta"],
    )?;
    if !p.positional.is_empty() {
        return Err(usage("repack takes no arguments"));
    }
    let repo = open(cwd)?;
    let opts = RepackOptions {
        all: p.flag("-a"),
        delete: p.flag("-d"),
        write: write_options(&p)?,
        fault: None,
    };
    let rep = repack::repack(&repo, &opts)?;
    if !p.flag("-q") {
        match &rep.pack {
            Some(name) => writeln!(
                out,
                "Packed {} objects ({} as deltas) into {} ({})",
                rep.packed,
                rep.deltas,
                name,
                kib(rep.pack_bytes)
            )?,
            None => writeln!(out, "Nothing new to pack.")?,
        }
        if rep.loose_removed > 0 || rep.packs_removed > 0 {
            writeln!(
                out,
                "Removed {} loose objects and {} old packs.",
                rep.loose_removed, rep.packs_removed
            )?;
        }
    }
    Ok(())
}

pub fn cmd_gc(rest: &[String], cwd: &Path, out: &mut dyn Write) -> Outcome {
    let p = parse(
        rest,
        &["--prune", "--reflog-expire", "--window", "--depth"],
        &["-q", "--no-delta", "--auto"],
    )?;
    if !p.positional.is_empty() {
        return Err(usage("gc takes no arguments"));
    }
    let repo = open(cwd)?;
    if p.flag("--auto") {
        match gc::auto_reason(&repo)? {
            None => return Ok(()),
            Some(why) if !p.flag("-q") => writeln!(out, "Auto-gc: {why}.")?,
            Some(_) => {}
        }
    }
    let mut opts = GcOptions {
        write: write_options(&p)?,
        ..GcOptions::default()
    };
    if let Some(v) = p.value("--prune") {
        opts.prune = Expiry::parse(v)?;
    }
    if let Some(v) = p.value("--reflog-expire") {
        opts.reflog = Expiry::parse(v)?;
    }
    let rep = gc::gc(&repo, &opts)?;
    if !p.flag("-q") {
        writeln!(
            out,
            "Packed {} objects ({} as deltas); store went from {} to {}.",
            rep.packed,
            rep.deltas,
            kib(rep.bytes_before),
            kib(rep.bytes_after)
        )?;
        if rep.pruned > 0 || rep.kept_recent > 0 {
            writeln!(
                out,
                "Unreachable objects: {} pruned, {} kept (too recent).",
                rep.pruned, rep.kept_recent
            )?;
        }
        if rep.reflog_removed > 0 {
            writeln!(out, "Expired {} reflog entries.", rep.reflog_removed)?;
        }
        if rep.tmp_removed > 0 {
            writeln!(out, "Removed {} stale temporary files.", rep.tmp_removed)?;
        }
    }
    Ok(())
}

pub fn cmd_prune(rest: &[String], cwd: &Path, out: &mut dyn Write) -> Outcome {
    let p = parse(rest, &["--expire"], &["-n", "-v"])?;
    if !p.positional.is_empty() {
        return Err(usage("prune takes no arguments"));
    }
    let repo = open(cwd)?;
    let mut opts = PruneOptions {
        dry_run: p.flag("-n"),
        ..PruneOptions::default()
    };
    if let Some(v) = p.value("--expire") {
        opts.expiry = Expiry::parse(v)?;
    }
    let rep = prune::prune(&repo, &opts)?;
    if p.flag("-v") || p.flag("-n") {
        for id in &rep.removed {
            writeln!(out, "{id}")?;
        }
    }
    let verb = if p.flag("-n") {
        "Would remove"
    } else {
        "Removed"
    };
    writeln!(
        out,
        "{verb} {} unreachable objects ({}); kept {} that are too recent.",
        rep.removed.len(),
        kib(rep.bytes),
        rep.kept_recent
    )?;
    Ok(())
}

pub fn cmd_fsck(rest: &[String], cwd: &Path, out: &mut dyn Write) -> Outcome {
    let p = parse(rest, &[], &["--dangling", "-q", "--quiet"])?;
    if !p.positional.is_empty() {
        return Err(usage("fsck takes no arguments"));
    }
    let repo = open(cwd)?;
    let rep = fsck::fsck(&repo)?;
    for problem in &rep.problems {
        writeln!(out, "error: {problem}")?;
    }
    if p.flag("--dangling") {
        for (kind, id) in &rep.dangling {
            writeln!(out, "dangling {} {id}", kind.name())?;
        }
    }
    if !(p.flag("-q") || p.flag("--quiet")) {
        writeln!(
            out,
            "Checked {} loose and {} packed objects in {} packs; {} dangling.",
            rep.loose_checked,
            rep.packed_checked,
            rep.packs_checked,
            rep.dangling.len()
        )?;
    }
    if rep.is_ok() {
        Ok(())
    } else {
        writeln!(out, "{} problem(s) found.", rep.problems.len())?;
        Err(Fail::Stopped)
    }
}

pub fn cmd_count_objects(rest: &[String], cwd: &Path, out: &mut dyn Write) -> Outcome {
    let p = parse(rest, &[], &["-v"])?;
    if !p.positional.is_empty() {
        return Err(usage("count-objects takes no arguments"));
    }
    let c = counts::count_objects(&open(cwd)?)?;
    if p.flag("-v") {
        writeln!(out, "count: {}", c.loose)?;
        writeln!(out, "size: {}", kib(c.loose_bytes))?;
        writeln!(out, "in-pack: {}", c.packed)?;
        writeln!(out, "packs: {}", c.packs)?;
        writeln!(out, "size-pack: {}", kib(c.pack_bytes))?;
        writeln!(out, "deltas: {}", c.deltas)?;
        writeln!(out, "max-delta-depth: {}", c.max_delta_depth)?;
        writeln!(out, "prune-packable: {}", c.prune_packable)?;
        writeln!(out, "garbage: {}", c.garbage.len())?;
        for g in &c.garbage {
            writeln!(out, "warning: garbage found: {g}")?;
        }
    } else {
        writeln!(out, "{} objects, {}", c.loose, kib(c.loose_bytes))?;
    }
    Ok(())
}

pub fn cmd_reflog(rest: &[String], cwd: &Path, out: &mut dyn Write) -> Outcome {
    let (sub, args) = match rest.first().map(String::as_str) {
        Some("expire") => ("expire", &rest[1..]),
        Some("show") => ("show", &rest[1..]),
        _ => ("show", rest),
    };
    let repo = open(cwd)?;
    if sub == "expire" {
        let p = parse(args, &["--expire"], &[])?;
        let expiry = match p.value("--expire") {
            Some(v) => Expiry::parse(v)?,
            None => Expiry::Age(90 * 86_400),
        };
        let n = repo.reflog_expire(expiry)?;
        writeln!(out, "Expired {n} reflog entries.")?;
        return Ok(());
    }
    let p = parse(args, &["-n"], &[])?;
    let name = p.positional.first().map(String::as_str).unwrap_or("HEAD");
    let refname = if name == "HEAD" || name == "@" {
        "HEAD".to_string()
    } else {
        format!("refs/heads/{name}")
    };
    let limit = match p.value("-n") {
        Some(v) => number(v, "-n")?,
        None => usize::MAX,
    };
    let entries = repo.reflog_read(&refname)?;
    if entries.is_empty() {
        return Err(Fail::Error(crate::error::Error::not_found(format!(
            "reflog for {name}"
        ))));
    }
    for (i, e) in entries.iter().rev().take(limit).enumerate() {
        let id = e
            .new
            .map(|id| id.short(12))
            .unwrap_or_else(|| "(deleted)".to_string());
        writeln!(out, "{id} {name}@{{{i}}}: {}", e.message)?;
    }
    Ok(())
}

pub fn cmd_verify_pack(rest: &[String], cwd: &Path, out: &mut dyn Write) -> Outcome {
    let p = parse(rest, &[], &["-v"])?;
    let repo = open(cwd)?;
    let [target] = p.positional.as_slice() else {
        return Err(usage("verify-pack needs a pack name or index path"));
    };
    let direct = std::path::PathBuf::from(target);
    let idx = if direct.extension().is_some_and(|e| e == "idx") {
        direct
    } else {
        let name = target.trim_end_matches(".pack");
        repo.store.pack_dir().join(format!("{name}.idx"))
    };
    let pack = crate::packread::Pack::open(&idx)?;
    let problems = pack.verify()?;
    if p.flag("-v") {
        for l in pack.describe()? {
            match l.base {
                Some(b) => writeln!(
                    out,
                    "{} {:<6} {} {} {} {} {}",
                    l.id,
                    l.kind.name(),
                    l.size,
                    l.stored,
                    l.offset,
                    l.depth,
                    b
                )?,
                None => writeln!(
                    out,
                    "{} {:<6} {} {} {}",
                    l.id,
                    l.kind.name(),
                    l.size,
                    l.stored,
                    l.offset
                )?,
            }
        }
        let st = pack.stats()?;
        writeln!(
            out,
            "non delta: {} objects\nchain length {}: {} objects",
            st.full, st.max_depth, st.deltas
        )?;
    }
    if problems.is_empty() {
        writeln!(out, "{}: ok", pack.name())?;
        Ok(())
    } else {
        for pr in &problems {
            writeln!(out, "error: {pr}")?;
        }
        Err(Fail::Stopped)
    }
}
