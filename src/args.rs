//! A tiny command-line option parser.
//!
//! Each command declares which options take a value and which are plain
//! flags. `--name=value`, clustered short flags (`-am msg`) and a `--`
//! separator are supported.

use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug)]
pub enum ArgError {
    Unknown(String),
    MissingValue(String),
}

impl std::fmt::Display for ArgError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ArgError::Unknown(a) => write!(f, "unknown option {a}"),
            ArgError::MissingValue(a) => write!(f, "option {a} needs a value"),
        }
    }
}

#[derive(Debug, Default)]
pub struct Parsed {
    flags: BTreeSet<String>,
    values: BTreeMap<String, Vec<String>>,
    /// Positional arguments before any `--`.
    pub positional: Vec<String>,
    /// Everything after `--`.
    pub after_dashes: Vec<String>,
}

fn canonical(name: &str) -> &str {
    match name {
        "--message" => "-m",
        "--cached" => "--staged",
        "--delete" => "-d",
        "--number" | "--max-count" => "-n",
        "--all" => "-a",
        "--recursive" => "-r",
        "--write" => "-w",
        "--list" => "-l",
        other => other,
    }
}

impl Parsed {
    pub fn flag(&self, name: &str) -> bool {
        self.flags.contains(name)
    }

    pub fn value(&self, name: &str) -> Option<&str> {
        self.values
            .get(name)
            .and_then(|v| v.last())
            .map(String::as_str)
    }

    pub fn values(&self, name: &str) -> &[String] {
        self.values.get(name).map(Vec::as_slice).unwrap_or(&[])
    }
}

pub fn parse(args: &[String], with_value: &[&str], flags: &[&str]) -> Result<Parsed, ArgError> {
    let is_value = |a: &str| with_value.contains(&a);
    let is_flag = |a: &str| flags.contains(&a);
    let mut out = Parsed::default();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        i += 1;
        if arg == "--" {
            out.after_dashes = args[i..].to_vec();
            break;
        }
        if let Some((name, value)) = arg.strip_prefix("--").and_then(|_| arg.split_once('=')) {
            let name = canonical(name);
            if !is_value(name) {
                return Err(ArgError::Unknown(arg.to_string()));
            }
            out.values
                .entry(name.to_string())
                .or_default()
                .push(value.to_string());
            continue;
        }
        let name = canonical(arg);
        if is_value(name) {
            let v = args
                .get(i)
                .ok_or_else(|| ArgError::MissingValue(arg.to_string()))?;
            i += 1;
            out.values
                .entry(name.to_string())
                .or_default()
                .push(v.clone());
        } else if is_flag(name) {
            out.flags.insert(name.to_string());
        } else if arg.len() > 2
            && arg.starts_with('-')
            && !arg.starts_with("--")
            && arg[1..]
                .chars()
                .all(|c| is_flag(&format!("-{c}")) || is_value(&format!("-{c}")))
        {
            // Clustered short options: every char but the last must be a flag.
            let chars: Vec<char> = arg[1..].chars().collect();
            for (n, c) in chars.iter().enumerate() {
                let short = format!("-{c}");
                if is_value(&short) {
                    if n != chars.len() - 1 {
                        return Err(ArgError::Unknown(arg.to_string()));
                    }
                    let v = args
                        .get(i)
                        .ok_or_else(|| ArgError::MissingValue(short.clone()))?;
                    i += 1;
                    out.values.entry(short).or_default().push(v.clone());
                } else {
                    out.flags.insert(short);
                }
            }
        } else if arg.starts_with('-') && arg.len() > 1 {
            return Err(ArgError::Unknown(arg.to_string()));
        } else {
            out.positional.push(arg.to_string());
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn flags_values_and_positionals() {
        let p = parse(
            &a(&["-m", "msg", "--staged", "x", "-n", "3", "y"]),
            &["-m", "-n"],
            &["--staged"],
        )
        .unwrap();
        assert_eq!(p.value("-m"), Some("msg"));
        assert_eq!(p.value("-n"), Some("3"));
        assert!(p.flag("--staged") && !p.flag("-a"));
        assert_eq!(p.positional, ["x", "y"]);
    }

    #[test]
    fn long_forms_aliases_and_repeats() {
        let p = parse(
            &a(&["--message=one", "--message", "two", "--cached"]),
            &["-m"],
            &["--staged"],
        )
        .unwrap();
        assert_eq!(p.values("-m"), ["one", "two"]);
        assert!(p.flag("--staged"));
    }

    #[test]
    fn clustered_short_flags() {
        let p = parse(&a(&["-am", "text"]), &["-m"], &["-a"]).unwrap();
        assert!(p.flag("-a"));
        assert_eq!(p.value("-m"), Some("text"));
        assert!(parse(&a(&["-ma", "text"]), &["-m"], &["-a"]).is_err());
    }

    #[test]
    fn double_dash_stops_option_parsing() {
        let p = parse(&a(&["rev", "--", "-weird", "path"]), &[], &[]).unwrap();
        assert_eq!(p.positional, ["rev"]);
        assert_eq!(p.after_dashes, ["-weird", "path"]);
    }

    #[test]
    fn errors() {
        assert!(matches!(
            parse(&a(&["--bogus"]), &[], &[]),
            Err(ArgError::Unknown(_))
        ));
        assert!(matches!(
            parse(&a(&["-m"]), &["-m"], &[]),
            Err(ArgError::MissingValue(_))
        ));
        assert!(matches!(
            parse(&a(&["--staged=1"]), &[], &["--staged"]),
            Err(ArgError::Unknown(_))
        ));
        assert_eq!(parse(&a(&["-"]), &[], &[]).unwrap().positional, ["-"]);
    }
}
