# AI Act Obligation → Evidence Register — 2026-11-10

**What this file is.** The obligation→evidence map for Regulation (EU)
2024/1689 as scoped by [`AI_ACT_SCOPING_REGISTER_2026-11-10.md`](AI_ACT_SCOPING_REGISTER_2026-11-10.md)
(the operator's decision: NOT high-risk under Annex III; not GPAI-adjacent;
transparency-duty-only under Art 50, which is IN FORCE since 2026-08-02).
ComplianceAtlas-shaped (arXiv 2611.03121), house format: every applicable
obligation (article cite) → the tree artifact that satisfies it
(`file:line`) — or the named gap with an owner and a date. **Zero uncited
rows** is a pinned law: `tests/ai_act_pins.rs` scans this register and
fails any obligation row that carries neither an artifact cite nor
`gap:` + `owner:` + `date:`.

**Register discipline.** Append-only: a correction or a closure appends a
dated row (see the S4 closure appendix); nothing here is rewritten in
place. Conformance posture per Conformance as a Distribution (arXiv
2610.33112): the rows below are evidence cites, not a score — conformance
is a failure rate under a declared distribution, never a badge.

## The applicable obligations

| Article | Obligation (plain) | Artifact that satisfies it | Status | Source for the obligation |
|---|---|---|---|---|
| Art 4 | AI literacy: the people operating the system understand what it is and can read its decisions | `docs/AI_LITERACY.md` + `src/handlers/well_known.rs:91` (`/.well-known/ai-literacy`, the machine-readable pointer naming the five inspectable controls) | satisfied | EUR-Lex reg (EU) 2024/1689 Art 4; live since 2025-02-02 |
| Art 12 (+ Art 26(6) deployer posture) | logs the system's operation in a tamper-evident form a deployer can inspect | `src/audit/mod.rs:18` (the keyed hash chain — prev_hash link, keyed HMAC-SHA256 per-DB epoch) + `docs/compliance.md:66` (the Art 12 posture section) + `src/handlers/compliance.rs:29` (`export_audit`, the operator's export door) | satisfied | EUR-Lex Art 12; docs/compliance.md §Logging |
| Art 50(1) | the person interacting with an AI system is told so, in plain language | — | `gap:` the shell chat page labels each answer (tier + support vocabulary) but carries no plain-language AI-interaction statement; the kernel's service-level notice exists (`src/handlers/well_known.rs:74`) but the chat surface itself has none | `owner:` operator (mark) `date:` 2026-11-10 — filled at S4 this round; the closure cite lands in the appendix below |
| Art 50(2) | machine-readable marking that engine-generated artifacts are AI-generated | `src/provenance.rs:44` (`MARK_AIGEN`)/:47 (`MARK_HUMAN`)/:91 (`attach_aigen`)/:150 (`verify_artifact`) — wired on all four engine-generated artifact classes, pinned by `ai_act_art50_marking_deliverable` in `src/reg_watch.rs` | satisfied; the pre-2026-08-02 transitional horizon is pinned at 2026-12-02 (`src/reg_watch.rs` `AI_ACT_ART50_MARKING`, reg (EU) 2026/1744 Art 111(4)) | EUR-Lex Art 50(2); the Service Desk timeline (probed 200) |
| Art 50 (service-level notice) | machine-readable disclosure that the service stores, retrieves, and may return AI-generated/processed content | `src/handlers/well_known.rs:74` (`/.well-known/ai-notice`, public/no-auth, version-tagged) | satisfied | EUR-Lex Art 50; docs/compliance.md (the three public notices, one truth — COMPLIANCE.md §6.6) |
| Art 95 | voluntary code-of-conduct marker for a non-high-risk system | `src/handlers/well_known.rs:109` (`/.well-known/cop-notice`, self-attested posture, declarative only — Article 95 codes of conduct, not Article 56 codes of practice, per T4-04) | satisfied | EUR-Lex Art 95 |
| Annex III high-risk (2027-12-02 horizon) | the high-risk file a deployer of an Annex III system owes | — | not applicable per the scoping register Decision 1 — recorded, with the deferred date, for any future re-scope: `docs/AI_ACT_SCOPING_REGISTER_2026-11-10.md` (Decision 1) | `owner:` operator (mark) `date:` 2027-12-02 (the Omnibus-deferred re-scope horizon) |
| GPAI (Art 51-55, applied 2025-08-02) | model-provider obligations | — | not applicable per the scoping register Decision 2: `docs/AI_ACT_SCOPING_REGISTER_2026-11-10.md` (Decision 2 — serves operator-chosen local/open-weight models; no weights of its own on any market) | `owner:` operator (mark) `date:` 2026-11-10 (recorded; the date passed 2025-08-02 and never applied) |
| Serving-layer KV-cache residue (Art 10 data-governance analogue for any future high-risk file) | erasure claims that cover the whole pipeline, not just the DB | — | `gap:` the mode-2 on-device models' serving-layer KV caches persist conversation content outside every kernel erasure door (the kernel's own rows/embeddings/FTS are covered); disposition: doctor-card candidate (detect and disclose beside the store) — recorded, not built | `owner:` operator (mark) `date:` 2027-12-02 (rides the Annex III re-scope horizon); sources arXiv 2610.31169, 2610.30791, 2610.34800, 2609.29045; scoping register Row 6 |

## The evidence base a 2027-12-02 re-scope would map

The scoping decision says the component is not high-risk — these rows are
NOT obligation claims. They are the existing collectors the re-scope
(the deferred horizon) would map first, listed with their cites so the
register's zero-uncited discipline covers them too:

- **Evaluation records** (Art 15-analogue: accuracy posture): `src/handlers/compliance.rs:177` (`post_evaluation_record`).
- **ROPA** (the GDPR sibling a high-risk file reuses): `src/handlers/compliance.rs:335` (`list_ropa`), :362/:370 (`create_ropa`/`upsert_ropa` → `ropa_upsert_tx`), the inventory roll-up at :242 with the `gdpr_ropa` artifact row at :298.
- **DSAR / verifiable deletion** (Art 17 posture): `src/server/router/compliance.rs:39` (POST), :42 (GET ledger), :44 (`/dsar/{id}/certificate`); the handlers `src/handlers/observe.rs:180` (post_dsar), :627 (list_dsar), :692 (get_dsar_certificate); `src/handlers/forget.rs:34` (forget).
- **HITL evidence** (the human-oversight record): `src/handlers/mod.rs:583` (the `BRAIN_WRITE_POSTURE` law — agent writes route through the human promotion gate under `review`), the decision-event ledger `hitl_decision_events` (v1.32.33, written in the act's own tx — round 11) + `tests/hitl_pins.rs`.
- **Per-turn transparency vocabulary** (the Art 50(1) RAW MATERIAL — provenance per answer, not interaction disclosure): `shell/src/lib/i18n/en.json:418` (`chat.tier`) and :429-433 (the support vocabulary: grounded / partly / not grounded / abstained / degraded), consumed at `shell/src/routes/+page.svelte:1046`.
- **PQC tracked row** (the supply-chain/updater evidence): `THREAT_MODEL.md:295-306` (`post-quantum: tracked`, R152), `src/reg_watch.rs:115` (`PQC_INVENTORY_SEAM` 2030-12-31), :463 (the crypto census), docs/crypto-inventory.md, `scripts/release-sign.sh:2` (minisign detached sigs).
- **The MAS privacy manifest**: `shell/src-tauri/privacy/PrivacyInfo.xcprivacy` (NSPrivacyTracking false + empty collected-data types; the required-reason closure measured to FileTimestamp + DiskSpace) — REVIEWED at S4; the verdict lands in the appendix.

## Appendix — dated closures (append-only)

### 2026-11-10 — S4 closure: the Art 50(1) transparency arm + the privacy-manifest review

**The transparency closure.** The Art 50(1) gap row above is CLOSED by this
dated append — the gap row itself stays, per the append-only law. What
landed: the plain-language AI-interaction key `chat.disclosure.ai_interaction`
in all five catalogs (`shell/src/lib/i18n/en.json:419` beside the
`chat.tier` vocabulary, with the de/fr/es/nl siblings carrying the same key
— 528 keys each), and the chat page consumes it in the chat-empty state
beside the greeting (`shell/src/routes/+page.svelte`, `data-testid=
"chat-ai-disclosure"`) — the disclosure a person meets BEFORE the first
turn, with the per-turn tier and support labels carrying the ongoing
provenance. Pinned from the kernel:
`tests/ai_act_pins.rs::ai_act_transparency_deliverable_is_declared` and
`::ai_act_transparency_closure_is_recorded_in_the_register` — RED at S3
(the red-first transcript recorded in the round evidence), green with this
append. Pinned from the shell: `shell/tests/i18n-parity.test.ts` — the
AA-3 key-set parity across the five paraglide JSONs plus the planted-
missing-key control (paraglide's base-locale fallback makes a missing
non-en key compile green and silently serve English, so parity is a pinned
law, not a convention).

**The privacy-manifest review (verdict: no gap named, no edit).**
`shell/src-tauri/privacy/PrivacyInfo.xcprivacy`, reviewed 2026-11-10
against the model-processing question (does on-device model inference move
any manifest row?): the manifest's truthful posture is "Data Not
Collected" (NSPrivacyTracking false, NSPrivacyCollectedDataTypes empty) —
local model inference processes user content ON the device and transmits
nothing, so no collected-data type moves; the required-reason closure
(FileTimestamp DDA9.1/3B52.1, DiskSpace E174.1/85F4.1) is measured to what
the linked binaries actually touch, and model inference touches none of
the required-reason API categories (the manifest's own header records the
measured absences). Verdict recorded here per the S4 acceptance; the file
is UNEDITED — a gap row exists only if a gap is named, and none was.

### 2026-12-15 — a long chat can leave the device: the premise of both S4 verdicts changed

In a build that carries the private-cloud-compute entitlement (the App Store
edition), a follow-up that outgrows the on-device window runs on Apple's
Private Cloud Compute. The request carries the chat instructions, the question
and the memory passages found for it, not the earlier conversation.

- **Disclosure** (`shell/src/lib/i18n/en.json:433`, the badge tooltip at :181): both sentences now say so in all five catalogs, and a `pcc` answer shows `chat.tier.pcc` (:432) as visible text instead of "generated on-device". Pinned by `shell/tests/i18n-parity.test.ts` and `shell/tests/chat-surface.test.ts`.
- **Privacy manifest: REVIEWED by the operator, 2026-12-15, "Data Not Collected" kept** (`shell/src-tauri/privacy/PrivacyInfo.xcprivacy:1`, unedited). The S4 verdict rested on "transmits nothing", which no longer holds for that edition; this one rests on Apple's published terms. Apple states that data processed in Private Cloud Compute "is not stored or made accessible to Apple" (https://www.apple.com/legal/privacy/data/en/intelligence-engine/). Its App Store rules count data as collected only when it is kept longer than the request needs, and do not ask developers to declare what Apple itself collects (https://developer.apple.com/app-store/app-privacy-details/). Those rules do not name Private Cloud Compute, so applying them to it is an interpretation.
- **Consent before a chat leaves the device** `gap:` no off switch or permission step: the measured capability alone decides (`src/agentloop/bridge_afm.rs:109`); whether App Review guideline 5.1.2(i) asks for one for Apple's own service is unconfirmed, `owner:` operator, `date:` 2026-12-15.

### 2027-01-01: the chat asks before it leaves the device, and there is a switch

The gap above is closed. A turn goes to Private Cloud Compute only when it is
too long for the Mac and its request carries the person's yes
(`ChatTurnRequest.deep`, `src/handlers/chat.rs`); a request without it stays on
the Mac or is refused by name. The App Store edition asks in the chat, naming
what is sent and to whom, and keeps the answer as a switch in Settings. The
bridge no longer sends a test line of its own. Pinned by
`tests/chat_front_door.rs`, `shell/tests/cloud-question.test.ts` and
`shell-macos/Tests/AppleFMProbeTests/CloudPermissionPins.swift`. Not shown yet:
an answer from Private Cloud Compute in a signed store build.

### 2026-12-21: the required-reason codes now match Apple's text and the store build

The S4 review above recorded the required-reason codes as FileTimestamp DDA9.1/3B52.1 and DiskSpace E174.1/85F4.1, and said model inference touches none of the required-reason categories. Checked against Apple's published reasons ("Describing use of required reason API", developer.apple.com, read 2026-12-21) and the store edition's binaries, neither holds. The entries above stay as written; this one records the corrected set, C617.1 and E174.1.

- **FileTimestamp C617.1, declared** (`shell/src-tauri/privacy/PrivacyInfo.xcprivacy`, `shell/src-tauri/privacy/brain-afm/PrivacyInfo.xcprivacy`). Apple: "Declare this reason to access the timestamps, size, or other metadata of files inside the app container, app group container, or the app's CloudKit container." brain-shell reads the auth-token's mode and the log's size (`shell/src-tauri/src/sidecar.rs:1052`, :2050), brain-server reads when auth-token last changed (`src/auth/mod.rs:222`), and brain-afm's model library reads each model file's size and date.
- **DiskSpace E174.1, declared for brain-afm only** (`shell/src-tauri/privacy/brain-afm/PrivacyInfo.xcprivacy`). Apple: "Declare this reason to check whether there is sufficient disk space to write files, or to check whether the disk space is low so that the app can delete files when the disk space is low." The model library skips writing a model's prepared form when free space is short, so model inference does touch this category. In the store edition brain-afm runs from its own helper app, which now carries this manifest (`scripts/release-app-store.sh:260`, :296).
- **DDA9.1, removed** (`shell/src-tauri/src/lib.rs:45`). Apple: "Declare this reason to display file timestamps to the person using the device." The only display, the import section's store dates, is compiled out of the store build (the detection module at :45, the import module at :58).
- **3B52.1, removed** (`shell/src-tauri/privacy/PrivacyInfo.xcprivacy`). Apple: "Declare this reason to access the timestamps, size, or other metadata of files or directories that the user specifically granted access to, such as using a document picker view controller." It was declared for files inside the app bundle, which this reason does not cover. Files picked in the Open panel are read by the web view, not by a shipped binary.
- **85F4.1, removed** (`src/capacity.rs:314`). Apple: "Declare this reason to display disk space information to the person using the device." The health report and the capacity limit size the store from SQLite's page count, and nothing shows disk space. E174.1's old kernel justification failed for the same reason.
- **Two imported symbols with no fitting reason** (`src/http_limit.rs:282`). brain-server links mach_absolute_time (boot time) through sysinfo's CPU-usage path, which the kernel never takes because it refreshes memory only, and statfs/fstatfs (disk space) through SQLite, which reads the file system's type to choose its locking. Neither use fits any of Apple's reasons, so the app bundle declares neither category. `gap:` only Apple's upload check can say whether it flags them, `owner:` operator, `date:` 2026-12-21.

### 2026-12-24: the manifests are checked against the programs

Apple's full list of required-reason APIs was read on 2026-12-24 (the page of `NSPrivacyAccessedAPIType`, developer.apple.com) and is now a table in the tree. The App Store lane compares it with what each signed program imports and names, and refuses a difference in either direction. The declared codes did not change: C617.1 for the app; C617.1 and E174.1 for brain-afm.

- **The two uses above were traced to their callers** (`shell/src-tauri/privacy/required-reason-symbols.json:70`). In brain-server only SQLite's file opening and locking call `statfs` and `fstatfs`, and only sysinfo's processor-use function calls `mach_absolute_time`.
- **One more name without a fitting reason** (`shell/src-tauri/privacy/required-reason-symbols.json:73`). brain-afm holds the word `systemUptime` (boot time) because Apple's Metal headers for C++ name every method of NSProcessInfo; nothing calls it. The helper declares no boot-time category.
- **What Apple's page says about the Mac** (`shell/src-tauri/privacy/PrivacyInfo.xcprivacy:1`). It asks for reasons from apps "on iOS, iPadOS, tvOS, visionOS, or watchOS" and does not name macOS. The manifests stay: a correct one costs nothing. `gap:` only Apple's upload check can say what it asks of a Mac app, `owner:` operator, `date:` 2026-12-24.
