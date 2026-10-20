//! Line diffs using Myers' O(ND) algorithm, with unified output.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Equal,
    Delete,
    Insert,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edit<'a> {
    pub op: Op,
    pub line: &'a str,
}

/// Split text into lines without terminators. A missing final newline is
/// not distinguished from a present one.
pub fn split_lines(text: &str) -> Vec<&str> {
    text.lines().collect()
}

/// Shortest edit script turning `a` into `b`.
pub fn diff_lines<'a>(a: &[&'a str], b: &[&'a str]) -> Vec<Edit<'a>> {
    let n = a.len() as isize;
    let m = b.len() as isize;
    let max = n + m;
    let off = max;
    let idx = |k: isize| (k + off) as usize;
    let mut v = vec![0isize; (2 * max + 2) as usize];
    let mut trace: Vec<Vec<isize>> = Vec::new();
    'search: for d in 0..=max {
        trace.push(v.clone());
        let mut k = -d;
        while k <= d {
            let mut x = if k == -d || (k != d && v[idx(k - 1)] < v[idx(k + 1)]) {
                v[idx(k + 1)]
            } else {
                v[idx(k - 1)] + 1
            };
            let mut y = x - k;
            while x < n && y < m && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            v[idx(k)] = x;
            if x >= n && y >= m {
                break 'search;
            }
            k += 2;
        }
    }
    let mut edits = Vec::new();
    let (mut x, mut y) = (n, m);
    for d in (0..trace.len() as isize).rev() {
        let v = &trace[d as usize];
        let k = x - y;
        let prev_k = if k == -d || (k != d && v[idx(k - 1)] < v[idx(k + 1)]) {
            k + 1
        } else {
            k - 1
        };
        let prev_x = v[idx(prev_k)];
        let prev_y = prev_x - prev_k;
        while x > prev_x && y > prev_y {
            edits.push(Edit {
                op: Op::Equal,
                line: a[(x - 1) as usize],
            });
            x -= 1;
            y -= 1;
        }
        if d > 0 {
            if x == prev_x {
                edits.push(Edit {
                    op: Op::Insert,
                    line: b[prev_y as usize],
                });
            } else {
                edits.push(Edit {
                    op: Op::Delete,
                    line: a[prev_x as usize],
                });
            }
        }
        x = prev_x;
        y = prev_y;
    }
    edits.reverse();
    edits
}

/// Counts of (inserted, deleted) lines.
pub fn stat(edits: &[Edit<'_>]) -> (usize, usize) {
    let ins = edits.iter().filter(|e| e.op == Op::Insert).count();
    let del = edits.iter().filter(|e| e.op == Op::Delete).count();
    (ins, del)
}

/// Unified diff hunks (without file headers); empty when nothing changed.
pub fn unified_hunks(edits: &[Edit<'_>], context: usize) -> String {
    let changed: Vec<usize> = edits
        .iter()
        .enumerate()
        .filter(|(_, e)| e.op != Op::Equal)
        .map(|(i, _)| i)
        .collect();
    if changed.is_empty() {
        return String::new();
    }
    // Merge changes whose context windows touch into ranges of edit indices.
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for &i in &changed {
        let lo = i.saturating_sub(context);
        let hi = (i + context + 1).min(edits.len());
        match ranges.last_mut() {
            Some(last) if lo <= last.1 => last.1 = last.1.max(hi),
            _ => ranges.push((lo, hi)),
        }
    }
    // Line numbers before each edit.
    let mut a_before = Vec::with_capacity(edits.len() + 1);
    let mut b_before = Vec::with_capacity(edits.len() + 1);
    let (mut a_n, mut b_n) = (0usize, 0usize);
    for e in edits {
        a_before.push(a_n);
        b_before.push(b_n);
        if e.op != Op::Insert {
            a_n += 1;
        }
        if e.op != Op::Delete {
            b_n += 1;
        }
    }
    let mut out = String::new();
    for (lo, hi) in ranges {
        let slice = &edits[lo..hi];
        let a_len = slice.iter().filter(|e| e.op != Op::Insert).count();
        let b_len = slice.iter().filter(|e| e.op != Op::Delete).count();
        let a_start = if a_len == 0 {
            a_before[lo]
        } else {
            a_before[lo] + 1
        };
        let b_start = if b_len == 0 {
            b_before[lo]
        } else {
            b_before[lo] + 1
        };
        out.push_str(&format!("@@ -{a_start},{a_len} +{b_start},{b_len} @@\n"));
        for e in slice {
            let sign = match e.op {
                Op::Equal => ' ',
                Op::Delete => '-',
                Op::Insert => '+',
            };
            out.push(sign);
            out.push_str(e.line);
            out.push('\n');
        }
    }
    out
}

/// A complete unified diff for one file, or empty when the texts match.
pub fn unified(old_name: &str, new_name: &str, old: &str, new: &str, context: usize) -> String {
    let a = split_lines(old);
    let b = split_lines(new);
    let hunks = unified_hunks(&diff_lines(&a, &b), context);
    if hunks.is_empty() {
        return String::new();
    }
    format!("--- {old_name}\n+++ {new_name}\n{hunks}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(edits: &[Edit<'_>]) -> (Vec<String>, Vec<String>) {
        let mut a = Vec::new();
        let mut b = Vec::new();
        for e in edits {
            if e.op != Op::Insert {
                a.push(e.line.to_string());
            }
            if e.op != Op::Delete {
                b.push(e.line.to_string());
            }
        }
        (a, b)
    }

    fn check(a: &[&str], b: &[&str]) -> usize {
        let edits = diff_lines(a, b);
        let (ra, rb) = apply(&edits);
        assert_eq!(ra, a, "old side");
        assert_eq!(rb, b, "new side");
        let (i, d) = stat(&edits);
        i + d
    }

    #[test]
    fn identical_and_empty() {
        assert_eq!(check(&[], &[]), 0);
        assert_eq!(check(&["a", "b"], &["a", "b"]), 0);
        assert_eq!(check(&[], &["a", "b"]), 2);
        assert_eq!(check(&["a", "b"], &[]), 2);
    }

    #[test]
    fn minimal_scripts() {
        assert_eq!(check(&["a", "b", "c"], &["a", "x", "c"]), 2);
        assert_eq!(check(&["a", "b", "c", "d"], &["b", "c"]), 2);
        assert_eq!(
            check(
                &["A", "B", "C", "A", "B", "B", "A"],
                &["C", "B", "A", "B", "A", "C"]
            ),
            5
        );
        assert_eq!(check(&["x"], &["y"]), 2);
    }

    #[test]
    fn randomised_scripts_reconstruct_both_sides() {
        let mut seed = 7u64;
        let mut next = |m: u64| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) % m
        };
        let alphabet = ["a", "b", "c", "d"];
        for _ in 0..200 {
            let a: Vec<&str> = (0..next(12)).map(|_| alphabet[next(4) as usize]).collect();
            let b: Vec<&str> = (0..next(12)).map(|_| alphabet[next(4) as usize]).collect();
            check(&a, &b);
        }
    }

    #[test]
    fn unified_output() {
        let old = "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n";
        let new = "1\n2\n3\nfour\n5\n6\n7\n8\n9\n10\nextra\n";
        let d = unified("a/f", "b/f", old, new, 2);
        assert!(d.starts_with("--- a/f\n+++ b/f\n"));
        assert!(
            d.contains("@@ -2,5 +2,5 @@\n 2\n 3\n-4\n+four\n 5\n 6\n"),
            "{d}"
        );
        assert!(d.contains("@@ -9,2 +9,3 @@\n 9\n 10\n+extra\n"), "{d}");
    }

    #[test]
    fn nearby_changes_share_a_hunk() {
        let old = "a\nb\nc\nd\ne\n";
        let new = "A\nb\nc\nd\nE\n";
        let d = unified("x", "y", old, new, 3);
        assert_eq!(d.matches("@@").count(), 2, "one hunk header: {d}");
    }

    #[test]
    fn no_changes_gives_empty_diff() {
        assert_eq!(unified("a", "b", "same\n", "same\n", 3), "");
        let d = unified("a", "b", "", "new\n", 3);
        assert!(d.contains("@@ -0,0 +1,1 @@\n+new\n"), "{d}");
    }
}
