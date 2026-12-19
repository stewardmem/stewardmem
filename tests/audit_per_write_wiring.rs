//! Audit-per-write wiring pins: a durable write carries its evidence row in
//! the SAME transaction, or a crash between the two leaves the write on disk
//! with no chain row while `verify_chain` stays green.
//!
//! The instrument is source order over the comment-stripped handler body: the
//! evidence `audit::record(` call's byte offset must precede its enclosing
//! `commit()`, and the call must ride the transaction, never a second
//! connection. The crash window is invisible in the happy path, so the offset
//! arm is the placement instrument; the behavioural arms beside the handler
//! are its anti-vacuity. The source is comment-stripped first, so a comment
//! that merely names the law cannot satisfy a pin.

mod common;

use common::code_only;

/// Slice one handler's body out of the comment-stripped source: from the
/// `needle` (the fn's signature prefix) to the next item (`until`). Panics
/// name the missing anchor — a renamed handler must fail loudly here, never
/// pass vacuously.
fn item_source(src: &str, needle: &str, until: &str) -> String {
    let start = src
        .find(needle)
        .unwrap_or_else(|| panic!("source anchor {needle:?} not found — was the item renamed?"));
    let end = src[start..]
        .find(until)
        .map(|o| start + o)
        .unwrap_or_else(|| panic!("end anchor {until:?} not found — slice boundary drifted"));
    src[start..end].to_string()
}

// ── The verified channel-webhook accept rides the landing tx ────────────────

/// Wiring arm: inside `receive_channel`, the accept's `audit::record(` call
/// must sit inside the landing closure, BEFORE `tx.commit()` — the post-commit
/// form was the crash window (a landed message with no chain row).
#[test]
fn channel_webhook_accept_rides_the_landing_tx() {
    let src = code_only(include_str!("../src/handlers/channel_webhook.rs"));
    let body = item_source(&src, "pub async fn receive_channel", "fn short_digest");
    assert_eq!(
        body.matches("audit::record(").count(),
        1,
        "exactly one accept-evidence call in receive_channel"
    );
    let record = body.find("audit::record(").unwrap();
    let commit = body
        .find("tx.commit()")
        .expect("the landing tx commit exists");
    assert!(
        record < commit,
        "the accept evidence must be recorded BEFORE the landing tx commits"
    );
    let between = &body[record..commit];
    assert!(
        between.contains("tx.tx()"),
        "the accept evidence rides the landing tx, not a second connection"
    );
}
