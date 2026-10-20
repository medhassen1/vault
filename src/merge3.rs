//! Line-level three-way merge (the diff3 idea) built on the Myers diff.
//!
//! Both sides are diffed against the common base. Base lines that survive
//! unchanged on *both* sides act as synchronisation points; between two such
//! points, a side that did not change the region yields to the other, and two
//! different edits of the same region become a conflict.

use crate::diff::{diff_lines, Op};

/// Names printed after the `<<<<<<<` and `>>>>>>>` markers.
#[derive(Clone, Copy, Debug)]
pub struct Labels<'a> {
    pub ours: &'a str,
    pub theirs: &'a str,
}

/// Result of merging one file.
#[derive(Debug, PartialEq, Eq)]
pub struct Merged {
    pub text: String,
    /// Number of conflicting regions (zero means a clean merge).
    pub conflicts: usize,
}

/// Split keeping line terminators, so a missing final newline is a real
/// difference and survives the merge.
pub fn lines(text: &str) -> Vec<&str> {
    text.split_inclusive('\n').collect()
}

/// For each base line, the index of the line it matches on `side`, if the
/// diff kept it.
fn matches(base: &[&str], side: &[&str]) -> Vec<Option<usize>> {
    let mut out = vec![None; base.len()];
    let (mut bi, mut si) = (0, 0);
    for edit in diff_lines(base, side) {
        match edit.op {
            Op::Equal => {
                out[bi] = Some(si);
                bi += 1;
                si += 1;
            }
            Op::Delete => bi += 1,
            Op::Insert => si += 1,
        }
    }
    out
}

fn push_section(out: &mut String, section: &[&str]) {
    for line in section {
        out.push_str(line);
    }
    if section.last().is_some_and(|l| !l.ends_with('\n')) {
        out.push('\n');
    }
}

/// Resolve one region between synchronisation points. Returns true on conflict.
fn resolve(
    out: &mut String,
    base: &[&str],
    ours: &[&str],
    theirs: &[&str],
    labels: &Labels<'_>,
) -> bool {
    if ours == base {
        push_all(out, theirs);
        return false;
    }
    if theirs == base || ours == theirs {
        push_all(out, ours);
        return false;
    }
    out.push_str(&format!("<<<<<<< {}\n", labels.ours));
    push_section(out, ours);
    out.push_str("=======\n");
    push_section(out, theirs);
    out.push_str(&format!(">>>>>>> {}\n", labels.theirs));
    true
}

fn push_all(out: &mut String, section: &[&str]) {
    for line in section {
        out.push_str(line);
    }
}

/// Merge `ours` and `theirs`, both derived from `base`.
pub fn merge(base: &str, ours: &str, theirs: &str, labels: &Labels<'_>) -> Merged {
    let b = lines(base);
    let o = lines(ours);
    let t = lines(theirs);
    let mo = matches(&b, &o);
    let mt = matches(&b, &t);

    let mut text = String::new();
    let mut conflicts = 0;
    let (mut bi, mut oi, mut ti) = (0, 0, 0);
    for i in 0..=b.len() {
        let sync = if i == b.len() {
            Some((o.len(), t.len()))
        } else {
            mo[i].zip(mt[i])
        };
        let Some((so, st)) = sync else { continue };
        if resolve(&mut text, &b[bi..i], &o[oi..so], &t[ti..st], labels) {
            conflicts += 1;
        }
        if i < b.len() {
            text.push_str(b[i]);
        }
        bi = i + 1;
        oi = so + 1;
        ti = st + 1;
    }
    Merged { text, conflicts }
}

/// True if the bytes look binary (contain a NUL), so a line merge makes no sense.
pub fn is_binary(data: &[u8]) -> bool {
    data.contains(&0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const L: Labels<'static> = Labels {
        ours: "HEAD",
        theirs: "topic",
    };

    fn m(base: &str, ours: &str, theirs: &str) -> Merged {
        merge(base, ours, theirs, &L)
    }

    #[test]
    fn untouched_sides_merge_to_the_same_text() {
        let r = m("a\nb\nc\n", "a\nb\nc\n", "a\nb\nc\n");
        assert_eq!(
            r,
            Merged {
                text: "a\nb\nc\n".into(),
                conflicts: 0
            }
        );
    }

    #[test]
    fn one_sided_edits_are_taken() {
        assert_eq!(m("a\nb\n", "a\nB\n", "a\nb\n").text, "a\nB\n");
        assert_eq!(m("a\nb\n", "a\nb\n", "a\nB\n").text, "a\nB\n");
    }

    #[test]
    fn distant_edits_combine() {
        let base = "1\n2\n3\n4\n5\n6\n7\n";
        let ours = "ONE\n2\n3\n4\n5\n6\n7\n";
        let theirs = "1\n2\n3\n4\n5\n6\nSEVEN\n";
        let r = m(base, ours, theirs);
        assert_eq!(r.text, "ONE\n2\n3\n4\n5\n6\nSEVEN\n");
        assert_eq!(r.conflicts, 0);
    }

    #[test]
    fn identical_edits_do_not_conflict() {
        let r = m("a\nb\nc\n", "a\nX\nc\n", "a\nX\nc\n");
        assert_eq!(
            r,
            Merged {
                text: "a\nX\nc\n".into(),
                conflicts: 0
            }
        );
    }

    #[test]
    fn different_edits_of_one_line_conflict() {
        let r = m("a\nb\nc\n", "a\nours\nc\n", "a\ntheirs\nc\n");
        assert_eq!(r.conflicts, 1);
        assert_eq!(
            r.text,
            "a\n<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> topic\nc\n"
        );
    }

    #[test]
    fn adjacent_edits_conflict_like_git() {
        let r = m("a\nb\nc\nd\n", "a\nB\nc\nd\n", "a\nb\nC\nd\n");
        assert_eq!(r.conflicts, 1);
    }

    #[test]
    fn deletion_against_unchanged_wins() {
        let r = m("a\nb\nc\n", "a\nc\n", "a\nb\nc\n");
        assert_eq!(
            r,
            Merged {
                text: "a\nc\n".into(),
                conflicts: 0
            }
        );
        let r = m("a\nb\nc\n", "a\nb\nc\n", "a\nc\n");
        assert_eq!(r.text, "a\nc\n");
    }

    #[test]
    fn deletion_against_edit_conflicts() {
        let r = m("a\nb\nc\n", "a\nc\n", "a\nBEE\nc\n");
        assert_eq!(r.conflicts, 1);
        assert_eq!(r.text, "a\n<<<<<<< HEAD\n=======\nBEE\n>>>>>>> topic\nc\n");
    }

    #[test]
    fn insertions_at_both_ends_combine() {
        let r = m("mid\n", "top\nmid\n", "mid\nbottom\n");
        assert_eq!(
            r,
            Merged {
                text: "top\nmid\nbottom\n".into(),
                conflicts: 0
            }
        );
    }

    #[test]
    fn add_add_with_empty_base_conflicts_unless_equal() {
        let r = m("", "one\n", "two\n");
        assert_eq!(r.conflicts, 1);
        assert_eq!(m("", "same\n", "same\n").conflicts, 0);
        assert_eq!(m("", "", "new\n").text, "new\n");
    }

    #[test]
    fn missing_final_newline_is_preserved_and_conflicts_stay_well_formed() {
        assert_eq!(m("a\nb", "a\nb", "a\nB").text, "a\nB");
        let r = m("a\nb", "a\nours", "a\ntheirs");
        assert_eq!(
            r.text,
            "a\n<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> topic\n"
        );
    }

    #[test]
    fn two_separate_conflicts_are_counted() {
        let base = "a\nm1\nb\nc\nd\nm2\ne\n";
        let ours = "a\nO1\nb\nc\nd\nO2\ne\n";
        let theirs = "a\nT1\nb\nc\nd\nT2\ne\n";
        let r = m(base, ours, theirs);
        assert_eq!(r.conflicts, 2);
        assert_eq!(r.text.matches("<<<<<<<").count(), 2);
    }

    #[test]
    fn binary_detection() {
        assert!(is_binary(b"abc\0def"));
        assert!(!is_binary(b"plain text\n"));
    }

    /// Tiny deterministic generator so failures are reproducible.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }

    fn join(lines: &[String]) -> String {
        lines.iter().map(|l| format!("{l}\n")).collect()
    }

    #[test]
    fn identity_laws_hold_for_random_texts() {
        let mut rng = Rng(0x1234_5678_9abc_def1);
        for _ in 0..200 {
            let n = rng.below(20) as usize;
            let base: Vec<String> = (0..n).map(|i| format!("base {i}")).collect();
            let mut changed = Vec::new();
            for l in &base {
                if rng.below(4) == 0 {
                    continue; // dropped line
                }
                changed.push(if rng.below(3) == 0 {
                    format!("{l}!")
                } else {
                    l.clone()
                });
            }
            let (b, x) = (join(&base), join(&changed));
            assert_eq!(
                m(&b, &x, &b),
                Merged {
                    text: x.clone(),
                    conflicts: 0
                }
            );
            assert_eq!(
                m(&b, &b, &x),
                Merged {
                    text: x.clone(),
                    conflicts: 0
                }
            );
            assert_eq!(
                m(&x, &x, &x),
                Merged {
                    text: x.clone(),
                    conflicts: 0
                }
            );
            assert_eq!(
                m(&b, &x, &x),
                Merged {
                    text: x.clone(),
                    conflicts: 0
                }
            );
        }
    }

    #[test]
    fn well_separated_edits_always_merge_cleanly_in_both_directions() {
        let mut rng = Rng(0x0dd_ba11_cafe);
        for case in 0..200 {
            let n = 12 + rng.below(30) as usize;
            let base: Vec<String> = (0..n).map(|i| format!("line {i}")).collect();
            let mut ours = base.clone();
            let mut theirs = base.clone();
            let mut want = base.clone();
            for i in 0..n {
                if rng.below(2) == 0 {
                    continue;
                }
                // Ours edits positions 0, 6, 12...; theirs edits 3, 9, 15...
                if i % 6 == 0 {
                    ours[i] = format!("ours {i}");
                    want[i] = ours[i].clone();
                } else if i % 6 == 3 {
                    theirs[i] = format!("theirs {i}");
                    want[i] = theirs[i].clone();
                }
            }
            let (b, o, t, w) = (join(&base), join(&ours), join(&theirs), join(&want));
            assert_eq!(
                m(&b, &o, &t),
                Merged {
                    text: w.clone(),
                    conflicts: 0
                },
                "case {case}"
            );
            let swapped = merge(
                &b,
                &t,
                &o,
                &Labels {
                    ours: "t",
                    theirs: "o",
                },
            );
            assert_eq!(
                swapped,
                Merged {
                    text: w,
                    conflicts: 0
                },
                "case {case} swapped"
            );
        }
    }

    #[test]
    fn conflicts_are_symmetric_in_count() {
        let mut rng = Rng(99);
        for _ in 0..100 {
            let n = 5 + rng.below(10) as usize;
            let base: Vec<String> = (0..n).map(|i| format!("l{i}")).collect();
            let edit = |rng: &mut Rng, tag: &str| {
                let mut v = base.clone();
                for line in v.iter_mut() {
                    if rng.below(3) == 0 {
                        *line = format!("{tag}-{line}");
                    }
                }
                v
            };
            let (o, t) = (edit(&mut rng, "o"), edit(&mut rng, "t"));
            let (b, o, t) = (join(&base), join(&o), join(&t));
            let ab = m(&b, &o, &t);
            let ba = merge(&b, &t, &o, &L);
            assert_eq!(ab.conflicts, ba.conflicts);
            assert_eq!(ab.text.matches("<<<<<<<").count(), ab.conflicts);
        }
    }
}
