//! `log --graph`: an ASCII picture of the commit DAG.
//!
//! Commits are listed children-first (a topological order). Each column is a
//! "lane" waiting for a particular commit; a commit takes the lane of its
//! first parent and opens new lanes for its other parents. Whenever a lane's
//! next commit is already expected in another lane, the two lanes join.

use std::collections::{BinaryHeap, HashMap};
use std::io::Write;

use crate::commit::Commit;
use crate::error::Result;
use crate::history;
use crate::id::Id;
use crate::repo::Repo;

/// Children-before-parents order, newest first among the ready commits.
pub fn topological(repo: &Repo, start: &[Id]) -> Result<Vec<(Id, Commit)>> {
    let all = history::walk(repo, start)?;
    let mut waiting: HashMap<Id, usize> = all.iter().map(|(id, _)| (*id, 0)).collect();
    for (_, c) in &all {
        for p in &c.parents {
            *waiting.get_mut(p).expect("parent was walked") += 1;
        }
    }
    let by_id: HashMap<Id, Commit> = all.iter().cloned().collect();
    let mut ready: BinaryHeap<(i64, Id)> = all
        .iter()
        .filter(|(id, _)| waiting[id] == 0)
        .map(|(id, c)| (c.time, *id))
        .collect();
    let mut out = Vec::with_capacity(all.len());
    while let Some((_, id)) = ready.pop() {
        let c = by_id[&id].clone();
        for p in &c.parents {
            let n = waiting.get_mut(p).expect("parent was walked");
            *n -= 1;
            if *n == 0 {
                ready.push((by_id[p].time, *p));
            }
        }
        out.push((id, c));
    }
    Ok(out)
}

/// Join cells into a row. Slashes hug the lane to their left, as in Git's
/// output (`|/`, `|\\`), while commit rows keep one space between lanes.
fn cells_to_line(cells: &[&str], text: &str) -> String {
    let mut line = String::new();
    for (i, cell) in cells.iter().enumerate() {
        if i > 0 && *cell != "/" && *cell != "\\" {
            line.push(' ');
        }
        line.push_str(cell);
    }
    if !text.is_empty() {
        line.push(' ');
        line.push_str(text);
    }
    line.trim_end().to_string()
}

fn free_lane(lanes: &mut Vec<Option<Id>>) -> usize {
    match lanes.iter().position(Option::is_none) {
        Some(i) => i,
        None => {
            lanes.push(None);
            lanes.len() - 1
        }
    }
}

/// One text line per drawn row, given commits in topological order and a
/// function producing each commit's label.
pub fn draw(commits: &[(Id, Commit)], label: &dyn Fn(&Id, &Commit) -> String) -> Vec<String> {
    let mut lanes: Vec<Option<Id>> = Vec::new();
    let mut rows = Vec::new();
    for (id, c) in commits {
        let col = match lanes.iter().position(|l| *l == Some(*id)) {
            Some(i) => i,
            None => {
                let i = free_lane(&mut lanes);
                lanes[i] = Some(*id);
                i
            }
        };
        let cells: Vec<&str> = (0..lanes.len())
            .map(|i| {
                if i == col {
                    "*"
                } else if lanes[i].is_some() {
                    "|"
                } else {
                    " "
                }
            })
            .collect();
        rows.push(cells_to_line(&cells, &label(id, c)));

        let mut joined_at: Option<usize> = None;
        let mut opened: Vec<usize> = Vec::new();
        match c.parents.first() {
            None => lanes[col] = None,
            Some(first) => match lanes.iter().position(|l| *l == Some(*first)) {
                Some(j) if j < col => {
                    lanes[col] = None;
                    joined_at = Some(col);
                }
                Some(j) => {
                    lanes[col] = Some(*first);
                    lanes[j] = None;
                    joined_at = Some(j);
                }
                None => lanes[col] = Some(*first),
            },
        }
        for p in c.parents.iter().skip(1) {
            if !lanes.contains(&Some(*p)) {
                let i = free_lane(&mut lanes);
                lanes[i] = Some(*p);
                opened.push(i);
            }
        }
        if let Some(at) = joined_at {
            // Lanes before `at` stay, the joining lane leans back with a slash.
            let width = lanes.len().max(at + 1);
            let cells: Vec<&str> = (0..width)
                .map(|i| {
                    if i == at {
                        "/"
                    } else if lanes.get(i).is_some_and(Option::is_some) {
                        "|"
                    } else {
                        " "
                    }
                })
                .collect();
            rows.push(cells_to_line(&cells, ""));
        }
        if !opened.is_empty() {
            let cells: Vec<&str> = (0..lanes.len())
                .map(|i| {
                    if opened.contains(&i) {
                        "\\"
                    } else if lanes[i].is_some() {
                        "|"
                    } else {
                        " "
                    }
                })
                .collect();
            rows.push(cells_to_line(&cells, ""));
        }
        while lanes.last().is_some_and(Option::is_none) {
            lanes.pop();
        }
    }
    rows
}

/// `log --graph` for the history reachable from `start`.
pub fn log_graph(
    repo: &Repo,
    start: &Id,
    limit: Option<usize>,
    out: &mut dyn Write,
) -> Result<usize> {
    let deco = history::decorations(repo)?;
    let mut commits = topological(repo, &[*start])?;
    if let Some(l) = limit {
        commits.truncate(l);
    }
    let label = |id: &Id, c: &Commit| {
        let names = deco.get(id).cloned().unwrap_or_default();
        let tag = if names.is_empty() {
            String::new()
        } else {
            format!(" ({})", names.join(", "))
        };
        format!("{}{} {}", id.short(8), tag, c.summary())
    };
    for row in draw(&commits, &label) {
        writeln!(out, "{row}")?;
    }
    Ok(commits.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{raw_commit, repo};

    fn picture(r: &Repo, tip: &Id) -> Vec<String> {
        let commits = topological(r, &[*tip]).unwrap();
        draw(&commits, &|_, c| c.summary().to_string())
    }

    #[test]
    fn linear_history_is_a_single_column() {
        let r = repo("graph-linear");
        let a = raw_commit(&r, &[], 1, "a");
        let b = raw_commit(&r, &[a], 2, "b");
        let c = raw_commit(&r, &[b], 3, "c");
        assert_eq!(picture(&r, &c), ["* c", "* b", "* a"]);
    }

    #[test]
    fn a_diamond_opens_and_closes_a_lane() {
        let r = repo("graph-diamond");
        let root = raw_commit(&r, &[], 1, "root");
        let a = raw_commit(&r, &[root], 2, "a");
        let b = raw_commit(&r, &[root], 3, "b");
        let m = raw_commit(&r, &[a, b], 4, "m");
        assert_eq!(
            picture(&r, &m),
            ["* m", "|\\", "| * b", "* | a", "|/", "* root"]
        );
    }

    #[test]
    fn topological_order_puts_children_first_despite_clock_skew() {
        let r = repo("graph-skew");
        let a = raw_commit(&r, &[], 100, "a");
        // The child claims an earlier time than its parent.
        let b = raw_commit(&r, &[a], 50, "b");
        let order: Vec<Id> = topological(&r, &[b])
            .unwrap()
            .into_iter()
            .map(|x| x.0)
            .collect();
        assert_eq!(order, [b, a]);
    }

    #[test]
    fn two_branches_that_never_merge_back_end_in_separate_lanes() {
        let r = repo("graph-fork");
        let root = raw_commit(&r, &[], 1, "root");
        let x = raw_commit(&r, &[root], 2, "x");
        let y = raw_commit(&r, &[root], 3, "y");
        let m = raw_commit(&r, &[x, y], 4, "m");
        let after = raw_commit(&r, &[m], 5, "after");
        assert_eq!(
            picture(&r, &after),
            ["* after", "* m", "|\\", "| * y", "* | x", "|/", "* root"]
        );
    }

    #[test]
    fn criss_cross_merges_draw_without_panicking_and_cover_every_commit() {
        let r = repo("graph-crisscross");
        let root = raw_commit(&r, &[], 1, "root");
        let x = raw_commit(&r, &[root], 2, "x");
        let y = raw_commit(&r, &[root], 3, "y");
        let m1 = raw_commit(&r, &[x, y], 4, "m1");
        let m2 = raw_commit(&r, &[y, x], 5, "m2");
        let tip = raw_commit(&r, &[m1, m2], 6, "tip");
        let rows = picture(&r, &tip);
        let commit_rows: Vec<&String> = rows.iter().filter(|l| l.contains('*')).collect();
        assert_eq!(commit_rows.len(), 6);
        assert!(rows[0].starts_with("* tip"));
    }

    #[test]
    fn random_graphs_draw_every_commit_once_children_first() {
        for seed in 1..=15u64 {
            let r = repo(&format!("graph-random-{seed}"));
            let (ids, parents) = crate::testutil::random_dag(&r, seed * 104_729, 14);
            // Start from a commit that reaches the most history: the last one.
            let tip = *ids.last().unwrap();
            let commits = topological(&r, &[tip]).unwrap();
            let rows = draw(&commits, &|_, c| c.summary().to_string());
            let mut position = std::collections::HashMap::new();
            for (row, line) in rows.iter().enumerate() {
                if line.contains('*') {
                    let label = line.rsplit(' ').next().unwrap().to_string();
                    assert!(
                        position.insert(label, row).is_none(),
                        "seed {seed}: drawn twice"
                    );
                }
            }
            assert_eq!(position.len(), commits.len(), "seed {seed}");
            for (child, ps) in parents.iter().enumerate() {
                let Some(&at) = position.get(&format!("c{child}")) else {
                    continue; // not reachable from the tip
                };
                for p in ps {
                    assert!(
                        position[&format!("c{p}")] > at,
                        "seed {seed}: parent c{p} drawn above child c{child}"
                    );
                }
            }
            for line in &rows {
                assert!(!line.ends_with(' '), "no trailing spaces: {line:?}");
            }
        }
    }
}
