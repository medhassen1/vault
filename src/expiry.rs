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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_keywords_and_units() {
        assert_eq!(Expiry::parse("now").unwrap(), Expiry::Now);
        assert_eq!(Expiry::parse("NEVER").unwrap(), Expiry::Never);
        assert_eq!(Expiry::parse("90").unwrap(), Expiry::Age(90));
        assert_eq!(Expiry::parse("10s").unwrap(), Expiry::Age(10));
        assert_eq!(Expiry::parse("5m").unwrap(), Expiry::Age(300));
        assert_eq!(Expiry::parse("2h").unwrap(), Expiry::Age(7200));
        assert_eq!(Expiry::parse("3d").unwrap(), Expiry::Age(259_200));
        assert_eq!(Expiry::parse("2.weeks").unwrap(), Expiry::Age(1_209_600));
        assert_eq!(Expiry::parse("1 day").unwrap(), Expiry::Age(86_400));
        assert_eq!(Expiry::parse(" 14.days ").unwrap(), Expiry::Age(1_209_600));
    }

    #[test]
    fn rejects_nonsense() {
        for bad in [
            "",
            "soon",
            "-1d",
            "3fortnights",
            "d",
            "99999999999999999999d",
        ] {
            assert!(Expiry::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn expiry_decisions() {
        assert!(Expiry::Now.is_expired(100, 100));
        assert!(!Expiry::Never.is_expired(0, 1_000_000));
        let a = Expiry::Age(60);
        assert!(!a.is_expired(100, 159));
        assert!(a.is_expired(100, 160));
        assert!(a.is_expired(100, 5000));
        // A timestamp in the future is never old enough.
        assert!(!a.is_expired(500, 100));
    }
}
