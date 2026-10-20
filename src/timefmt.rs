//! Formatting unix timestamps as UTC dates without a date library.

/// Days since 1970-01-01 to (year, month, day), proleptic Gregorian.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// `YYYY-MM-DD HH:MM:SS +0000`
pub fn format_utc(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02} +0000",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_instants() {
        assert_eq!(format_utc(0), "1970-01-01 00:00:00 +0000");
        assert_eq!(format_utc(1_700_000_000), "2023-11-14 22:13:20 +0000");
        assert_eq!(format_utc(951_782_400), "2000-02-29 00:00:00 +0000");
        assert_eq!(format_utc(1_782_000_000), "2026-06-21 00:00:00 +0000");
    }

    #[test]
    fn day_boundaries_and_negative_times() {
        assert_eq!(format_utc(86_399), "1970-01-01 23:59:59 +0000");
        assert_eq!(format_utc(86_400), "1970-01-02 00:00:00 +0000");
        assert_eq!(format_utc(-1), "1969-12-31 23:59:59 +0000");
    }
}
