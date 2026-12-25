//! The deterministic PII masking primitives, shared by the read gate
//! (`gate::redact_content`), the write screen (`gate::screen_source_prompt`),
//! and the Beacon public-KB seam (`kb::sanitize_public`) — ONE definition of
//! email/phone/card masking for every path that must never emit raw PII.

/// Every sign that reads as "at", and every one that reads as the dot of a
/// domain.
const AT: [char; 3] = ['@', '\u{ff20}', '\u{fe6b}'];
const DOT: [char; 4] = ['.', '\u{ff0e}', '\u{3002}', '\u{ff61}'];

/// The address characters that end at the end of `head`. The detector and the
/// masker both ask here, because a character only one of them knows is a name
/// left standing in front of the placeholder.
fn local_part(head: &str) -> &str {
    head.rsplit(|c| !is_local_char(c))
        .next()
        .unwrap_or("")
        .trim_start_matches('\'')
}

/// Past ASCII a local part may hold any character (RFC 6531), and a combining
/// mark belongs to its letter: "is it alphanumeric" cuts Thai, Hindi and a
/// decomposed accent in half. So this names what is NOT part of an address,
/// the space and punctuation around it. A mark this misses is masked along
/// with the address, which costs a comma.
///
/// Ceiling: a quoted local part (`"john doe"@corp.com`) and the rest of the
/// RFC 5322 atext signs.
fn is_local_char(c: char) -> bool {
    if c.is_ascii() {
        return c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+' | '\'');
    }
    let around = matches!(c,
        '\u{a1}'..='\u{bf}' | '\u{d7}' | '\u{f7}'
        | '\u{2000}'..='\u{2bff}' | '\u{2e00}'..='\u{2e7f}' | '\u{3000}'..='\u{303f}'
        | '\u{fe10}'..='\u{fe6f}' | '\u{ff00}'..='\u{ffef}' | '\u{1f000}'..='\u{1faff}');
    c.is_alphanumeric() || !(around || c.is_whitespace() || c.is_control())
}

/// An `@` with an address in front of it and a dotted domain behind it.
pub(crate) fn has_email(text: &str) -> bool {
    // The next dot and the next space only move forward, so a text of `@`
    // is read once and not once per sign.
    let mut dots = text.match_indices(DOT).peekable();
    let mut spaces = text.match_indices(char::is_whitespace).peekable();
    text.match_indices(AT).any(|(i, at)| {
        let domain = i + at.len();
        while dots.next_if(|(d, _)| *d < domain).is_some() {}
        while spaces.next_if(|(s, _)| *s < domain).is_some() {}
        let space = spaces.peek().map_or(text.len(), |(s, _)| *s);
        let dotted = dots
            .peek()
            .is_some_and(|(d, dot)| *d > domain && *d < space && d + dot.len() < text.len());
        dotted && !local_part(&text[..i]).is_empty()
    })
}

/// Mask every email-shaped run with the `[redacted:email]` placeholder.
pub fn mask_email(out: &mut String) {
    let mut result = String::with_capacity(out.len());
    let mut rest = out.as_str();
    while let Some(idx) = rest.find(AT) {
        let head = &rest[..idx];
        result.push_str(&head[..head.len() - local_part(head).len()]);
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

/// A text as the number scanners read it: one byte per character, so that a
/// no-break space is a space, a typographic hyphen a hyphen and a full-width
/// digit its digit. A position in `bytes` goes back through [`Self::origin`].
pub(crate) struct Folded<'a> {
    pub(crate) bytes: std::borrow::Cow<'a, [u8]>,
    starts: Vec<usize>,
}

impl<'a> Folded<'a> {
    pub(crate) fn new(text: &'a str) -> Self {
        if text.is_ascii() {
            return Self {
                bytes: text.as_bytes().into(),
                starts: Vec::new(),
            };
        }
        let mut starts: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
        starts.push(text.len());
        Self {
            bytes: text.chars().map(fold).collect::<Vec<u8>>().into(),
            starts,
        }
    }

    pub(crate) fn origin(&self, i: usize) -> usize {
        self.starts.get(i).copied().unwrap_or(i)
    }
}

fn fold(c: char) -> u8 {
    /// The zeros of the decimal digits people type: Arabic, Persian,
    /// Devanagari, Bengali, Thai and full-width.
    const ZEROS: [u32; 6] = [0x660, 0x6f0, 0x966, 0x9e6, 0xe50, 0xff10];
    match c {
        _ if c.is_ascii() => c as u8,
        '\u{2010}'..='\u{2015}' | '\u{2212}' | '\u{fe58}' | '\u{fe63}' | '\u{ff0d}' => b'-',
        '\u{ff0e}' => b'.',
        '\u{ff08}' => b'(',
        '\u{ff09}' => b')',
        '\u{ff0b}' => b'+',
        '\u{85}' | '\u{2028}' | '\u{2029}' => b'\n',
        _ if c.is_whitespace() => b' ',
        _ => ZEROS
            .iter()
            .filter_map(|zero| (c as u32).checked_sub(*zero))
            .find(|digit| *digit < 10)
            .map_or(b'x', |digit| b'0' + digit as u8),
    }
}

/// Digits with nothing but ` -().+` between them.
struct NumberRun {
    span: (usize, usize),
    digits: usize,
    longest_group: usize,
}

impl NumberRun {
    fn is_phone(&self) -> bool {
        (10..=15).contains(&self.digits)
    }

    /// Too long for one phone number and in pieces no longer than one: two
    /// numbers side by side, or one next to a date. Where the first ends is
    /// not written down, so the run is masked whole.
    fn holds_phones(&self) -> bool {
        self.digits > 15 && self.longest_group <= 15
    }
}

fn number_runs(text: &str) -> Vec<NumberRun> {
    let folded = Folded::new(text);
    let bytes = &folded.bytes;
    let mut runs = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let start = i;
        while i < bytes.len() && (bytes[i].is_ascii_digit() || b" -().+".contains(&bytes[i])) {
            i += 1;
        }
        if i == start {
            i += 1;
            continue;
        }
        let groups = bytes[start..i].split(|b| !b.is_ascii_digit());
        runs.push(NumberRun {
            span: (folded.origin(start), folded.origin(i)),
            digits: groups.clone().map(<[u8]>::len).sum(),
            longest_group: groups.map(<[u8]>::len).max().unwrap_or(0),
        });
    }
    runs
}

/// A phone number, alone or next to other numbers. A card is not a phone, so
/// the long runs are judged with the cards already out.
pub(crate) fn has_phone(text: &str) -> bool {
    if number_runs(text).iter().any(NumberRun::is_phone) {
        return true;
    }
    let mut cardless = text.to_string();
    mask_card(&mut cardless);
    number_runs(&cardless).iter().any(NumberRun::holds_phones)
}

fn splice(out: &mut String, spans: impl IntoIterator<Item = (usize, usize)>, label: &str) {
    let mut masked = String::with_capacity(out.len());
    let mut from = 0;
    for (start, end) in spans {
        masked.push_str(&out[from..start]);
        masked.push_str(label);
        from = end;
    }
    masked.push_str(&out[from..]);
    *out = masked;
}

fn mask_runs(out: &mut String, which: fn(&NumberRun) -> bool) {
    let runs = number_runs(out);
    let spans = runs.iter().filter(|run| which(run)).map(|run| run.span);
    splice(out, spans, "[redacted:phone]");
}

/// Luhn checksum (ISO/IEC 7812). Standard double-every-second-digit-from-right
/// with the doubled>9 → -9 adjustment.
pub(crate) fn luhn_ok(digits: &[u8]) -> bool {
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
    let cards = crate::gate::card_candidate_runs(out);
    splice(out, cards, "[redacted:card]");
}

/// Unconditional masking: all three passes, no principal argument. This is
/// the public-artifact posture — there is no reader who may see raw PII.
pub fn redact_unconditional(s: &str) -> String {
    // Order matters: emails first so the number passes do not mangle a domain
    // that is already consumed; single phones before cards because 10-15
    // digits never cover a 16-19 digit card; long runs last, when every card
    // in them has its own label.
    let mut out = s.to_string();
    mask_email(&mut out);
    mask_runs(&mut out, NumberRun::is_phone);
    mask_card(&mut out);
    mask_runs(&mut out, NumberRun::holds_phones);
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

    #[test]
    fn a_non_ascii_local_part_is_masked() {
        for local in [
            "josé",
            "用户",
            "миша",
            "jo.sé",
            "ＪＯＳＥ",
            "jose\u{301}",
            "ju\u{308}rgen",
            "พี่",
            "ก้อง",
            "हिन्दी",
            "o'brien",
        ] {
            let out = redact_unconditional(&format!("contact {local}@corp.com end"));
            assert_eq!(out, "contact [redacted:email] end", "{local} leaked");
        }
    }

    /// The text around an address is not part of it.
    #[test]
    fn a_mask_stops_at_the_punctuation_before_the_address() {
        for (text, masked) in [
            ("“bob@corp.com", "“[redacted:email]"),
            ("（bob@corp.com", "（[redacted:email]"),
            ("—bob@corp.com", "—[redacted:email]"),
            ("、bob@corp.com", "、[redacted:email]"),
            ("mail:bob@corp.com", "mail:[redacted:email]"),
        ] {
            assert_eq!(redact_unconditional(text), masked);
        }
    }

    /// Numbers as word processors, phones and web pages print them: no-break
    /// and thin spaces, typographic hyphens, full-width digits.
    #[test]
    fn a_number_in_typographic_form_is_masked() {
        for sep in ["\u{a0}", "\u{202f}", "\u{2009}", "\u{2011}", "–"] {
            let card = ["4111"; 1]
                .into_iter()
                .chain(["1111"; 3])
                .collect::<Vec<_>>()
                .join(sep);
            assert_eq!(
                redact_unconditional(&format!("card: {card}, end")),
                "card: [redacted:card], end",
                "{sep:?}"
            );
            let phone = ["+49", "30", "1234", "5678"].join(sep);
            assert_eq!(
                redact_unconditional(&format!("tel:{phone}, end")),
                "tel:[redacted:phone], end",
                "{sep:?}"
            );
        }
        assert_eq!(
            redact_unconditional("card: ４１１１１１１１１１１１１１１１, end"),
            "card: [redacted:card], end"
        );
        assert_eq!(
            redact_unconditional("tel:０３０１２３４５６７８, end"),
            "tel:[redacted:phone], end"
        );
    }

    /// Two numbers with only a space between them are one run of digits, and
    /// longer than any phone. It says so without telling a card or an id.
    #[test]
    fn a_phone_next_to_another_number_is_masked() {
        for text in [
            "tel:+49 30 12345678 0171 2345678",
            "tel:5551234567 2026-12-24",
            "tel:+1 555 123 4567 +1 555 987 6543",
        ] {
            assert!(has_phone(text), "not flagged: {text}");
            assert_eq!(redact_unconditional(text), "tel:[redacted:phone]", "{text}");
        }
        assert_eq!(
            redact_unconditional("card:4111 1111 1111 1111"),
            "card:[redacted:card]"
        );
        assert!(!has_phone("card:4111 1111 1111 1111"));
        for id in ["id:12345678901234567890", "sha:4111111111111112"] {
            assert_eq!(redact_unconditional(id), id);
        }
    }
}
