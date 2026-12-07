# Principal kill-switch

Revocation is identity-wide and immediate. One call names a principal;
from that moment its cards fail verification, its dispatches are refused,
and its active delegated workflow runs are cancelled. Re-provisioning the same name does
not resurrect it.

## HTTP

- `POST /ops/agents/revoke` (Admin on global) takes `principal` (max 256
  chars) and `reason` (max 500). Returns the principal, the revocation,
  and how many runs were drained.
- `GET /ops/agents/revocations` (Read on global) returns the registry,
  newest first, in one fixed query capped at 500 rows (no paging
  parameters — a larger registry needs the audit chain).

## What actually happens

The revoke upserts one registry row (latest wins), writes a hash-chained
audit row, and cancels the principal's active runs through the normal
compare-and-swap path, each cancellation carrying a `delegation/revoked`
lineage event. All three land in the caller's transaction or none do.
Card verification checks the registry before signature work, so revoked
cards fail fast and probe-blind; delegation dispatch and result handling
re-check at decision time. If the drain hits its page cap, a
`drain_incomplete` audit row names the remainder instead of pretending
the drain finished.

Bearer tokens for a revoked subject get `401 identity_revoked` on every
route, including the public refresh path. Console actors mapped to a
revoked principal are refused before capability checks.

## Limits

This revokes brain-server principals, not JWTs at the identity provider
(a separate layer with its own revocation list). The registry is one row
per principal; per-agent attribution inside a shared identity is not
modeled.

What the drain does not reach: it cancels active `workflow_runs` that this
principal delegated (the `delegations` rows it owns). It does not stop a
coding run that is already streaming (`POST /chat/coding/runs`), a GDL case
already running, or a gjc child. Those end at their own caps (one hour for a
coding run, 900 s for a GDL case), on a client disconnect, or on cancel. The
revoked principal is refused at its next request, and a coding run's change
set still needs a person's approval before anything is written.
