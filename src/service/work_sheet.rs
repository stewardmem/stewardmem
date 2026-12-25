//! The day sheet's read model and the share's renderer (plan 03): one read
//! that folds a person's day together — the entries, the time total (`null`
//! when nothing was recorded, never `0`), the by-kind counts, and the
//! targets due with their progress — and one pure renderer that produces
//! the redacted copy for someone else.
//!
//! ## The laws this core holds
//!
//! - **The sheet adds no table and no write.** It composes the entries
//!   store's list and the targets store's progress arms — one service
//!   function over the two existing reads (plan 03 §2).
//! - **`totals.minutes` is `null` when no entry that day carries minutes,
//!   never `0`.** A zero claims the person logged no time; `null` says they
//!   did not record it. This distinction is the sheet's whole honesty — the
//!   preregistered falsifier 7 reds on a `0`.
//! - **The renderer is pure and deterministic.** Same sheet, same options,
//!   byte-identical output. No timestamp, no randomness. Plain text, no
//!   HTML, no model output — every line is the person's own entry text or a
//!   count.
//! - **The share's redaction happens HERE, before the handler ever sees the
//!   body.** `redact_unconditional` is the same unconditional pass the
//!   public KB and the otel attributes use; the masking fix this round
//!   landed first is what makes a spaced card safe to share.

use crate::service::work_entries::EntryRow;
use crate::service::work_targets::{Progress, TargetRow};

/// The sheet: one person's day, folded.
#[derive(Debug, Clone)]
pub struct DaySheet {
    pub day: String,
    pub entries: Vec<EntryRow>,
    /// `None` when no entry that day carries minutes — `null` on the wire,
    /// never `0`.
    pub minutes: Option<i64>,
    pub by_kind: Vec<(String, i64)>,
    /// The caller's open targets whose due day is on or after the day.
    pub targets: Vec<(TargetRow, Progress)>,
}

/// Compose the sheet for `day` (already validated and owner-scoped by the
/// handler's calls into the two stores). The entries come from the entries
/// store's list (day-filtered, newest seq first); the targets are the
/// caller's open ones whose due day is on or after `day`, each with its
/// progress computed at read. The targets' window overlaps the day only
/// loosely — a sheet is ONE day; a target is a span. The plan's law: the
/// sheet lists open targets due on or after the day, so a person sees what
/// they aimed at, not what already passed.
pub fn day_sheet(
    entries: Vec<EntryRow>,
    targets: Vec<(TargetRow, Progress)>,
    day: &str,
) -> DaySheet {
    let mut minutes = None;
    let mut by_kind: Vec<(String, i64)> = Vec::new();
    for e in &entries {
        if let Some(m) = e.minutes {
            minutes = Some(minutes.unwrap_or(0) + m);
        }
        if let Some(slot) = by_kind.iter_mut().find(|(k, _)| *k == e.kind) {
            slot.1 += 1;
        } else {
            by_kind.push((e.kind.clone(), 1));
        }
    }
    let targets: Vec<(TargetRow, Progress)> = targets
        .into_iter()
        .filter(|(t, _)| t.state == "open" && t.due_day.as_str() >= day)
        .collect();
    DaySheet {
        day: day.to_owned(),
        entries,
        minutes,
        by_kind,
        targets,
    }
}

impl DaySheet {
    /// The read model's JSON (the handler wraps it in the response).
    pub fn to_json(&self, principal: &Option<crate::auth::Principal>) -> serde_json::Value {
        let entries: Vec<serde_json::Value> = self
            .entries
            .iter()
            .map(|e| {
                json!({
                    "id": e.id,
                    "kind": e.kind,
                    "text": crate::gate::sanitize_read(&e.text, false, principal),
                    "client": crate::gate::sanitize_read(&e.client, false, principal),
                    "ref": crate::gate::sanitize_read(&e.ref_, false, principal),
                    "minutes": e.minutes,
                    "source": e.source,
                })
            })
            .collect();
        let targets: Vec<serde_json::Value> = self
            .targets
            .iter()
            .map(|(t, p)| {
                json!({
                    "id": t.id,
                    "kind": t.kind,
                    "label": crate::gate::sanitize_read(&t.label, false, principal),
                    "due_day": t.due_day,
                    "state": t.state,
                    "progress": {
                        "current": p.current,
                        "target": p.target,
                        "reached": p.reached,
                        "measured_from": p.measured_from,
                    },
                })
            })
            .collect();
        let mut by_kind = serde_json::Map::new();
        for (k, n) in &self.by_kind {
            by_kind.insert(k.clone(), json!(n));
        }
        json!({
            "day": self.day,
            "entries": entries,
            "totals": {
                "entries": self.entries.len() as i64,
                "minutes": self.minutes,
                "by_kind": by_kind,
            },
            "targets": targets,
        })
    }

    /// The human title: "14 December 2026" (the decisions record: a
    /// locale-shaped date for a reader, not `2026-12-14`).
    fn title_day(&self) -> String {
        let b = self.day.as_bytes();
        if b.len() == 10
            && b[4] == b'-'
            && b[7] == b'-'
            && let (Ok(day), Ok(month), Ok(year)) = (
                self.day[8..].parse::<i8>(),
                self.day[5..7].parse::<i8>(),
                self.day[..4].parse::<i16>(),
            )
            && let Ok(d) = jiff::civil::Date::new(year, month, day)
        {
            const MONTHS: [&str; 12] = [
                "January",
                "February",
                "March",
                "April",
                "May",
                "June",
                "July",
                "August",
                "September",
                "October",
                "November",
                "December",
            ];
            format!(
                "{} {} {}",
                d.day(),
                MONTHS[(d.month() - 1) as usize],
                d.year()
            )
        } else {
            self.day.clone()
        }
    }
}

use serde_json::json;

/// The redaction pass — ONE definition, the public-KB seam's. The sheet's
/// every text line passes through this before it leaves the person's
/// screen; the masking fix this round landed first (the grouped card) is
/// what makes a share safe without the person remembering.
pub(crate) fn redact(s: &str) -> String {
    crate::pii_mask::redact_unconditional(&crate::strip_invisible::strip_invisible(s))
}

/// PURE. The markdown shape (plan 03 §3): the title, the totals line, the
/// entries grouped by kind, the targets with their progress. Deterministic:
/// same sheet, same options, byte-identical output. Every text line passes
/// the unconditional redaction — the share never carries a customer's email,
/// phone or card number, whether or not the person remembered one.
pub fn render_markdown(sheet: &DaySheet, include_refs: bool) -> String {
    let mut out = String::new();
    out.push_str(&format!("# Day sheet · {}\n\n", sheet.title_day()));
    let minutes_line = match sheet.minutes {
        Some(m) => {
            let h = m / 60;
            let rem = m % 60;
            if h > 0 {
                format!("{h} h {rem} min recorded")
            } else {
                format!("{rem} min recorded")
            }
        }
        None => "no time recorded".to_owned(),
    };
    out.push_str(&format!(
        "{} entries · {}\n\n",
        sheet.entries.len(),
        minutes_line
    ));
    for (kind, entries_of_kind) in kind_groups(sheet) {
        let label = format!("{}{}", kind[..1].to_ascii_uppercase(), &kind[1..]);
        let plural = if entries_of_kind == 1 {
            singular(kind).to_owned()
        } else {
            label
        };
        out.push_str(&format!("## {plural} ({entries_of_kind})\n"));
        for e in sheet.entries.iter().filter(|e| e.kind == kind) {
            let mut line = format!("- {}", redact(&e.text));
            if !e.client.is_empty() {
                line.push_str(&format!(" · {}", redact(&e.client)));
            }
            if include_refs && !e.ref_.is_empty() {
                line.push_str(&format!(" · {}", redact(&e.ref_)));
            }
            if let Some(m) = e.minutes {
                line.push_str(&format!(" · {m} min"));
            }
            out.push_str(&line);
            out.push('\n');
        }
        out.push('\n');
    }
    if !sheet.targets.is_empty() {
        out.push_str("## Targets\n");
        for (t, p) in &sheet.targets {
            let line = match t.kind.as_str() {
                "count" => format!(
                    "- {} · {} of {} · {}",
                    redact(&t.label),
                    p.current,
                    p.target,
                    if p.reached { "reached" } else { "not reached" }
                ),
                _ => format!(
                    "- {} · {}",
                    redact(&t.label),
                    if p.reached {
                        "done"
                    } else if p.current == 0 {
                        "not checked in"
                    } else {
                        "not done"
                    }
                ),
            };
            out.push_str(&line);
            out.push('\n');
        }
    }
    out
}

/// The kinds in first-seen order, with their counts (deterministic: the
/// order follows the entries' own seq order, never a hash iteration).
fn kind_groups(sheet: &DaySheet) -> Vec<(&str, usize)> {
    let mut groups: Vec<(&str, usize)> = Vec::new();
    for e in &sheet.entries {
        if let Some(slot) = groups.iter_mut().find(|(k, _)| *k == e.kind.as_str()) {
            slot.1 += 1;
        } else {
            groups.push((&e.kind, 1));
        }
    }
    groups
}

/// The singular heading for a one-entry kind group (the sheet's grammar:
/// "Ticket (1)", never "Ticket (1)" under a plural heading).
fn singular(kind: &str) -> &str {
    match kind {
        "ticket" => "Ticket",
        "call" => "Call",
        "chat" => "Chat",
        "email" => "Email",
        "meeting" => "Meeting",
        "admin" => "Admin",
        "task" => "Task",
        _ => "Other",
    }
}

#[cfg(test)]
mod redaction_pins {
    #[test]
    fn a_shared_line_masks_an_address_split_by_an_invisible() {
        assert_eq!(
            super::redact("mail ali\u{200b}ce@corp.com today"),
            "mail [redacted:email] today"
        );
    }
}
