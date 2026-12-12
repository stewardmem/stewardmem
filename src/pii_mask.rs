//! The deterministic PII masking primitives, shared by the read gate
//! (`gate::redact_content`), the write screen (`gate::screen_source_prompt`),
//! and the Beacon public-KB seam (`kb::sanitize_public`) — ONE definition of
//! email/phone/card masking for every path that must never emit raw PII.

/// Mask every email-shaped run with the `[redacted:email]` placeholder.
pub fn mask_email(out: &mut String) {
    let mut result = String::with_capacity(out.len());
    let mut rest = out.as_str();
    while let Some(idx) = rest.find('@') {
        // Walk back over the local part (contiguous email chars).
        let head = &rest[..idx];
        let local = head
            .rsplit(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+')))
            .next()
            .unwrap_or("");
        let local_len = local.len();
        let prefix = &head[..head.len() - local_len];
        result.push_str(prefix);
        result.push_str("[redacted:email]");
        rest = &rest[idx..];
        // Skip to the end of the domain (next whitespace or end).
        if let Some(sp) = rest.find(char::is_whitespace) {
            rest = &rest[sp..];
        } else {
            rest = "";
        }
    }
    result.push_str(rest);
    *out = result;
}

/// Mask runs of 10-15 digits (optionally separated by ` -().+`) with the
/// placeholder, so phone numbers (and card-number runs that share the shape
/// but aren't Luhn) never leak to non-admin readers.
pub fn mask_phone(out: &mut String) {
    let mut result = String::with_capacity(out.len());
    let bytes = out.as_bytes();
    let mut i = 0;
    let mut in_run = false;
    let mut run_start = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_digit() || matches!(b, b' ' | b'-' | b'(' | b')' | b'+' | b'.') {
            if !in_run {
                in_run = true;
                run_start = i;
            }
            i += 1;
        } else {
            if in_run {
                let run = &out[run_start..i];
                if (10..=15).contains(&count_digits(run)) {
                    result.push_str("[redacted:phone]");
                } else {
                    result.push_str(run);
                }
                in_run = false;
            }
            // `i` is always on a char boundary here (runs are ASCII and we
            // consume full chars below), so slice the whole char — a byte-wise
            // `out[i..i+1]` panics on multi-byte input (e.g. '—').
            let ch = out[i..]
                .chars()
                .next()
                .expect("i < out.len() on run boundary");
            result.push(ch);
            i += ch.len_utf8();
        }
    }
    if in_run {
        let run = &out[run_start..];
        if (10..=15).contains(&count_digits(run)) {
            result.push_str("[redacted:phone]");
        } else {
            result.push_str(run);
        }
    }
    *out = result;
}

fn count_digits(s: &str) -> usize {
    s.bytes().filter(|b| b.is_ascii_digit()).count()
}

/// Luhn checksum (ISO/IEC 7812). Standard double-every-second-digit-from-right
/// with the doubled>9 → -9 adjustment.
pub fn luhn_ok(digits: &[u8]) -> bool {
    if digits.len() < 2 {
        return false;
    }
    let mut sum = 0u32;
    let mut double = false;
    for &d in digits.iter().rev() {
        if !d.is_ascii_digit() {
            return false;
        }
        let mut v = (d - b'0') as u32;
        if double {
            v *= 2;
            if v > 9 {
                v -= 9;
            }
        }
        sum += v;
        double = !double;
    }
    sum.is_multiple_of(10)
}

/// Mask Luhn-valid 13–19 digit runs (Visa/Mastercard/Amex/Discover) —
/// contiguous OR the printed grouped forms (`4111 1111 1111 1111`,
/// `4111-1111-1111-1111`, `4111.1111.1111.1111`). The scanner is THE crate's
/// one card scanner (`gate::card_candidate_runs`): this masker and the
/// deny-list detector below ask it "where?" and "any?" — a detector and a
/// masker that disagree are a leak in whichever direction they differ. This
/// used to walk contiguous digit runs only, so every grouped form passed
/// through the public-KB seam (`kb::sanitize_public`) and the
/// span-attribute seam (`otel::sanitize_span_attribute`) unmasked — the DS
/// day-1 audit finding (P1).
pub fn mask_card(out: &mut String) {
    let ranges_to_mask = crate::gate::card_candidate_runs(out);
    // Rebuild left-to-right, splicing the placeholder in for each card run.
    let mut final_out = String::with_capacity(out.len());
    let mut cursor = 0usize;
    for (start, end) in &ranges_to_mask {
        final_out.push_str(&out[cursor..*start]);
        final_out.push_str("[redacted:card]");
        cursor = *end;
    }
    final_out.push_str(&out[cursor..]);
    *out = final_out;
}

/// Unconditional masking: all three passes, no principal argument. This is
/// the public-artifact posture — there is no reader who may see raw PII.
pub fn redact_unconditional(s: &str) -> String {
    // Order matters: mask_email first so phone/card masking doesn't mangle
    // the domain we just consumed; mask_phone before mask_card because the
    // 10–15 range never overlaps a real 16–19 card, so the two passes are
    // independent.
    let mut out = s.to_string();
    mask_email(&mut out);
    mask_phone(&mut out);
    mask_card(&mut out);
    out
}

/// The deny-list detectors (C3, plan 28 §3.3): the finance profile REFUSES
/// these classes at ingest instead of masking them. Same walk as the maskers
/// — one definition of the classes — but a boolean verdict, and the refuse
/// arm runs BEFORE any masking (masked content can never match, and a
/// refusal must name the class it refused).
///
/// A Luhn-valid 13–19 digit card run in ANY printed form — contiguous, or
/// grouped with single separators (`4111 1111 1111 1111`,
/// `4111-1111-1111-1111`): the exact class `mask_card` masks and the finance
/// profile's `pan` arm (`service::ingest`) refuses. ONE scanner with the
/// masker (`crate::gate::card_candidate_runs`, separator-folding + windowed
/// Luhn), so the refusal and the mask can never disagree about what a card
/// is. This used to read contiguous digit runs only, so the printed form
/// reached the deny-list and passed — the DS day-1 audit finding (P1). The
/// false-positive arm is the pin: a digit string that fails Luhn (an order
/// number, a phone run) is NOT this class and passes.
pub fn has_luhn_valid_card(s: &str) -> bool {
    !crate::gate::card_candidate_runs(s).is_empty()
}

/// IBAN-shaped (ISO 13616): after folding single separating spaces, 2
/// uppercase letters + 2 check digits + 9–28 more alphanumeric — 15..=34
/// chars total — standing alone (not inside a longer alnum run). Shape only,
/// by the plan's law ("IBAN-SHAPED"): mod-97 validation would refuse
/// mistyped-but-sensitive data the profile exists to keep out.
pub fn has_iban_shape(s: &str) -> bool {
    let chars: Vec<char> = s.chars().collect();
    let n = chars.len();
    let mut i = 0;
    while i < n {
        if chars[i].is_ascii_uppercase()
            && i + 1 < n
            && chars[i + 1].is_ascii_uppercase()
            && i + 2 < n
            && chars[i + 2].is_ascii_digit()
            && i + 3 < n
            && chars[i + 3].is_ascii_digit()
        {
            // Fold the candidate: letters/digits, single spaces between groups.
            let mut j = i;
            let mut folded = String::new();
            let mut prev_space = false;
            while j < n {
                let c = chars[j];
                if c.is_ascii_alphanumeric() {
                    folded.push(c);
                    prev_space = false;
                } else if c == ' ' && !prev_space && !folded.is_empty() {
                    prev_space = true;
                } else {
                    break;
                }
                j += 1;
            }
            let total = folded.chars().count();
            if (15..=34).contains(&total)
                && folded[2..4].chars().all(|c| c.is_ascii_digit())
                && folded[4..].chars().all(|c| c.is_ascii_alphanumeric())
                && // not inside a longer alnum run
                (i == 0 || !chars[i - 1].is_ascii_alphanumeric())
                && (j >= n || !chars[j].is_ascii_alphanumeric())
            {
                return true;
            }
            i = j.max(i + 1);
        } else {
            i += 1;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redact_unconditional_masks_all_classes() {
        let out = redact_unconditional("mail a@b.com call 5551234567 pay 4111111111111111");
        assert!(out.contains("[redacted:email]"));
        assert!(out.contains("[redacted:phone]"));
        assert!(out.contains("[redacted:card]"));
        assert!(!out.contains("a@b.com"));
    }

    #[test]
    fn luhn_rejects_bad_checksum() {
        assert!(luhn_ok(b"4111111111111111"));
        assert!(!luhn_ok(b"4111111111111112"));
    }

    /// The DS day-1 audit gap (P1): the masker walked CONTIGUOUS digit runs,
    /// so every printed form of a card — the form people actually paste —
    /// emitted verbatim through `redact_unconditional` (the public-KB seam
    /// and the span-attribute seam), and the finance profile's pan arm
    /// refused only the contiguous form. Pins first; both were watched red
    /// before the scanner folded separators.
    #[test]
    fn a_spaced_card_is_masked() {
        for card in [
            "pay 4111 1111 1111 1111 today",
            "pay 4111-1111-1111-1111 today",
            "pay 4111.1111.1111.1111 today",
        ] {
            let out = redact_unconditional(card);
            assert!(
                out.contains("[redacted:card]"),
                "grouped card masked: {card} -> {out:?}"
            );
            assert!(!out.contains("4111"), "no card group survives: {out:?}");
        }
        // A card followed by an unrelated tail: the card masks, the tail is
        // not the card's to take.
        let out = redact_unconditional("card 4111 1111 1111 1111 ref 1234");
        assert!(out.contains("[redacted:card]"), "card masked: {out:?}");
        assert!(out.contains("ref 1234"), "the tail survives: {out:?}");
    }

    #[test]
    fn a_spaced_card_is_refused_by_the_finance_list() {
        assert!(
            has_luhn_valid_card("invoice 4111 1111 1111 1111"),
            "the printed form is the PAN class too"
        );
        assert!(has_luhn_valid_card("invoice 4111-1111-1111-1111"));
        // The false-positive arm holds: a Luhn-failing grouped run is not a
        // PAN, and a short grouped run is not one either.
        assert!(!has_luhn_valid_card("order 4111 1111 1111 1112"));
        assert!(!has_luhn_valid_card("see 12 34 56 ref"));
    }

    #[test]
    fn deny_list_pan_matches_only_luhn_valid_runs() {
        assert!(has_luhn_valid_card("pay 4111111111111111 today"));
        assert!(
            !has_luhn_valid_card("order 4111111111111112"),
            "the false-positive arm: a Luhn-failing digit string is not a PAN"
        );
        assert!(!has_luhn_valid_card("short 41111"));
        assert!(!has_luhn_valid_card("no digits at all"));
    }

    #[test]
    fn deny_list_iban_matches_iso_shape_standing_alone() {
        assert!(has_iban_shape("wire to DE89370400440532013000"));
        assert!(has_iban_shape("GB82WEST12345698765432 ok"));
        assert!(
            has_iban_shape("DE89 3704 0044 0532 0130 00"),
            "single-space group folding is the printed form"
        );
        assert!(
            !has_iban_shape("see AB1234567890123456789012345678901234567890"),
            "a 40-char run is not an IBAN — the shape has a ceiling"
        );
        assert!(
            !has_iban_shape("code ab12"),
            "lowercase is not the IBAN shape"
        );
        assert!(
            !has_iban_shape("inside WORDDE89370400440532013000TAIL"),
            "an IBAN inside a longer alnum run is not standing alone"
        );
    }
}
