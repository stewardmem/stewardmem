# DS evidence — the day sheet's round (2026-12-13)

The §3 drills and the §4 falsifiers, executed against scratch stores with
invented people. The pins prove the code; these runs prove the product.
Commands and observed output, plus the honest not-run list. The drills'
harness is `tests/work_drills.rs` (`--ignored`, run explicitly with
`--nocapture`); the falsifier runs were temporary source mutations — each
observed RED, then reverted, then green again (nothing mutated survives in
the tree; `git status` clean at every wrap).

**Day-7 update (the shell's round landed, plans 04 and 05 executed):** the
drills re-ran green against the link-enabled kernel (v1.29.55), the shell
falsifiers 8–10 ran as observed mutation runs, falsifier 11 ran kernel-side,
and the e2e drill drove the REAL page against the REAL kernel — filing one
entry through the composer and holding the offline arm's text. The watched
use (drill 6) is ASKED; the operator's answer is recorded in the ledger.

## §3 · The drills

| # | Drill | Command | Observed | Verdict |
|---|---|---|---|---|
| 1 | A real day | `cargo test --test work_drills drill_1 -- --ignored --nocapture` | 8 entries (3 with minutes, 5 without): `totals.entries: 8`, `totals.minutes: 85` (45+25+15), `by_kind: ticket 3, call 2, chat 1, email 1, meeting 1`. The share: `8 entries · 1 h 25 min recorded`. A no-minutes day: `totals.minutes: null`, the share says `no time recorded`. | PASS |
| 2 | A target reached and one missed | `cargo test --test work_drills drill_2 -- --ignored --nocapture` | Count target of 5 with six matching entries: `current: 5` (capped), `reached: true`, `measured_from: entries`. Flag target never checked in: `reached: false`, `measured_from: checkin`. | PASS |
| 3 | Erasure end to end | `cargo test --test work_drills drill_3 -- --ignored --nocapture` | Three entries + one target naming `Ada Example <ada@example.invalid>` (token `drill3-canary-4471`), strict profile bound BEFORE the seed, the real `POST /dsar` purge, then raw-byte greps: the canary and the subject are absent from the DB, the WAL, and the fresh `VACUUM INTO` backup. | PASS |
| 4 | A share leaves nothing sensitive | `cargo test --test work_drills drill_4 -- --ignored --nocapture` | One entry carrying `sam@example.invalid`, spaced card `4111 1111 1111 1111`, `555 123 4567`, and ref `INC-INTERNAL-99`: the share carries `[redacted:email]`, `[redacted:card]`, `[redacted:phone]`, none of the raw values, the ref is dropped, the client label `acme` is kept. | PASS |
| 5 | The owner fence | `cargo test --test work_drills drill_5 -- --ignored --nocapture` | Two principals: B's sheet and targets lists are empty; B's PATCH/DELETE of A's ids are `404`, byte-identical to the unknown-id 404, on both stores. | PASS |
| 6 | The watched use | — | **ASKED (day 7).** The drill is one person who did not build it using the Today page for one working day. The bar: "they filed entries without being told how, and the sheet was accurate." Needs the operator and a human watcher; the answer rides the round ledger (`plans/day-sheet/DAY_SHEET_ROUND_LEDGER_2026-12-13.md`) — recorded even when it is "not this week". | ASKED |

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

## §4 · The shell falsifiers (executed day 7, after plans 04 and 05 landed)

Each: the mutation observed RED with its own words, then reverted, then
green. Nothing mutated survives in the tree.

| # | Falsifier | Mutation | Observed red | Verdict |
|---|---|---|---|---|
| 8 | Composer offline | `today/+page.svelte`: the composer clears EVEN ON FAILURE (the mutation moved `composer = ''` above the ok-arm). | `the_composer_keeps_its_text_when_the_kernel_is_offline` reded naming the exact loss: `expected '' to be 'Password reset for a locked account'`. Reverted; green. The e2e drill carries the same posture in the browser (the offline arm keeps the text). | RED AS PREREGISTERED |
| 9a | Locale parity | `today.targets` DELETED from `nl.json`. | `i18n_catalog_keys_are_parity_complete_en_de_fr_es_nl` reded naming the locale: `locale nl diverges from en — paraglide would silently serve English`. Restored; green. | RED AS PREREGISTERED |
| 9b | Plain language | An em-dash planted in `en:today.targets`. | `ui2_the_plain_language_law_holds_in_all_five_catalogs` reded: `en:today.targets carries an em/en dash — rework with periods, commas, colons or parentheses (the plain-language law, 2026-11-20)`. Restored; green. | RED AS PREREGISTERED |
| 10a | Nav census (the row) | The `/today` ROUTE_ROWS entry deleted outright. | `every_user_reachable_shell_route_carries_a_census_row` reded with the preregistered words: `/today has no census row. Every user-reachable shell route needs one.` (the authz-derivation and mutating-reach tests reded with it — the census is one fabric). Restored; green (30/30). | RED AS PREREGISTERED |
| 10b | Nav census (the sweep arm) | The `/today` a11y recipe removed from RECIPES. | The light sweep AND the forced-dark sweep both reded: `no sweep arm for /today: expected undefined to be defined` — twice, as the census demands. Restored; green. | RED AS PREREGISTERED |
| 11 | Links: a second production caller | A plausible auto-capture arm planted in `handlers/work_sheet.rs` (the share path filing a reminder entry through `insert_entry`). | `the_kernel_never_creates_an_entry_on_its_own` reded naming BOTH call sites: `insert_entry has 2 production call sites … ["/src/handlers/work_sheet.rs:145", "/src/handlers/work_entries.rs:215"]`. Reverted; green. The kernel never creates an entry on its own. | RED AS PREREGISTERED |

### The e2e drill (the shell's §3 witness, day 5)

`pnpm exec playwright test e2e/today.spec.ts --project=chromium` against the
harness's own kernel (127.0.0.1:8799, scratch db): one entry FILED through
the page's composer, the row rendered from the re-read, the kernel's own
sheet naming the row on the wire, the offline arm refusing every `/work`
request at the browser boundary — and the composer KEEPING its text while
the fault line names the failure. Green (606 ms). The run also caught two
defects before they shipped: the sheet validating the WRONG entry shape
(the seven-field fold, not the full row) and the spec visiting outside the
seat base — fixed at the root, each named in its own commit.

### The drill re-run (day 7, the link-enabled kernel)

`cargo test --test work_drills -- --ignored --nocapture` at v1.29.55:
drills 1–5 PASS (the totals, the null-not-zero, the erasure bytes, the
share's redactions, the owner fence) and falsifier 6's live correction
reads `current: 3` then `current: 2` — no cache survives. The links ride
the same sheet: the pins (10) hold, and the watched use below is the one
drill left.

## The honest not-run list

- **Drill 6 (the watched use)** — a human, using the Today page for one
  working day. The round's own bar: "they filed entries without being told
  how, and the sheet was accurate". ASKED day 7; the operator's answer is
  recorded in the round ledger. Not simulatable, not attested by the
  builder.
- **A live deployment drill** (the watched instance's real store, not a
  scratch file) — rides the watched use.
- **The mas-variant GUI launch — WITNESSED (2026-12-14, the release
  session).** The mas binary was BUILT green day 5 (the row-11 check:
  `cargo check --features mas`, then the full
  `tauri build --features mas --no-bundle`, Finished release in 1m13s).
  The operator launched the built mas app twice: the first witness
  confirmed the Today page available on the built app; the second
  confirmed the share — the Today page's copy-or-visible-fallback act —
  on the built app. Both halves the operator asked for, witnessed on the
  built variant; the e2e proof covers the same web assets against a real
  kernel.

## Where the evidence lives

- The drills' harness: `brain-server/tests/work_drills.rs` (committed,
  `--ignored`; run with `cargo test --test work_drills -- --ignored
  --nocapture`).
- The pins: `tests/work_entries.rs` (8), `tests/work_targets.rs` (7),
  `tests/work_sheet.rs` (7), `tests/work_links.rs` (10) — all green in the
  default suite; the shell's `today-page.test.ts` (10), `today-day.test.ts`
  (1), `work-api.test.ts` (16) in the vitest suite.
- The e2e: `shell/e2e/today.spec.ts` (chromium, the live-kernel drill).
- The ledger: `plans/day-sheet/DAY_SHEET_ROUND_LEDGER_2026-12-13.md`
  (private).
