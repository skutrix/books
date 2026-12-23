//! Money is always a signed integer number of cents.

use crate::{invalid, CoreResult};

/// Parses amounts as they appear in bank exports: `1,234.56`, `-12.5`, `(12.00)`, `$5`, `5.00-`.
pub fn parse_cents(input: &str) -> CoreResult<i64> {
    let mut s = input.trim().to_string();
    if s.is_empty() {
        return invalid("empty amount");
    }
    let mut negative = false;
    if s.starts_with('(') && s.ends_with(')') {
        negative = true;
        s = s[1..s.len() - 1].to_string();
    }
    if let Some(rest) = s.strip_suffix('-') {
        negative = !negative;
        s = rest.to_string();
    }
    s.retain(|c| c != ',' && c != '$' && c != ' ');
    if let Some(rest) = s.strip_prefix('-') {
        negative = !negative;
        s = rest.to_string();
    } else if let Some(rest) = s.strip_prefix('+') {
        s = rest.to_string();
    }
    let (whole, frac) = match s.split_once('.') {
        Some((w, f)) => (w, f),
        None => (s.as_str(), ""),
    };
    let digits = |t: &str| t.chars().all(|c| c.is_ascii_digit());
    if (whole.is_empty() && frac.is_empty()) || !digits(whole) || !digits(frac) || frac.len() > 2 {
        return invalid(format!("not a money amount: {input:?}"));
    }
    let whole_val: i64 = if whole.is_empty() { 0 } else {
        whole.parse().map_err(|_| crate::CoreError::Invalid(format!("amount too large: {input:?}")))?
    };
    let frac_val: i64 = match frac.len() {
        0 => 0,
        1 => frac.parse::<i64>().unwrap() * 10,
        _ => frac.parse::<i64>().unwrap(),
    };
    let cents = whole_val
        .checked_mul(100)
        .and_then(|v| v.checked_add(frac_val))
        .ok_or_else(|| crate::CoreError::Invalid(format!("amount too large: {input:?}")))?;
    Ok(if negative { -cents } else { cents })
}

/// Parses a number with any count of decimals, as millionths. Digits beyond the sixth are dropped.
pub fn parse_millionths(input: &str) -> CoreResult<i128> {
    let text: String = input.trim().chars().filter(|c| *c != ',').collect();
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(&text)),
    };
    let (whole, frac) = digits.split_once('.').unwrap_or((digits, ""));
    let plain = |t: &str| t.chars().all(|c| c.is_ascii_digit());
    if (whole.is_empty() && frac.is_empty()) || !plain(whole) || !plain(frac) || whole.len() > 15 {
        return invalid(format!("not a number: {input:?}"));
    }
    let frac: String = frac.chars().chain(std::iter::repeat('0')).take(6).collect();
    let value = whole.parse::<i128>().unwrap_or(0) * 1_000_000 + frac.parse::<i128>().unwrap_or(0);
    Ok(if negative { -value } else { value })
}

/// Millionths as cents, rounded to the nearest, away from zero at a half.
pub fn cents_of(millionths: i128) -> i64 {
    ((millionths + millionths.signum() * 5_000) / 10_000) as i64
}

pub fn format_cents(cents: i64) -> String {
    let sign = if cents < 0 { "-" } else { "" };
    let abs = cents.unsigned_abs();
    format!("{sign}{}.{:02}", abs / 100, abs % 100)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn parses_bank_formats() {
        assert_eq!(parse_cents("1,234.56"), Ok(123456));
        assert_eq!(parse_cents("-12.5"), Ok(-1250));
        assert_eq!(parse_cents("(12.00)"), Ok(-1200));
        assert_eq!(parse_cents("$5"), Ok(500));
        assert_eq!(parse_cents("-$5.01"), Ok(-501));
        assert_eq!(parse_cents("5.00-"), Ok(-500));
        assert_eq!(parse_cents(".5"), Ok(50));
        assert!(parse_cents("1.234").is_err());
        assert!(parse_cents("abc").is_err());
        assert!(parse_cents("").is_err());
        assert!(parse_cents("1.2.3").is_err());
    }

    proptest! {
        #[test]
        fn format_then_parse_round_trips(cents in -1_000_000_000_000i64..1_000_000_000_000i64) {
            prop_assert_eq!(parse_cents(&format_cents(cents)), Ok(cents));
        }
    }
}
