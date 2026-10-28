//! Per-command help derived from the usage text, and "did you mean".

use crate::cli::USAGE;

/// One entry of the usage text: the command word and every line that
/// describes it (continuation lines are indented further).
fn entries() -> Vec<(String, Vec<&'static str>)> {
    let mut out: Vec<(String, Vec<&'static str>)> = Vec::new();
    for line in USAGE.lines() {
        let indent = line.len() - line.trim_start().len();
        let trimmed = line.trim();
        if indent == 2 && !trimmed.starts_with('(') && !trimmed.is_empty() {
            // `help, version` lists several commands; otherwise the command is
            // the first word and the rest is its synopsis.
            let mut words = trimmed.split_whitespace();
            while let Some(w) = words.next() {
                out.push((w.trim_end_matches(',').to_string(), vec![line]));
                if !w.ends_with(',') {
                    break;
                }
            }
        } else if indent > 2 || trimmed.starts_with('(') {
            if let Some((_, lines)) = out.last_mut() {
                lines.push(line);
            }
        }
    }
    out
}

/// Every command named in the usage text.
pub fn commands() -> Vec<String> {
    let mut names: Vec<String> = entries().into_iter().map(|(n, _)| n).collect();
    names.sort();
    names.dedup();
    names
}

/// The usage lines for one command, or `None` if there is no such command.
pub fn usage_for(cmd: &str) -> Option<String> {
    let lines: Vec<&str> = entries()
        .into_iter()
        .filter(|(n, _)| n == cmd)
        .flat_map(|(_, l)| l)
        .collect();
    if lines.is_empty() {
        None
    } else {
        Some(lines.join("\n"))
    }
}

fn distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            cur.push((prev[j] + cost).min(prev[j + 1] + 1).min(cur[j] + 1));
        }
        prev = cur;
    }
    prev[b.len()]
}

/// The command closest to a mistyped one, if any is close enough.
pub fn suggest(typed: &str) -> Option<String> {
    let limit = if typed.len() <= 4 { 1 } else { 2 };
    commands()
        .into_iter()
        .filter(|c| c != "help" || typed.starts_with('h'))
        .map(|c| (distance(typed, &c), c))
        .filter(|(d, _)| *d <= limit)
        .min()
        .map(|(_, c)| c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_command_in_the_usage_text_is_found() {
        let cmds = commands();
        for expected in [
            "init",
            "commit",
            "merge",
            "rebase",
            "push",
            "serve",
            "gc",
            "ls-remote",
            "branch",
            "help",
            "version",
        ] {
            assert!(
                cmds.iter().any(|c| c == expected),
                "{expected} missing from {cmds:?}"
            );
        }
        assert!(!cmds.iter().any(|c| c.starts_with('(') || c.is_empty()));
    }

    #[test]
    fn usage_blocks_include_continuation_lines() {
        let merge = usage_for("merge").unwrap();
        assert!(
            merge.contains("--no-ff") && merge.contains("--continue"),
            "{merge}"
        );
        let rebase = usage_for("rebase").unwrap();
        assert!(
            rebase.contains("--onto") && rebase.contains("--abort"),
            "{rebase}"
        );
        assert!(usage_for("nonsense").is_none());
        assert!(usage_for("push").unwrap().contains("refspec"));
    }

    #[test]
    fn typos_get_suggestions_and_nonsense_does_not() {
        assert_eq!(suggest("comit").as_deref(), Some("commit"));
        assert_eq!(suggest("stats").as_deref(), Some("status"));
        assert_eq!(suggest("psh").as_deref(), Some("push"));
        assert_eq!(suggest("brnch").as_deref(), Some("branch"));
        assert_eq!(suggest("chekout").as_deref(), Some("checkout"));
        assert_eq!(suggest("zzzzzzzz"), None);
        assert_eq!(distance("kitten", "sitting"), 3);
        assert_eq!(distance("", "abc"), 3);
    }
}
