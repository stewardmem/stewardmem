//! The server's retry hint (gjc port 10, 2026-12-08): how long a 429 or
//! 503 response asks the client to wait, from its `Retry-After` header
//! (RFC 9110 §10.2.3: delay-seconds or an HTTP-date) or the
//! `retry-after-ms` header OpenAI-compatible servers send.
//!
//! Ported from gjc's `packages/coding-agent/src/session/agent-session.ts`
//! `#parseRetryAfterMsFromError` (`:31793-31840`, MIT, Yeachan-Heo and
//! Gajae Code Contributors): `retry-after-ms` first, then `Retry-After`
//! as seconds or as a date.
//!
//! Fixed relative to gjc:
//! - gjc captures the value with `([^\s,;]+)` (`:31800`), which stops at
//!   the first space or comma, so `Retry-After: Sun, 06 Nov 1994 08:49:37
//!   GMT` became `Sun` and a date hint was never honored. Here the whole
//!   header value is parsed, in all three forms RFC 9110 §5.6.7 says a
//!   recipient must accept (IMF-fixdate, RFC 850, asctime).
//! - gjc scrapes the hint out of the error message's prose. Here it comes
//!   from the response's headers, so text in an error body cannot set it.
//!
//! Not ported: gjc's `x-ratelimit-reset` fallbacks (`:31818-31838`). Those
//! headers mean the window reset, not a wait, and differ by provider
//! (seconds, epoch seconds, or a duration string like `6m0s`).

use std::time::Duration;

/// The hint from a response's headers, given the current Unix time.
/// `retry-after-ms` wins when both are present and well-formed, as in
/// gjc. A date in the past is a zero wait; a malformed value is no hint.
pub fn retry_after_hint(
    retry_after: Option<&str>,
    retry_after_ms: Option<&str>,
    now_unix_secs: u64,
) -> Option<Duration> {
    if let Some(ms) = retry_after_ms.and_then(|v| digits(v.trim())) {
        return Some(Duration::from_millis(ms));
    }
    let value = retry_after?.trim();
    if let Some(secs) = digits(value) {
        return Some(Duration::from_secs(secs));
    }
    let at = http_date(value)?;
    Some(Duration::from_secs(at.saturating_sub(now_unix_secs)))
}

/// A non-negative decimal integer (RFC 9110 delay-seconds is `1*DIGIT`),
/// saturating rather than failing on a huge value.
fn digits(s: &str) -> Option<u64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(s.bytes().fold(0u64, |n, b| {
        n.saturating_mul(10).saturating_add(u64::from(b - b'0'))
    }))
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// An HTTP-date as Unix seconds, in any of RFC 9110's three forms:
/// `Sun, 06 Nov 1994 08:49:37 GMT`, `Sunday, 06-Nov-94 08:49:37 GMT`,
/// `Sun Nov  6 08:49:37 1994`. The weekday is not checked (RFC 9110 lets
/// a recipient ignore it).
pub fn http_date(value: &str) -> Option<u64> {
    let parts: Vec<&str> = value.split([' ', ',']).filter(|p| !p.is_empty()).collect();
    let (day, month, year, time) = match parts.as_slice() {
        // IMF-fixdate: wkday, DD Mon YYYY hh:mm:ss GMT
        [_, d, m, y, t, "GMT"] => (*d, *m, digits(y)?, *t),
        // RFC 850: weekday, DD-Mon-YY hh:mm:ss GMT
        [_, dmy, t, "GMT"] => {
            let mut it = dmy.split('-');
            let (d, m, yy) = (it.next()?, it.next()?, it.next()?);
            if it.next().is_some() || yy.len() != 2 {
                return None;
            }
            // RFC 9110 §5.6.7: a two-digit year more than 50 years in the
            // future means the most recent past year with those digits.
            // For any year this code will run in, that is 20YY below 2070
            // and 19YY otherwise.
            let yy = digits(yy)?;
            (d, m, if yy < 70 { 2000 + yy } else { 1900 + yy }, *t)
        }
        // asctime: wkday Mon D hh:mm:ss YYYY
        [_, m, d, t, y] => (*d, *m, digits(y)?, *t),
        _ => return None,
    };
    let day = digits(day)?;
    let month = MONTHS.iter().position(|m| *m == month)? as u64 + 1;
    let mut hms = time.split(':');
    let (h, mi, s) = (
        digits(hms.next()?)?,
        digits(hms.next()?)?,
        digits(hms.next()?)?,
    );
    if hms.next().is_some() || !(1..=31).contains(&day) || h > 23 || mi > 59 || s > 60 {
        return None;
    }
    if !(1970..=9999).contains(&year) {
        return None;
    }
    let days = days_from_civil(year, month, day);
    Some(days * 86_400 + h * 3_600 + mi * 60 + s)
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard
/// Hinnant's `days_from_civil`), for years from 1970.
fn days_from_civil(year: u64, month: u64, day: u64) -> u64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y / 400;
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 1994-11-06 08:49:37 UTC, RFC 9110's own example.
    const EXAMPLE: u64 = 784_111_777;

    /// RFC 9110 §5.6.7: the three forms name the same instant.
    #[test]
    fn the_three_http_date_forms_parse() {
        assert_eq!(http_date("Sun, 06 Nov 1994 08:49:37 GMT"), Some(EXAMPLE));
        assert_eq!(http_date("Sunday, 06-Nov-94 08:49:37 GMT"), Some(EXAMPLE));
        assert_eq!(http_date("Sun Nov  6 08:49:37 1994"), Some(EXAMPLE));
        assert_eq!(http_date("Thu, 01 Jan 1970 00:00:00 GMT"), Some(0));
        assert_eq!(
            http_date("Tue, 29 Feb 2028 00:00:00 GMT"),
            Some(1_835_395_200)
        );
        for bad in [
            "",
            "Sun",
            "Sun, 06 Nov 1994 08:49:37 UTC",
            "Sun, 06 Foo 1994 08:49:37 GMT",
            "Sun, 32 Nov 1994 08:49:37 GMT",
            "Sun, 06 Nov 1994 24:00:00 GMT",
            "Sun, 06 Nov 1994 08:49 GMT",
        ] {
            assert_eq!(http_date(bad), None, "{bad}");
        }
    }

    /// gjc: `retry-after-ms` first, then seconds.
    #[test]
    fn ported_gjc_ms_then_seconds() {
        assert_eq!(
            retry_after_hint(Some("9"), Some("1500"), 0),
            Some(Duration::from_millis(1500))
        );
        assert_eq!(
            retry_after_hint(Some(" 7 "), None, 0),
            Some(Duration::from_secs(7))
        );
        assert_eq!(retry_after_hint(Some("0"), None, 0), Some(Duration::ZERO));
        // A malformed ms value falls back to Retry-After.
        assert_eq!(
            retry_after_hint(Some("3"), Some("x"), 0),
            Some(Duration::from_secs(3))
        );
        assert_eq!(retry_after_hint(None, None, 0), None);
        assert_eq!(retry_after_hint(Some("-1"), None, 0), None);
        assert_eq!(retry_after_hint(Some("1.5"), None, 0), None);
    }

    /// FIX vs gjc `:31800`: an HTTP-date hint is honored, and a past date
    /// is no wait.
    #[test]
    fn pinned_fix_a_date_hint_is_honored() {
        let v = Some("Sun, 06 Nov 1994 08:49:37 GMT");
        assert_eq!(
            retry_after_hint(v, None, EXAMPLE - 12),
            Some(Duration::from_secs(12))
        );
        assert_eq!(
            retry_after_hint(v, None, EXAMPLE + 99),
            Some(Duration::ZERO)
        );
    }

    #[test]
    fn a_huge_value_saturates() {
        assert_eq!(
            retry_after_hint(Some("99999999999999999999999"), None, 0),
            Some(Duration::from_secs(u64::MAX))
        );
    }
}
