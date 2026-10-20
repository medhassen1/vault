//! `.vaultignore` matching.
//!
//! One pattern per line; `#` starts a comment. Supported syntax:
//! `*` and `?` wildcards (not crossing `/`), a trailing `/` to match only
//! directories, a leading `/` or an inner `/` to anchor the pattern to the
//! repository root, and a leading `!` to re-include. The last match wins.
//! The `.vault` directory is always ignored.

#[derive(Debug, Clone, PartialEq, Eq)]
struct Pattern {
    glob: String,
    dir_only: bool,
    anchored: bool,
    negate: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Ignore {
    patterns: Vec<Pattern>,
}

/// Match `text` against a glob with `*` and `?` that never crosses `/`.
pub fn glob_match(glob: &str, text: &str) -> bool {
    fn go(g: &[u8], t: &[u8]) -> bool {
        match g.first() {
            None => t.is_empty(),
            Some(b'*') => {
                let rest = &g[1..];
                (0..=t.len())
                    .take_while(|&i| i == 0 || t[i - 1] != b'/')
                    .any(|i| go(rest, &t[i..]))
            }
            Some(b'?') => !t.is_empty() && t[0] != b'/' && go(&g[1..], &t[1..]),
            Some(&c) => t.first() == Some(&c) && go(&g[1..], &t[1..]),
        }
    }
    go(glob.as_bytes(), text.as_bytes())
}

impl Ignore {
    pub fn parse(text: &str) -> Ignore {
        let mut patterns = Vec::new();
        for raw in text.lines() {
            let line = raw.trim_end();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (negate, line) = match line.strip_prefix('!') {
                Some(rest) => (true, rest),
                None => (false, line),
            };
            let (dir_only, line) = match line.strip_suffix('/') {
                Some(rest) => (true, rest),
                None => (false, line),
            };
            let anchored = line.starts_with('/') || line.contains('/');
            let glob = line.trim_start_matches('/').to_string();
            if glob.is_empty() {
                continue;
            }
            patterns.push(Pattern {
                glob,
                dir_only,
                anchored,
                negate,
            });
        }
        Ignore { patterns }
    }

    /// Is `path` (repo-relative, `/` separated) ignored? A path is ignored if
    /// it, or any parent directory, is.
    pub fn is_ignored(&self, path: &str, is_dir: bool) -> bool {
        let parts: Vec<&str> = path.split('/').collect();
        if parts.first() == Some(&".vault") {
            return true;
        }
        let mut ignored = false;
        for depth in 1..=parts.len() {
            let prefix = parts[..depth].join("/");
            let dir = depth < parts.len() || is_dir;
            let mut hit = None;
            for p in &self.patterns {
                if p.dir_only && !dir {
                    continue;
                }
                let matched = if p.anchored {
                    glob_match(&p.glob, &prefix)
                } else {
                    glob_match(&p.glob, parts[depth - 1])
                };
                if matched {
                    hit = Some(!p.negate);
                }
            }
            if let Some(h) = hit {
                ignored = h;
            }
        }
        ignored
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs() {
        assert!(glob_match("*.rs", "main.rs"));
        assert!(!glob_match("*.rs", "src/main.rs"));
        assert!(glob_match("a?c", "abc"));
        assert!(!glob_match("a?c", "a/c"));
        assert!(glob_match("*", ""));
        assert!(glob_match("src/*/x", "src/a/x"));
        assert!(!glob_match("src/*/x", "src/a/b/x"));
    }

    #[test]
    fn basename_patterns_match_at_any_depth() {
        let ig = Ignore::parse("*.log\nnode_modules/\n");
        assert!(ig.is_ignored("a.log", false));
        assert!(ig.is_ignored("deep/er/b.log", false));
        assert!(ig.is_ignored("node_modules", true));
        assert!(!ig.is_ignored("node_modules", false));
        assert!(ig.is_ignored("x/node_modules/pkg/index.js", false));
        assert!(!ig.is_ignored("src/main.rs", false));
    }

    #[test]
    fn anchored_patterns() {
        let ig = Ignore::parse("/build\ndocs/tmp\n");
        assert!(ig.is_ignored("build", true));
        assert!(ig.is_ignored("build/out.o", false));
        assert!(!ig.is_ignored("src/build", true));
        assert!(ig.is_ignored("docs/tmp", false));
        assert!(!ig.is_ignored("other/docs/tmp", false));
    }

    #[test]
    fn negation_and_order() {
        let ig = Ignore::parse("*.txt\n!keep.txt\n");
        assert!(ig.is_ignored("a.txt", false));
        assert!(!ig.is_ignored("keep.txt", false));
        let ig = Ignore::parse("!keep.txt\n*.txt\n");
        assert!(ig.is_ignored("keep.txt", false));
    }

    #[test]
    fn comments_blank_lines_and_vault_dir() {
        let ig = Ignore::parse("# comment\n\n   \n/\n");
        assert!(!ig.is_ignored("anything", false));
        assert!(ig.is_ignored(".vault", true));
        assert!(ig.is_ignored(".vault/objects/ab/cd", false));
        assert!(!ig.is_ignored(".vaultignore", false));
    }
}
