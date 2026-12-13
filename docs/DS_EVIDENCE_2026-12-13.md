# DS evidence — the day sheet's round (2026-12-13)

The §3 drills and the §4 falsifiers, executed against scratch stores with
invented people. The pins prove the code; these runs prove the product.
Commands and observed output, plus the honest not-run list. The drills'
harness is `tests/work_drills.rs` (`--ignored`, run explicitly with
`--nocapture`); the falsifier runs were temporary source mutations — each
observed RED, then reverted, then green again (nothing mutated survives in
the tree; `git status` clean at every wrap).

## §3 · The drills

| # | Drill | Command | Observed | Verdict |
|---|---|---|---|---|
| 1 | A real day | `cargo test --test work_drills drill_1 -- --ignored --nocapture` | 8 entries (3 with minutes, 5 without): `totals.entries: 8`, `totals.minutes: 85` (45+25+15), `by_kind: ticket 3, call 2, chat 1, email 1, meeting 1`. The share: `8 entries · 1 h 25 min recorded`. A no-minutes day: `totals.minutes: null`, the share says `no time recorded`. | PASS |
| 2 | A target reached and one missed | `cargo test --test work_drills drill_2 -- --ignored --nocapture` | Count target of 5 with six matching entries: `current: 5` (capped), `reached: true`, `measured_from: entries`. Flag target never checked in: `reached: false`, `measured_from: checkin`. | PASS |
| 3 | Erasure end to end | `cargo test --test work_drills drill_3 -- --ignored --nocapture` | Three entries + one target naming `Ada Example <ada@example.invalid>` (token `drill3-canary-4471`), strict profile bound BEFORE the seed, the real `POST /dsar` purge, then raw-byte greps: the canary and the subject are absent from the DB, the WAL, and the fresh `VACUUM INTO` backup. | PASS |
| 4 | A share leaves nothing sensitive | `cargo test --test work_drills drill_4 -- --ignored --nocapture` | One entry carrying `sam@example.invalid`, spaced card `4111 1111 1111 1111`, `555 123 4567`, and ref `INC-INTERNAL-99`: the share carries `[redacted:email]`, `[redacted:card]`, `[redacted:phone]`, none of the raw values, the ref is dropped, the client label `acme` is kept. | PASS |
| 5 | The owner fence | `cargo test --test work_drills drill_5 -- --ignored --nocapture` | Two principals: B's sheet and targets lists are empty; B's PATCH/DELETE of A's ids are `404`, byte-identical to the unknown-id 404, on both stores. | PASS |
| 6 | The watched use | — | **NOT RUN — cannot be.** The drill is one person who did not build it using the Today page for one working day. The Today page is plan 04 (the shell); the watcher is a human. Rides the plan-04 session and the operator. | OWED |

## §4 · The falsifiers (mutation runs: observe RED, revert, confirm green)

| # | Falsifier | Mutation | Observed red | Verdict |
|---|---|---|---|---|
| 1 | Entries: the fence and the owner-less row | Scratch-store rig (temporary, deleted): A files, B's list is empty, B's read of A's id is `NotFound`; plant `owner=''` by SQL — owner lists never serve it, the unrestricted operator path does. | The fence is the scope's, not the writer's; a planted owner-less row never enters an owner's sheet. | HELD |
| 2 | Audit: inject a failure after the write, before the commit | Scratch-store rig (temporary, deleted): `audit_events` DROPPED after migration. CHECKED form: the write is REFUSED, neither the row nor the audit row survives. Mutated form (best-effort `record`, result dropped): nothing survived either — the chain's own failure handling rolled the write back; no unaudited row, no phantom 201. | The mutation did NOT break the law — the injection failed closed in both forms. Recorded as observed, not as a manufactured red. | HELD |
| 3 | Caps: count characters instead of bytes | `bounded_text` mutated to `chars().count()`. | The 240-CJK-char entry (720 bytes) was ACCEPTED (`201 Created`) — `an_oversized_entry_is_refused_by_name` reded naming the byte arm. Reverted; green. | RED AS PREREGISTERED |
| 4 | Schema: stamp/const drift | (a) `LATEST_KNOWN_SCHEMA` left at the old value: `latest_stamp_matches_migration` reded — "migration stamps 1.32.38 but LATEST_KNOWN_SCHEMA is 1.32.37 — **bump both**". (b) One pin literal left old (`hitl_pins.rs` stamp assert): the pin reded **naming itself** — "the migrated stamp is 1.32.38 — the day-sheet round re-pins the stamp". `grep -rn '1\.32\.37' tests` = 0 after revert. | RED AS PREREGISTERED (both arms) |
| 5 | Census | (a) One `AUTHZ_GATES` row removed: `every_registered_route_appears_in_both_guard_tables` reded — "post /work/day-sheet/share is registered, not public, and **missing from AUTHZ_GATES**". (b) `OPEN_ROUTES` left at 240: `r48_the_route_tables_are_unchanged` reded — "OPENAPI_ROUTES holds 242 rows". | RED AS PREREGISTERED (both arms) |
| 6 | Targets: correct one of three, re-read | Live wire run (`falsifier_6_progress_follows_a_correction`): before `current: 3`, after correcting one entry to another kind `current: 2` — no cache survives. | RED AS PREREGISTERED (would red on a cache) |
| 7 | Sheet: return `0` instead of `null` | `day_sheet` mutated: `minutes = Some(0)` initial. | `totals.minutes: 0` on a day with no recorded minutes — the pin reded ("null, never 0"). Reverted; green. | RED AS PREREGISTERED |
| 8–10 | Shell pins | — | **NOT RUN** — the Today page is plan 04 (the shell); the pins land with it. | OWED (plan 04) |
| 11 | Links: a second production caller | — | **NOT RUN** — capture links are plan 05. | OWED (plan 05) |

## The honest not-run list

- **Drill 6 (the watched use)** — a human, using the Today page (plan 04's
  shell surface) for one working day. The round's own bar: "they filed
  entries without being told how, and the sheet was accurate". Not
  simulatable, not attested by the builder.
- **Drill 2's repeat, plan 04's composer-offline falsifier (§4.8), the
  locale-parity falsifier (§4.9), the ROUT_ROWS/a11y falsifier (§4.10)** —
  the shell's round.
- **Falsifier 11** — plan 05's capture links.
- **The gzip midpoint movement** — the shell's round measures it (no shell
  work landed here; the kernel wire is unchanged since plan 03's additive
  paths).
- **A live deployment drill** (the watched instance's real store, not a
  scratch file) — rides the plan-04/05 sessions.

## Where the evidence lives

- The drills' harness: `brain-server/tests/work_drills.rs` (committed,
  `--ignored`; run with `cargo test --test work_drills -- --ignored
  --nocapture`).
- The pins: `tests/work_entries.rs` (8), `tests/work_targets.rs` (7),
  `tests/work_sheet.rs` (7) — all green in the default suite.
- The ledger: `plans/day-sheet/DAY_SHEET_ROUND_LEDGER_2026-12-13.md`
  (private).
