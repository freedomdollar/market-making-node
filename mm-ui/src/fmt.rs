//! Number and time formatting shared by the screens.

/// `1234.5` with 2 decimals becomes `1,234.50`. Negative values get a real minus sign.
pub fn num(v: f64, decimals: usize) -> String {
    let digits = format!("{:.*}", decimals, v.abs());
    let (int, frac) = match digits.split_once('.') {
        Some((int, frac)) => (int, Some(frac)),
        None => (digits.as_str(), None),
    };
    let mut out = String::with_capacity(digits.len() + 4);
    if v < 0.0 && digits.bytes().any(|b| (b'1'..=b'9').contains(&b)) {
        out.push('−');
    }
    for (i, ch) in int.chars().enumerate() {
        if i > 0 && (int.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    if let Some(frac) = frac {
        out.push('.');
        out.push_str(frac);
    }
    out
}

/// Like [`num`] without trailing zeros: `0.5`, `25`, `1,250.75`. For a figure the user typed, shown as typed.
pub fn trimmed(v: f64, max_decimals: usize) -> String {
    let s = num(v, max_decimals);
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        s
    }
}

/// A price on the fUSD/ZANO market: five decimals, no separators.
pub fn price(v: f64) -> String {
    format!("{v:.5}")
}

/// Always shows a sign: `+0.54`, `−0.16`.
pub fn signed(v: f64, decimals: usize) -> String {
    let body = num(v.abs(), decimals);
    let rounds_to_zero = !body.bytes().any(|b| (b'1'..=b'9').contains(&b));
    if v >= 0.0 || rounds_to_zero {
        format!("+{body}")
    } else {
        format!("−{body}")
    }
}

/// A cost line: `−0.36`, or `0.00` when there was none.
pub fn cost(v: f64, decimals: usize) -> String {
    let body = num(v.abs(), decimals);
    if body.bytes().any(|b| (b'1'..=b'9').contains(&b)) {
        format!("−{body}")
    } else {
        body
    }
}

/// `8s`, `6m 12s`, `4h 12m`.
pub fn duration(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m {}s", secs / 60, secs % 60)
    } else {
        format!("{}h {}m", secs / 3600, secs % 3600 / 60)
    }
}

/// `19:47:38` in the zone given by `utc_offset_secs`.
pub fn hms(unix: i64, utc_offset_secs: i32) -> String {
    let t = (unix + i64::from(utc_offset_secs)).rem_euclid(86_400);
    format!("{:02}:{:02}:{:02}", t / 3600, t % 3600 / 60, t % 60)
}

/// `19:45` in the zone given by `utc_offset_secs`.
pub fn hm(unix: i64, utc_offset_secs: i32) -> String {
    let t = (unix + i64::from(utc_offset_secs)).rem_euclid(86_400);
    format!("{:02}:{:02}", t / 3600, t % 3600 / 60)
}

/// `1 Dec` in the zone given by `utc_offset_secs`.
pub fn day_month(unix: i64, utc_offset_secs: i32) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let days = (unix + i64::from(utc_offset_secs)).div_euclid(86_400);
    let (_, month, day) = civil_from_days(days);
    format!("{day} {}", MONTHS[(month - 1) as usize])
}

/// Days since 1970-01-01 to (year, month, day). Howard Hinnant's algorithm.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_thousands() {
        assert_eq!(num(1234.5, 2), "1,234.50");
        assert_eq!(num(12_640.0, 2), "12,640.00");
        assert_eq!(num(999.0, 0), "999");
        assert_eq!(num(-1500.0, 0), "−1,500");
        assert_eq!(num(-0.001, 2), "0.00");
    }

    #[test]
    fn trimmed_shows_a_figure_as_typed() {
        assert_eq!(trimmed(0.5, 2), "0.5");
        assert_eq!(trimmed(25.0, 2), "25");
        assert_eq!(trimmed(1250.75, 2), "1,250.75");
        assert_eq!(trimmed(100.0, 0), "100");
    }

    #[test]
    fn signs() {
        assert_eq!(signed(0.54, 2), "+0.54");
        assert_eq!(signed(-0.156, 2), "−0.16");
        assert_eq!(signed(-0.001, 2), "+0.00");
        assert_eq!(cost(0.36, 2), "−0.36");
        assert_eq!(cost(0.0, 2), "0.00");
    }

    #[test]
    fn times() {
        // 2026-12-01 18:47:38 UTC, shown at UTC+1.
        let t = 1_796_083_200 + 18 * 3600 + 47 * 60 + 38;
        assert_eq!(hms(t, 3600), "19:47:38");
        assert_eq!(hm(t, 3600), "19:47");
        assert_eq!(day_month(t, 3600), "1 Dec");
        assert_eq!(day_month(t - 3 * 86_400, 3600), "28 Nov");
        assert_eq!(duration(372), "6m 12s");
        assert_eq!(duration(15_120), "4h 12m");
    }
}
