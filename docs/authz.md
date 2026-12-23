# Authorization: the RBAC evaluation middleware

**Status:** shipped. **Scope:** route-level evaluation against the frozen role
vocabulary. **Not in scope, and stated up front:** per-record ACLs, SCIM, SAML,
group hierarchies, and **row-level tenant isolation** — `tenant_id` is
audit-scoping and DSAR partitioning, and no row-level isolation exists anywhere
in this server. Do not read the word "tenant" in this document as isolation.

## What runs, and where in the chain

```
security_headers → rate_limit → jwt_auth → opaque_auth → **rbac** → CatchPanic → Timeout → handler
```

`.layer()` applies **bottom-to-top**: a *later* source line runs *earlier* at
request time — so `TimeoutLayer` (the earlier line in `router/mod.rs`) runs
*inside* `CatchPanicLayer`, and a handler timeout surfaces as a caught panic
boundary response, not an opaque connection drop. The RBAC layer is therefore
registered after the CatchPanic line in `router/mod.rs` so that it runs *after*
authentication. Getting this wrong is silent — a layer above the auth layers
never sees a `Principal` and decides on every request without one — so the
ordering is pinned **by line number**, not by a comment
(`r47_the_rbac_layer_sits_between_auth_and_the_handler_layers`).

It is applied with **`route_layer`**, not `layer`. A bare `.layer()` also wraps
unmatched paths, which would turn this repo's probe-blind 404s into 403s across
the whole surface.

## The decision

`src/authz/policy.rs` is a pure function. No database, no clock, no transport
type, no `unsafe`. The whole policy surface is a `const` table that only a code
change can move — there is no expression language and no operator-editable rule.

```rust
pub enum Verdict { Allow, Defer(DeferReason), Deny(DenyReason) }
```

Three arms, not two. Collapsing "not this layer's decision" into either Allow
or Deny is a bug in both directions: a middleware that treats an earlier
decision as its own either overrides authentication or silently re-derives it.

| Deny reason | Meaning |
|---|---|
| `route_ungated` | A matched, non-public route with **no row in the gate table**. This is the round's reason for existing: coverage is now a property of the running server, not a claim about a test. |
| `method_not_permitted` | The row exists; this method is not one it covers. An empty method set is fail-closed, never "all methods". |
| `capability_deny_only` | The route's capability is in the frozen deny-only class. |

| Defer reason | Meaning |
|---|---|
| `public_path` | The authentication layer already exempted it. |
| `presentation_gated` | A declared exemption with no table row **by design** (see below). |
| `preflight` | A CORS preflight. |
| `no_principal` | **No `Principal` in extensions — and this is NOT a denial.** |

### Why `no_principal` defers rather than denies

The opaque **operator** token authenticates without inserting a `Principal` at
all (`server/router/auth.rs` calls `next.run(req)` directly), and two shipped
pins in `tests/authz_matrix.rs` require that token to keep reaching Admin
routes. Denying the absent extension would fail the round's own KILL condition
on the first run. Authentication has already ruled by the time this layer runs.

**Disclosed ceiling:** the RBAC layer does not gate the opaque operator path.
That is the v1.1 superuser back-compat law, it is load-bearing, and it is not
something this round changes.

## The declared exemptions

Seven registered non-public routes carry **no** `AUTHZ_GATES` row by design:
`/health/db` and `/auth/logout` (the verified bearer *is* the gate), and
`/audit/export`, `/compliance/evaluation-record`, `/compliance/inventory`,
`/ropa`, `/ropa/{id}` (registered only under the `compliance-pack` feature, so a
table row would be vacuous in a default build).

They live in `authz::gates::PRESENTATION_GATED`, and `tests/main_suite.rs`
reads **that** list. This moved from a test-local const during the round, because
the first cut of the middleware denied every non-public ungated route, refused
`/health/db`, and moved an `authz_matrix` row from 200 to 403.

## What the middleware does NOT enforce

- **The per-route role capability.** It cannot move here: the KCS publish gate
  is conditional on a request **body** field (`kind == kcs_publish`) inside
  `/proposals/{id}/approve`, a route that also requires `approve` and has a
  `remedy` branch. A middleware keyed on `(MatchedPath, Method)` cannot see a
  body. Declaring a per-route capability would deny *every* approval on that
  path.
- **The scope action.** The authz matrix already pins every table row to the
  `authorize()` literal its handler actually calls, so the row and the handler
  agree by construction. Re-deriving it would be a second opinion on a decision
  already made once.
- **The agent principal class.** Measured: `/reindex` is an `Admin` row, yet
  the agent receives a **200 soft-deny**, not a 403. The agent's per-route
  posture is the heterogeneous union of the matrix's `ROLE_GATED_FOR_AGENT`,
  `SOFT_DENY_LEGACY` and `LAYOUT_CONDITIONAL` lists — it is *not* derivable
  from the action column. Reproducing it in production would mean shipping a
  second copy of a test-side list. The agent is still refused: by the handlers,
  across every gated row, pinned by the matrix.

The handlers' `authorize` / `authorize_role` remain the inner gate (defence in
depth). The middleware is an outer filter over a property that could not
otherwise be enforced.

## The `publish` capability

`publish` **is** in `CAN_ACTIONS`, so `Role::validate` accepts it and a role can
hold it. It is granted deliberately to four seeded presets — `admin`, `solo`,
`supervisor`, `controller`, the ones that already carry `approve` — and to no
others.

**Approval does not imply publication.** Accepting a draft into memory and
publishing it as an external-facing article are different acts with different
consequences, so they are different capabilities: a role that does the first is
not thereby granted the second, and removing `publish` from a role's `can`
stops publication for it immediately.

The deny-only class (`DENY_ONLY_CAPABILITIES`) is now **empty**, and it stays
declared: an empty list makes "nothing is deny-only right now" a stated fact
rather than an omission a future edit can fill in silently. The pin asserts
BOTH halves — the vocabulary names `publish` AND the class does not — because
either alone is half a truth.

**What this reversed.** The capability was previously unnameable: `Role::validate`
rejects any `can` item outside `CAN_ACTIONS`, the only production writer of the
`roles` table validates, and no preset carried it — so publication was
impossible for every role-bearing principal (including `admin`) while every
role-less principal passed. That was a defect, filed rather than absorbed, and
it is now closed.

**The false precedent, recorded because the original round nearly inherited
it:** the obvious argument for treating `publish` as deny-only was that
`workflow` is the same class. It is not. `CAN_ACTIONS` names `workflow`, and
`workflow-operator` grants exactly `can:["workflow"]`. Two in-tree comments
claimed otherwise and were wrong.

## The nineteen fixed presets (`src/role.rs::PRESETS_RAW`)

Seeded `INSERT OR IGNORE` at migration, parse-validated by
`all_presets_parse_and_validate`, then reconciled on every boot
(`role::reconcile_presets`): a stored preset whose grant (every field but
`description`) equals a grant an earlier release shipped
(`PRESET_GRANT_HISTORY`) moves to the current grant, with one `reconcile`
audit row (actor `migration`). A grant no release shipped is an operator edit
and is kept byte-identical; the boot log names it. Seeding alone froze every
preset at the grant of the store's first boot: on a store first migrated in
2026-10 the `agent` row had no `shared_pool`, so the agent lane recalled
nothing, and it still held `reject`. The one edit the reconcile cannot tell
apart is an operator who set a preset back to an exact earlier shipped grant;
put a deliberate non-current posture under a new role name.
`a_preset_grant_change_records_the_superseded_grant` fails on any grant
change until the old grant is appended to the history.

| Preset | Shape |
|---|---|
| `admin` | Full control: every scope, every action (incl. `admin`, `purge`), all tools |
| `solo` | SMB owner: the `admin` action set over all data, every panel (the simplest default) |
| `agent` | Front-line worker: reads and writes across the shared memory pool. `owner_filter:"all"`, no owner restriction (the gateway's standing identity sees legacy NULL-owner rows too), `read`/`write`/`shared_pool`, no approve and no reject, UMP recall/get/feedback tools |
| `workflow-operator` | Governed workflow execution without administrative or publication authority: `can:["workflow"]` only |
| `supervisor` | Call-center lead: sees their agents' rows, approves/rejects their queue, can export (DSAR) but not purge |
| `qa-specialist` | Reads agent work + calibrates; cannot approve or purge |
| `clinician` | Min-necessary PHI: own private memory, read/write, no review |
| `educator` | Min-necessary learner records: own private memory, read/write, no review |
| `dpo` | DSARs: read + `dsar_export` + calibrate, no routine write |
| `recruiter` | Per-candidate private memory + team pools, uses the review queue |
| `advisor` | Finance advisor: per-client private memory; uses the review queue (every write proposes); `read`/`write`/`reject` |
| `controller` | Daily operational control: broad actions incl. `purge`, retention enforcement |
| `exec` | Read-only dashboards, no write or destructive actions |
| `client-auditor` | A client's compliance login: READ-ONLY on exactly one client domain (the min-necessary wedge) |
| `bpo-ops` | Read-only capacity/connector/queue/breach board across all clients |
| `scaffold-signer` | Reviews a scaffold proposal and its evidence and signs it: `read` and `scaffold_sign` only |
| `plugin` | A kernel-side plugin principal: one domain's data, explicit tools, no shared pool, no approvals; `read`/`write` |
| `surface` | The Mac's system surfaces (Spotlight, Shortcuts, Siri): finds any record by title and proposes new ones, never files one; `read`/`write`/`shared_pool`/`record_topics`, UMP recall/get/remember tools. Granted only with `--routes`, which names the only routes it may call |
| `surface-text` | The Mac's system surfaces once the person turns on a setting that shows text: finds any record by title and reads the text of the owners its grant names (`--manages`), and of nobody else; `read`/`shared_pool`/`owner_text`, UMP recall/get tools. Granted only with `--routes` |

The capability vocabulary (`CAN_ACTIONS`) has sixteen entries: `read`,
`write`, `approve`, `publish`, `reject`, `calibrate`, `release_quarantine`,
`dsar_export`, `purge`, `admin`, `workflow`, `scaffold_sign`, `shared_pool`,
`console`, `owner_text` and `record_topics`.

`shared_pool` is a capability no route gate reads: it is read once,
when the record gate is composed, and it is what permits a role to drop the
record gate's `owner` half (see below). It exists because `owner_filter` is a
FIELD, and every preset that happened to spell it `"all"` widened — including
three read-only compliance roles that never needed to. The widening is now an
explicit, enumerated grant (`SHARED_POOL_ROLES`: `admin`, `solo`,
`controller`, `agent`, `client-auditor`, `surface`, `surface-text`, each with
its reason recorded in `src/role.rs`), and
`only_declared_roles_widen_the_owner_fence` reds when a preset carries it that
is not on the list.

`owner_text` is the second capability that no route gate reads. The UMP reads
answer `"[redacted]"` for the text of a record whose owner is not the caller;
a role that holds `owner_text` also reads the text of the owners in its own
`manages` list, matched on the record's stored owner and never on the owner a
client wrote into the record. Records of any other owner, and records with no
stored owner, stay redacted. `manages` without the capability changes no text:
a `supervisor` reads the titles of its reports and no text, as before.

`record_topics` is the third. A record's topics come from its text (one
request to the on-device model after the record is saved), so they are
withheld wherever the text is: the UMP reads put a `card` with the row id and
the topics beside a record only when its text is shown, or when the caller's
role holds `record_topics`. The answer of every other role is the one it got
before. `one_preset_reads_its_named_owners_text_and_one_the_topics` names the
preset that holds each.

## No-role JWTs vs the role-based shared pool (R85)

A JWT **without** a `roles` claim is owner-bound: its record gate carries its
own subject as the owner predicate, so it reads its **own** private rows and
is denied another subject's private rows on every read surface (recall,
suggest, by-id, multi-get, UMP get, procedures, verify — and, since the
read-gate completion round, legacy `/search`, the graph trio
`/graph/entity`//`graph/relations`//`graph/traverse` (each walked edge's
knowledge row), and `/decision/{id}/evaluate`). An absent/empty
subject reads no private rows (fail closed). Domain/team scopes still follow
the signed JWT scopes; admin and loopback/opaque operator access are
unchanged.

## Roles can widen too — and which ones do is enumerated

A role **usually** narrows: `owner_filter` `self`/`reports` becomes the `owner`
half of the record gate and the role's `scopes` become the `access_scope` half.
It is NOT always a restriction, and this file used to claim it was. Seven
presets carry `shared_pool` and drop the `owner` half: `admin`, `solo`,
`controller`, `agent` (the gateway identity, which needs the shared pool to
work), `client-auditor` (whose documented job IS a cross-owner read of
exactly one client domain, bounded by the token's own scope domain and by its
`access_scope` allowlist), `surface` and `surface-text` (which ask on the
person's behalf, so every record they must find was written by someone else).

Three read-only presets that used to widen no longer do: `dpo` and `bpo-ops`
are board/DSAR roles whose duties are VERB gates (`dsar_export`, the ops
board), not memory-row reads, so they read their own rows like any other
principal; and no preset drops the `access_scope` half — `owner_filter:"all"`
narrows by owner and nothing else, so a role can never admit an
`access_scope` value no role declared.

Do not mistake a no-role JWT for a shared-pool role: no-role means owner-only,
a `shared_pool` role means cross-owner by explicit grant. Adding an eighth
widening role means adding it to `SHARED_POOL_ROLES` with its reason.

## A grant can name the only routes it may call

`brain principal grant --routes /health,/ump/recall` stores the list on the
roster row (`principals.routes`). A bearer whose row carries a list is admitted
only to the routes it names, matched on the route's own pattern
(`/ump/memory/{id}`) and never on the typed path; everything else, an unknown
path included, answers 403 `principal_route_refused` before any handler runs,
with one audit row under the roster name. The list only narrows: an admitted
route still passes the action gate, the record gate and `tools_allowed`. An
empty list, or a route this server does not serve, is refused when the grant is
made (`principal_routes_invalid`). A grant without `--routes` is not narrowed,
except for the `surface` and `surface-text` roles: they are refused at the
grant without the list, and a stored row of either without one admits nothing.
Routes on the public list answer anyone and never read the bearer. A JWT whose
`sub` equals a roster name is not narrowed by that row, and gains nothing from
it.

The `surface` role finds records it did not write, and reads their titles: the
UMP routes answer `"[redacted]"` for the text of a record whose owner is
someone else. The app grants `surface-text` with `--manages loopback`, the
owner stamp of the person's own records, only while the person has a setting on
that shows text, and revokes it when the last one goes off. A revoked name
never works again, so each grant uses a new name.

The **same record gate binds the UMP any-id mutations** (R93): `/ump/revise`,
`/ump/forget`, and `/ump/feedback` may only target a row the caller's gate
admits — the identical `(owner, access_scope)` pair the read surfaces filter
on. A refused target answers exactly like a missing id (probe-blind 404): a
write surface that distinguishes "exists, not yours" from "not there" would
be an id-existence oracle for private data. **Hard forget is the `/purge`
act** and carries its destructive authority on top: Admin scope AND the
`purge` role capability. A UMP capability bearer can never reach hard erase —
no admin verb exists in the §5.2 vocabulary — while its write-verb soft
lane is unchanged, as is the loopback/opaque operator path.

## The gates on the agent-loop routes

| Route | Gate | Extra checks in the handler |
|---|---|---|
| `POST /workflow/cases/{id}/gdl` | Write | An `agent@loopback` bearer is refused first. Every JWT needs the `workflow` role, and a role-less JWT is refused under *either* posture: this route has its own role check (`require_gdl_workflow_role`) and does not use the shared role-less pass. |
| `POST /chat/coding/runs` | Write | The project must be registered and a run slot free. There is no agent-class refusal; the Write gate decides. |
| `POST /v1/pi/stream` | Read | Runs no tool and touches no store. |

Approving a coding run's change set is an ordinary `POST /proposals/{id}/approve`
and needs the `approve` capability, which the `agent` preset does not hold.

## The posture knob

`BRAIN_RBAC_ROLELESS_POSTURE` = `pass` (default) | `deny`.

`pass` is the shipped back-compat: a principal with no roles passes role gates
**except** the three approval capabilities (see below). `deny` is the opt-in
for a deployment that has minted roles at its IdP and wants a role-less token to
get nothing — every role gate AND every record read (its gate compiles to the
empty permit: no row matches at any owner or scope). An **unknown value refuses
boot** (the `BRAIN_WRITE_POSTURE` pattern). The resolved value is printed at
boot and echoed on `explain`.

## A role-less token cannot dispose of a proposal

`approve`, `reject` and `scaffold_sign` are **role acts**
(`APPROVAL_CAPABILITIES`, `src/handlers/mod.rs`). A principal whose `roles`
claim is empty is refused on all three under *either* posture. The knob above does not
switch this off, because the failure it closes needs no
misconfiguration: a write-scoped claim-less token could otherwise call
`/ingest/proposal` (a Write) and then `/proposals/{id}/approve` (also a Write,
whose role gate passed on the empty claim) and promote memory with zero humans,
quorum 1, and a principal-independent digest. The seeded `agent` role already
excludes `approve`, so this closes the claim-less gap only; every role-bearing
principal is unchanged, and the opaque/loopback operator (`None`) is not
role-gated at all.

Both guards live in one seam (`authorize_role`), next to the
approval-capability list, so they cannot drift apart.

`GET /ops/authz/explain?route=…` reports the **action/scope** gate's verdict
and echoes the posture. It does not compute the role layer: a route's role
capability is not derivable from its path (`/proposals/{id}/approve` also
demands `publish`, conditionally on the body), so the receipt stops at the
seam it can measure and says which seam that is.

## `tools_allowed` is enforced

The role field is no longer a description. Every UMP verb entry point —
`ump.remember`, `ump.get`, `ump.recall`, `ump.revise`, `ump.forget`,
`ump.feedback` — runs `authorize_tool` beside the gates it already had, so a
role that grants no `ump.forget` is refused there even when its `can`
allowlist grants `write` and its scope grants Write on the domain.

The semantics, in one place because no call site invents its own:

- **Several roles are the union** of their tool sets.
- **`"*"` is every tool.**
- **A role that does not declare the field is unrestricted.** Narrowing is
  opt-in; the field was never enforced, so an absent set must not silently
  disarm a hand-made role.
- **A role-less principal is untouched** — the action seam governs that class,
  and the two must not disagree about who they govern.

The practical effect on the seeded presets: the `agent` role reaches
`ump.recall`, `ump.get` and `ump.feedback` and is refused at remember, revise
and forget. That is what the preset said all along.

## What `read` no longer implies

Two surfaces outside ordinary retrieval, closed together because they leak the
same thing by different routes:

- **`GET /export`** is the portability path and it is §2.7's row decision, not
  its field decision. A row the caller does not own — in `knowledge` **or** in
  `proposals`, which are unapproved memory bodies — is replaced wholesale by
  `{"redacted": true}` (title, source and owner included: a title is often the
  sensitive part), and the graph is narrowed to the edges and entities the
  surviving rows reference. A `withheld` object counts what was taken out per
  collection, so the envelope never under-reports itself. The operator export
  is unchanged — nothing withheld, every row verbatim, because a redaction that
  reached loopback would silently break every backup.
- **`GET /proposals`** is owner-bound: the record gate's resolved owner set
  rides into the query, so a principal with no roles reads its own queue and a
  role whose `owner_filter` opens the shared pool still reviews everyone's.
- **`GET /quarantine`** and **`GET /decayed`** are review POSTURES, not reads —
  both walk content across every owner (content the screen judged unfit, and
  content past its expiry). They answer loopback/opaque operators and
  principals holding Admin on their own tenant, which is exactly what
  `review_flags_allowed` already means; every read- or write-scoped JWT is
  refused.

## Denial audit rows

One `audit_events` row per denial: `AuditKind::Auth`, `AuditStatus::Denied`,
the closed reason, the method, the matched route pattern, the `mask_sub`-hashed
subject (12 hex) and the tenant. A denial writes no business row, so the audit
row stands alone — there is no caller's transaction to share, and that is
disclosed rather than hidden. The row **never** records what another principal
could have done.

## `GET /ops/authz/explain?route=&method=`

Admin on global, through the existing `authorize` seam. Returns the caller's
**own** verdict and a closed reason.

- It refuses a `?roles=` set with `400 authz_explain_role_set_refused`. Given a
  role set, "which gates would these clear" is the most useful reconnaissance
  tool an attacker has, and this surface refuses to be it. The cost is slower
  support tickets; the asymmetry is the point.
- An ungated route is a probe-blind `404`.
- The Admin gate is consulted **before** any query validation. A *required*
  query parameter fails at the extractor, before the handler body, which would
  hand an unauthorized caller a `400` that proves the route exists.
