//! `blame`: which commit last changed each line of a file.
//!
//! Starting from the requested revision, every line is pushed back through
//! history. A line that also exists, unchanged, in a parent is handed to that
//! parent; a line that no parent has was introduced by the current commit.

use std::collections::HashMap;
use std::io::Write;

use crate::commit::Commit;
use crate::diff::{diff_lines, Op};
use crate::error::{Error, Result};
use crate::id::Id;
use crate::merge3::lines;
use crate::object::Kind;
use crate::repo::Repo;
use crate::timefmt;
use crate::tree;

/// One attributed line of the file at the blamed revision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlameLine {
    pub commit: Id,
    /// 1-based line number in the blamed revision.
    pub number: usize,
    pub text: String,
}

fn file_text(repo: &Repo, commit: &Commit, path: &str) -> Result<Option<String>> {
    let files = tree::flatten(&repo.store, &commit.tree)?;
    match files.get(path) {
        Some((_, id)) => {
            let bytes = repo.store.read_kind(id, Kind::Blob)?;
            Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
        }
        None => Ok(None),
    }
}

/// For each line of `child`, the index of the identical line in `parent`
/// that the diff kept, if any.
fn line_map(parent: &[&str], child: &[&str]) -> Vec<Option<usize>> {
    let mut map = vec![None; child.len()];
    let (mut pi, mut ci) = (0, 0);
    for edit in diff_lines(parent, child) {
        match edit.op {
            Op::Equal => {
                map[ci] = Some(pi);
                pi += 1;
                ci += 1;
            }
            Op::Delete => pi += 1,
            Op::Insert => ci += 1,
        }
    }
    map
}

/// Attribute every line of `path` as it is at `rev`.
pub fn blame(repo: &Repo, path: &str, rev: &str) -> Result<Vec<BlameLine>> {
    let (start, start_commit) = repo.resolve_commit(rev)?;
    let text = file_text(repo, &start_commit, path)?
        .ok_or_else(|| Error::not_found(format!("{path:?} in {rev}")))?;
    let final_lines = lines(&text);
    let mut blamed: Vec<Option<Id>> = vec![None; final_lines.len()];

    // commit -> [(line in the final file, line in that commit's version)]
    let mut pending: HashMap<Id, Vec<(usize, usize)>> = HashMap::new();
    pending.insert(start, (0..final_lines.len()).map(|i| (i, i)).collect());
    let mut queue = vec![start];
    while let Some(id) = queue.pop() {
        let Some(mut remaining) = pending.remove(&id) else {
            continue;
        };
        let commit = repo.read_commit(&id)?;
        let own = file_text(repo, &commit, path)?.unwrap_or_default();
        let own_lines = lines(&own);
        for parent_id in &commit.parents {
            if remaining.is_empty() {
                break;
            }
            let parent = repo.read_commit(parent_id)?;
            let Some(parent_text) = file_text(repo, &parent, path)? else {
                continue;
            };
            let map = line_map(&lines(&parent_text), &own_lines);
            let (passed, kept): (Vec<_>, Vec<_>) = remaining
                .into_iter()
                .partition(|(_, here)| map[*here].is_some());
            remaining = kept;
            if !passed.is_empty() {
                let entry = pending.entry(*parent_id).or_default();
                entry.extend(
                    passed
                        .into_iter()
                        .map(|(fin, here)| (fin, map[here].unwrap())),
                );
                queue.push(*parent_id);
            }
        }
        for (fin, _) in remaining {
            blamed[fin] = Some(id);
        }
    }

    Ok(final_lines
        .iter()
        .enumerate()
        .map(|(i, text)| BlameLine {
            commit: blamed[i].unwrap_or(start),
            number: i + 1,
            text: text.trim_end_matches('\n').to_string(),
        })
        .collect())
}

/// Parse `-L` ranges: `N` (from line N to the end), `N,M` or `N,+K`.
pub fn parse_range(text: &str, total: usize) -> Result<(usize, usize)> {
    let bad = || Error::invalid(format!("{text:?} is not a line range like 3,7 or 3,+5"));
    let (from, to) = match text.split_once(',') {
        Some((a, b)) => (a, Some(b)),
        None => (text, None),
    };
    let start: usize = from.trim().parse().map_err(|_| bad())?;
    let end = match to {
        None => total,
        Some(b) => match b.trim().strip_prefix('+') {
            Some(k) => (start + k.parse::<usize>().map_err(|_| bad())?).saturating_sub(1),
            None => b.trim().parse().map_err(|_| bad())?,
        },
    };
    if start == 0 {
        return Err(bad());
    }
    if start > total {
        return Err(Error::invalid(format!(
            "the file has only {total} lines; cannot start at line {start}"
        )));
    }
    if end < start {
        return Err(bad());
    }
    Ok((start, end.min(total)))
}

/// `blame` output: `1a2b3c4d (Author 2026-10-21 12) line text`. `range`
/// limits the output to those 1-based, inclusive line numbers.
pub fn print(
    repo: &Repo,
    path: &str,
    rev: &str,
    range: Option<&str>,
    out: &mut dyn Write,
) -> Result<()> {
    let mut rows = blame(repo, path, rev)?;
    if let Some(text) = range {
        let (start, end) = parse_range(text, rows.len())?;
        rows = rows[start - 1..end].to_vec();
    }
    let mut cache: HashMap<Id, (String, String)> = HashMap::new();
    let width = rows.last().map_or(1, |r| r.number).to_string().len();
    let mut name_width = 0;
    for row in &rows {
        if let std::collections::hash_map::Entry::Vacant(slot) = cache.entry(row.commit) {
            let c = repo.read_commit(&row.commit)?;
            let name = c.author.split(" <").next().unwrap_or(&c.author).to_string();
            let date = timefmt::format_utc(c.time)[..10].to_string();
            name_width = name_width.max(name.chars().count());
            slot.insert((name, date));
        }
    }
    for row in &rows {
        let (name, date) = &cache[&row.commit];
        writeln!(
            out,
            "{} ({name:<name_width$} {date} {:>width$}) {}",
            row.commit.short(8),
            row.number,
            row.text
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stage::{self, CommitOptions};
    use crate::testutil::{capture, put, repo};

    fn commit_file(r: &Repo, content: &str, msg: &str, time: i64) -> Id {
        put(r, "story.txt", content);
        stage::add(r, &r.root, &["story.txt".to_string()]).unwrap();
        let opts = CommitOptions {
            message: msg.into(),
            all: false,
            allow_empty: false,
            time: Some(time),
            amend: false,
        };
        stage::commit(r, &opts, &mut Vec::new()).unwrap()
    }

    fn who(rows: &[BlameLine]) -> Vec<Id> {
        rows.iter().map(|r| r.commit).collect()
    }

    #[test]
    fn lines_are_attributed_to_the_commit_that_introduced_them() {
        let r = repo("blame-basic");
        let c1 = commit_file(&r, "one\ntwo\nthree\n", "first", 100);
        let c2 = commit_file(&r, "one\nTWO\nthree\nfour\n", "second", 200);
        let c3 = commit_file(&r, "zero\none\nTWO\nthree\nfour\n", "third", 300);
        let rows = blame(&r, "story.txt", "HEAD").unwrap();
        assert_eq!(who(&rows), [c3, c1, c2, c1, c2]);
        assert_eq!(rows[2].text, "TWO");
        assert_eq!(rows[2].number, 3);
        let older = blame(&r, "story.txt", "HEAD~1").unwrap();
        assert_eq!(who(&older), [c1, c2, c1, c2]);
    }

    #[test]
    fn deleted_and_reintroduced_lines_belong_to_the_latest_introduction() {
        let r = repo("blame-reintroduced");
        commit_file(&r, "keep\ngone\n", "first", 100);
        commit_file(&r, "keep\n", "drop", 200);
        let c3 = commit_file(&r, "keep\ngone\n", "bring back", 300);
        let rows = blame(&r, "story.txt", "HEAD").unwrap();
        assert_eq!(rows[1].commit, c3);
        assert_ne!(rows[0].commit, c3);
    }

    #[test]
    fn merges_pass_lines_to_whichever_parent_has_them() {
        let r = repo("blame-merge");
        let base = commit_file(&r, "a\nb\nc\n", "base", 100);
        crate::branches::create_branch(&r, "side", "HEAD").unwrap();
        crate::switch::checkout(&r, "side", None, &mut Vec::new()).unwrap();
        let side = commit_file(&r, "a\nb\nc\nside line\n", "side", 150);
        crate::switch::checkout(&r, "main", None, &mut Vec::new()).unwrap();
        let main = commit_file(&r, "top\na\nb\nc\n", "main", 200);
        crate::merge::merge(
            &r,
            "side",
            &crate::merge::MergeOptions {
                time: Some(250),
                ..Default::default()
            },
            &mut Vec::new(),
        )
        .unwrap();
        let rows = blame(&r, "story.txt", "HEAD").unwrap();
        assert_eq!(who(&rows), [main, base, base, base, side]);
    }

    #[test]
    fn errors_for_missing_files_and_revisions() {
        let r = repo("blame-errors");
        commit_file(&r, "x\n", "first", 100);
        assert!(blame(&r, "nope.txt", "HEAD").is_err());
        assert!(blame(&r, "story.txt", "nonexistent").is_err());
    }

    #[test]
    fn empty_files_have_no_lines() {
        let r = repo("blame-empty");
        commit_file(&r, "", "empty", 100);
        assert!(blame(&r, "story.txt", "HEAD").unwrap().is_empty());
    }

    #[test]
    fn output_aligns_names_dates_and_numbers() {
        let r = repo("blame-print");
        let c1 = commit_file(&r, "alpha\nbeta\n", "first", 1_700_000_000);
        let text = capture(|o| print(&r, "story.txt", "HEAD", None, o));
        let short = c1.short(8);
        assert_eq!(
            text,
            format!(
                "{short} (Test User 2023-11-14 1) alpha\n{short} (Test User 2023-11-14 2) beta\n"
            )
        );
    }

    #[test]
    fn ranges_parse_in_three_spellings_and_reject_nonsense() {
        assert_eq!(parse_range("3,5", 10).unwrap(), (3, 5));
        assert_eq!(parse_range("3,+3", 10).unwrap(), (3, 5));
        assert_eq!(parse_range("4,+1", 10).unwrap(), (4, 4));
        assert_eq!(parse_range("8", 10).unwrap(), (8, 10));
        assert_eq!(parse_range("2,99", 10).unwrap(), (2, 10));
        for bad in ["0,3", "5,3", "x", "1,y", "1,+z", "2,+0", ""] {
            assert!(parse_range(bad, 10).is_err(), "{bad:?}");
        }
        assert!(parse_range("11", 10)
            .unwrap_err()
            .to_string()
            .contains("only 10 lines"));
    }

    #[test]
    fn a_range_prints_only_those_lines_with_their_real_numbers() {
        let r = repo("blame-range");
        commit_file(
            &r,
            "a\nb\nc\nd\ne\nf\ng\nh\ni\nj\nk\n",
            "eleven",
            1_700_000_000,
        );
        let text = capture(|o| print(&r, "story.txt", "HEAD", Some("9,+2"), o));
        let rows: Vec<&str> = text.lines().collect();
        assert_eq!(rows.len(), 2);
        assert!(rows[0].ends_with("(Test User 2023-11-14  9) i"), "{text}");
        assert!(rows[1].ends_with("(Test User 2023-11-14 10) j"), "{text}");
    }

    #[test]
    fn missing_final_newline_is_still_one_line() {
        let r = repo("blame-nonewline");
        let c = commit_file(&r, "a\nb", "no newline", 100);
        let rows = blame(&r, "story.txt", "HEAD").unwrap();
        assert_eq!(who(&rows), [c, c]);
        assert_eq!(rows[1].text, "b");
    }

    #[test]
    fn random_histories_blame_each_line_to_the_commit_that_first_wrote_it() {
        for seed in 1..=6u64 {
            let r = repo(&format!("blame-random-{seed}"));
            let mut state = (seed * 2_654_435_761) | 1;
            let mut rnd = move |n: u64| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state % n
            };
            let mut lines: Vec<String> = Vec::new();
            let mut counter = 0;
            let mut origin: std::collections::HashMap<String, Id> =
                std::collections::HashMap::new();
            for step in 0..25 {
                // Every new line has text that never occurred before, so the
                // commit that introduced it is unambiguous.
                for _ in 0..1 + rnd(3) {
                    let at = rnd(lines.len() as u64 + 1) as usize;
                    match rnd(3) {
                        0 if !lines.is_empty() => {
                            lines.remove(at.min(lines.len() - 1));
                        }
                        1 if !lines.is_empty() => {
                            counter += 1;
                            let i = at.min(lines.len() - 1);
                            lines[i] = format!("text {counter}");
                        }
                        _ => {
                            counter += 1;
                            lines.insert(at, format!("text {counter}"));
                        }
                    }
                }
                let body: String = lines.iter().map(|l| format!("{l}\n")).collect();
                let id = commit_file(&r, &body, &format!("step {step}"), 100 + step);
                for l in &lines {
                    origin.entry(l.clone()).or_insert(id);
                }
            }
            let rows = blame(&r, "story.txt", "HEAD").unwrap();
            assert_eq!(rows.len(), lines.len(), "seed {seed}");
            for (row, text) in rows.iter().zip(&lines) {
                assert_eq!(&row.text, text, "seed {seed}");
                assert_eq!(row.commit, origin[text], "seed {seed}, line {text:?}");
            }
        }
    }
}
