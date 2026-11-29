//! The vendored pi-natives modules (RP4): edit_fuzzy, hashline, linediff —
//! MIT, provenance headers name upstream and the sync commit; napi
//! bindings stripped, tests carried. One recorded vendored change (the
//! env-read to a const) in edit_fuzzy, justified by the crate's port law.

pub(crate) mod edit_fuzzy;
pub(crate) mod hashline;
// VENDORED-THEN-REMOVED (recorded, RP4): `linediff` was vendored per the
// stage plan, but its role — line-level diffing — is the `similar` named
// act's, and nothing consumes it. Two diff engines in one crate is the
// duplication the no-churn map exists to prevent; the no-dead-code law
// (RP-11) forbids keeping it parked. If a stage needs a SECOND diff
// engine, that stage argues the named act first.
