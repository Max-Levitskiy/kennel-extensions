// ISO-8601 UTC formatting and parsing. wasm32-unknown-unknown has no clock or
// date library, and pulling one in for two functions isn't worth it.

// Days since 1970-01-01 -> (year, month, day). Howard Hinnant's civil_from_days.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = i64::from(m);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

pub fn format_iso(unix: u64) -> String {
    let secs = unix as i64;
    let (y, mo, d) = civil_from_days(secs.div_euclid(86_400));
    let rem = secs.rem_euclid(86_400);
    format!("{y:04}-{mo:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

// Parses what Fellow returns: "2026-12-01T09:00:00Z", with optional fractional
// seconds and a "Z" or "±HH:MM" offset. A bare date counts as midnight UTC.
pub fn parse_iso(s: &str) -> Option<u64> {
    let s = s.trim();
    let num = |a: usize, b: usize| -> Option<i64> { s.get(a..b)?.parse().ok() };
    if s.get(4..5)? != "-" || s.get(7..8)? != "-" {
        return None;
    }
    let (y, mo, d) = (num(0, 4)?, num(5, 7)? as u32, num(8, 10)? as u32);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) {
        return None;
    }
    let mut secs = days_from_civil(y, mo, d) * 86_400;
    if s.len() > 10 {
        if !matches!(s.get(10..11)?, "T" | " ") || s.get(13..14)? != ":" {
            return None;
        }
        let (h, mi) = (num(11, 13)?, num(14, 16)?);
        let mut rest = &s[16..];
        let mut sec = 0;
        if let Some(r) = rest.strip_prefix(':') {
            sec = r.get(0..2)?.parse::<i64>().ok()?;
            rest = &r[2..];
        }
        if let Some(r) = rest.strip_prefix('.') {
            rest = r.trim_start_matches(|c: char| c.is_ascii_digit());
        }
        let offset = match rest {
            "" | "Z" | "z" => 0,
            o if o.len() == 6 && o.as_bytes()[3] == b':' => {
                let sign = match &o[0..1] { "+" => 1, "-" => -1, _ => return None };
                sign * (o[1..3].parse::<i64>().ok()? * 3600 + o[4..6].parse::<i64>().ok()? * 60)
            }
            _ => return None,
        };
        secs += h * 3600 + mi * 60 + sec - offset;
    }
    u64::try_from(secs).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_known_instants() {
        assert_eq!(format_iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_iso(1_764_581_400), "2025-12-01T09:30:00Z");
        assert_eq!(format_iso(951_782_400), "2000-02-29T00:00:00Z");
    }

    #[test]
    fn parses_fellow_timestamps() {
        assert_eq!(parse_iso("2025-12-01T09:30:00Z"), Some(1_764_581_400));
        assert_eq!(parse_iso("2025-12-01T09:30:00.123456Z"), Some(1_764_581_400));
        assert_eq!(parse_iso("2025-12-01T10:30:00+01:00"), Some(1_764_581_400));
        assert_eq!(parse_iso("2025-12-01T04:30:00-05:00"), Some(1_764_581_400));
        assert_eq!(parse_iso("2025-12-01"), Some(1_764_547_200));
        assert_eq!(parse_iso("not a date"), None);
        assert_eq!(parse_iso("2025-13-01T00:00:00Z"), None);
    }

    #[test]
    fn round_trips() {
        for t in [0, 86_399, 1_700_000_000, 4_102_444_800] {
            assert_eq!(parse_iso(&format_iso(t)), Some(t));
        }
    }
}
