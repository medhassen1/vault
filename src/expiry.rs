//! Parsing of "how old" arguments such as `2.weeks`, `3d`, `now` and `never`.

use crate::error::{Error, Result};

/// A cut-off for deleting old things.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Expiry {
    /// Everything counts as expired.
    Now,
    /// Nothing ever expires.
    Never,
    /// Expire things at least this many seconds old.
    Age(u64),
}

impl Expiry {
    /// Parse `now`, `never`, a bare number of seconds, or a number with a
    /// unit suffix: `s`, `m`, `h`, `d`, `w` (optionally spelled out, with an
    /// optional leading dot such as `2.weeks`).
    pub fn parse(text: &str) -> Result<Expiry> {
        let t = text.trim().to_ascii_lowercase();
        match t.as_str() {
            "now" | "all" => return Ok(Expiry::Now),
            "never" | "false" => return Ok(Expiry::Never),
            _ => {}
        }
        let digits: String = t.chars().take_while(|c| c.is_ascii_digit()).collect();
        let unit = t[digits.len()..].trim_start_matches(['.', ' ']);
        let bad = || Error::invalid(format!("not a valid age: {text:?}"));
        if digits.is_empty() {
            return Err(bad());
        }
        let n: u64 = digits.parse().map_err(|_| bad())?;
        let secs = match unit {
            "" | "s" | "sec" | "secs" | "second" | "seconds" => 1,
            "m" | "min" | "mins" | "minute" | "minutes" => 60,
            "h" | "hour" | "hours" => 3600,
            "d" | "day" | "days" => 86_400,
            "w" | "week" | "weeks" => 7 * 86_400,
            _ => return Err(bad()),
        };
        n.checked_mul(secs).map(Expiry::Age).ok_or_else(bad)
    }

    /// Is something last touched at `then` expired as of `now`?
    pub fn is_expired(self, then: i64, now: i64) -> bool {
        match self {
            Expiry::Now => true,
            Expiry::Never => false,
            Expiry::Age(secs) => now.saturating_sub(then) >= secs as i64,
        }
    }
}
