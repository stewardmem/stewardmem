# CLI Reference

The `brain` binary is the operator command-line surface. This page is the command reference.
The CLI covers retrieval, ingest (directories), self-correction, domain/retention/backup/key
management, UMP, clients, and health — the commands it ships in `src/bin/brain.rs` (hand-rolled argument
parsing, no clap). Counted, the `SUBCOMMANDS` table (`src/bin/brain.rs:139-605`) carries **70
entries** — 50 single-token verbs plus 20 two-token verbs across 7 families (`policy-anchor`, `code-index`,
`coder`, `watch`, `principal`, `rules`, `plugin`) whose verbs expand to the per-command forms below; this
page documents **70 distinct command entries across 99 rows**, every one resolving to a dispatch
site in `brain.rs`. (The repo brief's "50 cli commands" counts only the single-token names: its
pattern cannot match the space in a two-token name such as `coder print`.) Global flags on every invocation: `--json` (machine-readable envelope for the
commands that support it) and `-V/--version`. Per-client DSAR and legal hold are exposed here via `brain client`; the actions
the CLI does **not** expose (erasure of a bare chunk, proposal approval, the global audit log) live
on the HTTP API or the client console.

## Health & operations

| Command | Purpose |
|---|---|
| `brain doctor` [`--db PATH`] [`--backup <path> [--passphrase-file PATH]`] | Health + readiness, local DB-volume encryption status (where supported); optionally verify a backup file |
| `brain kb build --domain <d> --out <dir> [--db <path>] [--base-url <url>] [--with-case-status] [--locales en,de,fr,es,nl]` | Build the public KB as a static artifact from published articles (deterministic bytes + SHA-256 manifest carrying the Art 50(2) provenance seal; sign before hosting). `--with-case-status` also emits the live `status/{ref}.json|.html` case-status pages; `--locales` emits per-locale pages with hreflang alternates. Building again into the same folder removes the pages of the last build that are no longer part of the site. One that was changed by hand is kept and named, and the build ends with an error |
| `brain status` | Counts, model, version |
| `brain check-consistency` | Report duplicates, conflicts, stale sources, near-duplicates |
| `brain verify-governance` [`--db PATH`] | Row-level governance-integrity scan: recount every knowledge row's SHA-256 over its governance tuple (owner, access_scope, domain); reports ok / tampered (ids) / legacy_unhashed, exit ≠ 0 on tampering |
| `brain policy-anchor seed --manifest PATH [--corpus-root DIR] [--db PATH]` | Seed the policy-anchor registry (GOVPACK-1, K-31) from a manifest: schema-checks every anchor row, hash-verifies every held instrument against the corpus bytes (drift or a missing held file refuses the whole seed, naming path + expected + actual); lands rows idempotently (identical content skips, any drift refuses — supersede is the only lawful change) with one audited act per seed. Prints the per-anchor verdict table; exit ≠ 0 names every refusal. The corpus stays the master |
| `brain policy-anchor verify [--db PATH] [--corpus-root DIR] [--as-of DATE]` | Read-only registry read: the anchor table + counts. `--as-of DATE` (YYYY-MM-DD or YYYY-MM at month precision) answers the quarter question deterministically — a row is in force iff `in_force_from <= T` and (`in_force_until` IS NULL or `> T`). With held text and a corpus root, re-measures every held digest (the corpus-drift detector); held text without a root is a named refusal (verify without the corpus is not verification). The registry speaks verified / not verified / superseded — never compliant. The date column prints as `dated`: the effectivity date when the instrument states one, otherwise the signing date. An instrument that takes effect "N days after publication" and names no calendar date for it is stored at its signing date and the label never claims more; an as-of answer is only as good as the dates the instruments state |
| `brain policy-anchor gate --pack ID [--db PATH]` | The pack gate: exit 0 = the pack may activate; exit 2 = refused, naming EVERY blocking anchor with its distinct reason (missing, `advisory-only — anchor text not held`, superseded, retired). Bindings come from `BRAIN_POLICY_PACK_REQUIRED_ANCHORS` (JSON `[{"pack":…,"anchors":[…]}]`); an unset knob is itself the no-bindings refusal — fail-closed on the knob too. A knob that is SET BUT UNPARSABLE is also refused, and the gate names the parse error on stderr (the whole knob is dropped, never half-applied; unset prints no warning because unset is not broken). The decided verdict records its binding rows + one audit row |
| `brain watch add <name> --kind arxiv_api\|rss\|atom\|adapter --url URL --cadence SECS [--query Q] [--destination proposals] [--db PATH]` | Create a research-watch lane (IMPROVE08): the closed vocabularies, the https/host/no-userinfo URL law, the arXiv once-per-day cadence law (sub-daily refuses), the SSRF screen at create (private/metadata hosts refuse). The destination is the CLOSED value `proposals` — the watch files proposals, never memory |
| `brain watch tick <lane> [--db PATH]` | Run ONE lane tick (IMPROVE08): freshness floors before any fetch (`skipped_fresh` is the honest accounting line), fetch+parse outside the tx, then ONE `BEGIN IMMEDIATE` — seen inserts, gate filings (source `watch`), the accounting row, the CHECKED audit row. Replay transport unless `BRAIN_WATCH_LIVE_PROBE=1`; external cron drives the cadence — never a daemon |
| `brain watch list [--db PATH]` | List the watch lanes with each one's LAST tick accounting (seen/deduped/filed/failed/skipped_fresh) — the loop's health at a glance |
| `brain snapshot-status` | Show the point-in-time snapshot state |
| `brain setup [domain] [--profile NAME] [--yes]` | Interactive first-run: pick a profile preset, preview its knobs, bind it to a domain (`--yes` scripts it) |
| `brain bench` | Benchmark harness (always compiled into `brain`; the `bench` Cargo feature gates the separate `bench` BINARY) |

## Retrieval

| Command | Purpose |
|---|---|
| `brain query "q"` [`--phrase …`] [`--exclude …`] [`--code …`] [`--source …`] [`--since DATE`] [`--k N`] [`--intent …`] [`--profile …`] [`--graph`] [`--explain`] | Structured recall |
| `brain get <id>` | Fetch a chunk |
| `brain explain "q"` [`--source S` …] [`--since ISO`] | Provenance + telemetry |
| `brain suggest "<context>"` `[--exclude id[,id...]]` `[--k N]` `[--session S]` `[--domain D]` | Opt-in anticipation pull |
| `brain suggest-feedback <id> accept\|dismiss` `[--reason "..."]` `[--session S]` | Record a suggestion outcome |
| `brain suggest-metrics` `[--session S]` `[--since DATE]` | False-positive rate over the feedback ledger |
| `brain kcs-stale` `[--domain D]` | The freshness worklist: memories whose review is due (flagged or past `freshness_review_due`) |

## Ingest & sources

| Command | Purpose |
|---|---|
| `brain ingest-dir <path>` [`--dry-run`] [`--replace` \| `-r`] [`--source S`] [`--domain D`] | Ingest a vault directory (`-r` is the short alias of `--replace`). Links are not followed; each one, and each file or folder it cannot read, is listed as not read |
| `brain reconcile <path>` [`--dry-run`] [`--kind vault`] | Sweep deleted sources |
| `brain source-delete <id> [--yes]` | Retire a source (`--yes` skips the confirmation prompt) |

## Domains & retention

| Command | Purpose |
|---|---|
| `brain domain-move <id> [<id> ...] --to <domain> [--confirm global]` | Move chunks to another domain |
| `brain domains-recompute` | Recompute domain membership / stats |
| `brain retention get` \| `set <kind> <days>` | Per-kind retention expiry policy |

## Clients (BPO register, v1.27)

| Command | Purpose |
|---|---|
| `brain client add <name> --jurisdiction J [--domain D] [--profile P] [--yes]` | Register an operating client (one isolation domain per client). `--jurisdiction` is required; `--domain` defaults to the client name |
| `brain client dpa get <name>` | Show a client's DPA terms |
| `brain client dpa set <name> --retention R --deletion D --audit A --breach B --onward O --sub-sub S` | Set a client's DPA terms |
| `brain client dsar <name> <subject> --action purge\|export\|both [--dry-run] [--yes]` | Run a per-client jurisdiction-aware DSAR. `--action` is REQUIRED (400-free refusal without it — the old silent purge default is gone); purge/both prompt with the subject digest unless `--yes` |
| `brain client hold add <name> <id> [<id> ...] --reason R` \| `list <name>` | Add a per-client legal hold; list holds. (Release lives on the HTTP API — `POST /legal-hold/{id}/release` — there is no CLI release verb) |
| `brain client qa list <name>` \| `coach <name> <id> [--note N] [--flag]` | Supervisor QA queue + coaching note (v1.27.8, Admin). Note and flagged are both optional |
| `brain client end <name> [--purge\|--return] [--dataset D] [--confirm-domain D] [--yes]` | Terminate a client: purge-or-return + archive + certificate. Refused when another client uses its domain or did until it ended, or when that is `global`; `--confirm-domain` with the domain's name goes ahead and takes every record in it |

## Self-correction & maintenance

| Command | Purpose |
|---|---|
| `brain resolve <new_id> <old_id>` | Mark new chunk as superseding old; expires old from current recall |
| `brain undo-resolve <old_id> [<old_id> ...]` | Reverse a prior supersession; restores chunk to current recall |
| `brain procedure <title>` [`--step "title: content"` …] [`--domain D`] | Ingest a root + ordered steps in one transaction |
| `brain classify "<text>"` | Deterministic keyword categorization |
| `brain evaluate <decision_id>` `--var name=value` … | Evaluate a stored decision rule |
| `brain eval` [`--floor r5=0.85 r10=0.9`] [`--safety-violations N`] | Run the frozen recall-eval harness (always compiled into `brain`). `--safety-violations` declares the caller-counted safety term of the joint admission (the harness never invents it) |

## Connectors

| Command | Purpose |
|---|---|
| `brain connect github` [`--kind github`] `--app-id N --install-id N --key-file PATH` [`--webhook-secret-file PATH`] `--repo O/R [--repo O/R] …` | Configure the GitHub connector |
| `brain sync [github]` `[--config PATH \| --instance NAME]` | Run a connector sync |
| `brain connector-status` | List registered connectors |

## JWT key management

| Command | Purpose |
|---|---|
| `brain key generate` [`--kid ID`] [`--dir PATH`] | Generate an RSA-2048 (RS256) JWT signing keypair (JWT mode). Algorithm is fixed at RSA-2048/RS256. |
| `brain key list` [`--dir PATH`] | Show loaded keys |
| `brain key prune` [`--dir PATH`] [`--keep N`] | Delete every private signing key but the newest, and drop a public key from JWKS 24 hours after its private half went. `--keep N` keeps the newest N public keys that never signed here |
| `brain key rotate` [`--db PATH`] | Rotate the UMP operator signing key (`operator.ed25519`): current → `.prev` (verify-only, ONE key deep), new seed 0600, generation bump + hash-chained audit row. Operator verb — no scheduling, no background anything. |

## Token management

| Command | Purpose |
|---|---|
| `brain token rotate` | Atomically rotate the bearer token (v1.27.12): a fresh 32-byte hex token is written to a 0600 temp file (`create_new`, never umask-dependent), fsync'd, and renamed over the configured token file. Refuses to overwrite a group/world-readable target. No restart needed — the running server and file-reading consumers hot-reload it within ~5s (the rotation watcher). |

## Governed workflow runs (v1.28)

| Command | Purpose |
|---|---|
| `brain workflow open [DOMAIN]` | Open a governed `troubleshoot` run in the domain (default `global`) — `POST /workflow/runs`. |
| `brain workflow status <run>` | Fetch a run's state, revision, and pending question. |
| `brain workflow answer <run> <text>` | Answer the run's pending AskHuman question (digest-bound to the live question). |
| `brain workflow approve <run> <step>` | Approve a step gated on human approval. |
| `brain workflow crank <run> [steps]` | Advance the engine loop up to `[steps]` transitions. |
| `brain workflow handoff <run>` | Emit the I-PASS handoff packet for a run (read-seam sanitized). Supports `--json`. |
| `brain workflow note <run> <text> [--reask]` | Post a screened case note on the run (`@skill:`/`@principal` mentions resolve into swarm invites); `--reask` additionally marks the operator re-ask (the `case/reask` effort-proxy source). |
| `brain run crank [--tier limited,minimal] [--all \| --case <id>] [--yes] [--db PATH]` | The CRANK scheduler (flip one): plan the governed loop's open runs through the DepEd tier table (the domain's bound profile is the risk-class declaration; unbound/unknown fails closed) and the red-flag tripwire; dry-run is the default and `--yes` is the only writer, riding the same harness surface the human crank uses. Every stop hands the run back to a human; the scheduler cannot dispose. |
| `brain wfm-import <file.csv\|file.json>` `[--domain D]` `[--dry-run]` | Import WFM shifts (POST `/ops/shifts`) and skills (they land as HITL `crew_skills_update` proposals — never direct writes) |

## UMP (Universal Memory Protocol)

| Command | Purpose |
|---|---|
| `brain ump export [--format md\|ump] [--out FILE]` | Export the memory corpus |
| `brain ump import <file>` | Import a UMP export |
| `brain ump keygen [--dir PATH]` | Generate the UMP operator (Ed25519) signing key |
| `brain parcel export --domain <d> [--since <ts>] --out <file>` | Export approved knowledge rows as a signed parcel (quarantined rows never leave) |
| `brain parcel import --file <file> --domain <d> --expected-signer <did>` | Verify + import a parcel; rows land as pending proposals, never direct writes. `--expected-signer` is shown unbracketed because the SERVER refuses without it (`400 signer_required`) — an optional-looking flag would document a call that cannot succeed |
| `brain parcel ledger [--domain <d>]` | Show the parcel crossing ledger |

## Personal assistant & compliance register (v1.28.42+)

| Command | Purpose |
|---|---|
| `brain valet add "what" --at <iso\|HH:MM\|unix>` `[--repeat none\|daily\|weekly]` `[--domain D]` | Add a valet reminder |
| `brain valet due [--now <unix>]` \| `brain valet brief` \| `brain valet consent grant\|revoke` | Due items, the brief, and consent state |
| `brain ropa list` \| `brain ropa add --activity A --controller C --processor P --lawful-basis B` `[--categories S] [--recipients S] [--retention-days N] [--security-measures S] [--transfers S]` | Records-of-processing register (read + propose an activity row) |
| `brain principal grant --name N --role plugin --domain D` `[--tools t1,t2] [--manages p1,p2] [--routes r1,r2] [--ttl-days N] [--out PATH] [--db PATH]` | Mint one **plugin principal** (M3-g, plan 27): a 0600 token file (the bearer NEVER touches stdout or the DB; the roster stores its SHA-256), a `principals` roster row, and a hash-chained audit row. The granted role must EXIST in the roles store; `plugin` ships able to do nothing beyond scoped read/write of its own rows in its own domain, and `--tools` is the ONLY widening (each name an explicit operator act, enforced by the `authorize_tool` roster arm). `--routes` names the only routes the bearer may call, spelled as in docs/api.md; an empty list or an unknown route is refused (`principal_routes_invalid`). Re-granting a name rotates it; a REVOKED name stays dead, so grant a new name instead. NO HTTP mint route exists: minting is an operator act on the machine that owns the token files |
| `brain principal revoke --name N` `[--reason R] [--db PATH]` | The kill-switch: a `revoked_principals` row (same upsert the mesh writes — latest wins) + an audit row. The minted token 401s `identity_revoked` on the next call — the live proof shape of the 2026-09-09 agent-token enforcement |
| `brain principal list` `[--db PATH]` | The roster: name, role, domain, tools, manages, routes, created, expiry, and each row's kill-switch state (`--json` for the machine envelope) |

| `brain rules insert --jurisdiction J --subject S --rule-key K --body "…" --source-ref R --revision N` [`--effective-at T`] [`--reviewed-at T`] [`--expires-at T`] [`--db PATH`] | Insert or revise ONE governance rule row (C2 G-3, plan 28 — closing C1's `the_rules_insert_door_is_missing`). A LOCAL operator act on the named DB — NO HTTP route exists (a wire writer would let any JWT-bearing principal mint jurisdiction law). One row per natural key `(jurisdiction, subject, rule_key)`: a HIGHER revision replaces the row in place; the same or lower revision is REFUSED naming both numbers, so a replay lands clean and a stale write cannot clobber fresh law. One audit row per landed act (`AuditKind::Rules`), the body riding the chain as a hash only |
| `brain rules list` [`--db PATH`] | The rules door's rows, natural-key ordered (`--json` for the machine envelope) |
| `brain plugin install <pack.tar.gz>` [`--dry-run`] [`--yes`] [`--sig PATH`] [`--db PATH`] | Verify → dry-run → import one signed DATA pack (C2 G-4, plan 28 §4): the detached minisign signature is verified against the PINNED pack key (`BRAIN_PACK_PUBKEY`, default `pack.pub` beside the data root — a SECOND key from the updater's; a pack signed by the updater key is REFUSED naming both keynums), every declaration validates against the machinery that consumes it, and DRY-RUN IS THE DEFAULT SURFACE — nothing writes without `--yes`, and the rows the dry-run prints are the rows the import lands, count for count. The import runs through the EXISTING doors in one transaction (domain bind, role upsert, the procedure door's internals, the rules door), one audit row per act, and registers the pack (id + version + blake3 hashes). Re-installing the same id+version is REFUSED; a higher version is the upgrade path. Packs are DATA — executable content is refused naming the file, and there is no code to load |
| `brain plugin list` [`--db PATH`] | The installed packs: id, version, kinds, content hashes, the import act's audit ref; a removed pack reads `removed` — history, not a live registration (`--json` for the machine envelope, `state` + `removed_at` included) |
| `brain plugin uninstall <pack-id>` [`--dry-run`] [`--yes`] [`--db PATH`] | The pack lifecycle's other half — a REGISTRATION act, never an erasure act: the register row is MARKED (`removed_at`), ONE `Plugin` audit row lands, and the imported DATA stays exactly where it is, still governed (erasing it is the doors' work: `brain source-delete`, `brain shred`). REFUSE-WHILE-LIVE, fail-closed: the act is refused while a roster principal holds a pack-upserted role (clear it: `brain principal revoke`) or the pack's profile binding stands (clear it: the profile unbind) — the refusal names what is live and the doors that clear it. An already-removed registration refuses (history, not a live registration); the re-install law resets — the SAME version installs again as a fresh decision. DRY-RUN IS THE DEFAULT SURFACE: nothing writes without `--yes`. No HTTP route — the mint refusal's posture, third time |

## Backup & restore

| Command | Purpose |
|---|---|
| `brain backup <out-path>` [`--passphrase-file PATH`] [`--format v1\|v2\|v3`] [`--allow-weak-legacy`] [`--db PATH`] | Encrypted AES-256-GCM backup (checksummed, excludes secrets; v3 is the current format — header bytes are GCM AAD). The DB is `--db`, else `BRAIN_DB_PATH`, else the default; it is not a positional. A passphrase is required. Writing `--format v1` additionally requires `--allow-weak-legacy` (v1's unsalted fast KDF + deterministic nonce are offline-brute-forceable); v1/v2 files remain readable with no flag. |
| `brain restore <in-path>` [`--passphrase-file PATH`] [`--force`] [`--yes`] [`--allow-chainless`] [`--db PATH`] | Restore from an encrypted backup. Always prompts unless `--yes` (`--force` skips only the liveness probe, never the human gate). A chain-less image (no `audit_events` table) REFUSES without `--allow-chainless`; the flag restores with a loud disclosure. Legacy-epoch (unkeyed) chains are marked `forgeable: true` until the operator re-anchors the chain (`brain-server --re-audit` — the SERVER binary's offline mode, not a `brain` flag). |

## Warm standby (v1.28.61)

Warm, never hot: the shipper is an operator-run process (launchd/systemd —
see deployment.md), NOT a server thread, and promote is a rehearsed manual
step. There is NO hot failover and NO RPO=0 claim anywhere.

| Command | Purpose |
|---|---|
| `brain standby start --to <dir>` `[--interval-secs 30]` `[--passphrase-file PATH]` `[--db PATH]` | Long-running shipper: per cycle a PASSIVE wal_checkpoint, then the encrypted base via the backup v3 writer, the WAL chunk (same v3 encryption — no plaintext at rest), and the signed manifest (written last). An interrupted cycle self-heals on the next one. |
| `brain standby ship --to <dir>` `[--passphrase-file PATH]` `[--db PATH]` | ONE ship cycle then exit — the timer/CronJob form (an operator scheduler owns the cadence; the binary never loops). Same per-cycle order as `start`, cycle numbering resumes an interrupted sequence. |
| `brain standby status [--to <dir>]` | Integrity self-check of the follower: verifies the manifest's Ed25519 signature and recomputes artifact hashes — any tamper or torn cycle FAILS (exit 1). Prints cycle, age, cycles behind, and `rpo_max = interval + checkpoint lag`. |
| `brain standby promote-check --from <dir>` `[--passphrase-file PATH]` `[--expected-signer DID]` `[--db PATH]` | THE DRILL: restores the follower into a temp dir (the shipped restore path), replays the WAL chunk, runs `PRAGMA integrity_check`, and prints measured RTO plus computed RPO. Exit code gates. `--db` names the store the follower was shipped from: its audit key is loaded, the store is not opened. |

| `brain disproof` [`--claim-id ID`] [`--db PATH`] | Evaluates every claim's stored **disproof condition** against the claim's own subject and reports the **three** states: `satisfied` (the named disproof was NOT observed — these stand), `REFUTED` (it WAS observed — these do **NOT** stand, and are listed by id), and `no verdict` (a prose condition, or a claim predating the field — **never green**). The three are counted separately on purpose: a single "ok" number would make a prose condition read as a pass. |
| `brain disproof` (posture) | **Writes nothing.** No `status` is set, nothing is demoted, nothing is ratified — a sweep that wrote its own verdicts back would be a promotion path, and promotion is disabled. Run it **on a cadence from cron**: a shipper inside the server it falsifies is a correlated failure. A sweep over zero claims says so explicitly, because an empty denominator is not a clean bill of health. |

## Routing (operator-run, writes nothing)

`brain route` is the operator-run entry point to the routing seam. It is a verb and not
a route because routing has no cadence: nothing polls for a routing decision, and a
shipper inside the server it measures is a correlated failure. It runs in the operator's
own process on the operator's own filesystem access, writes nothing, and needs no
credential — the trust boundary is the operator's.

| Command | Purpose |
|---|---|
| `brain route --domain D --class LABEL` [`--queue Q`] [`--confidence N`] [`--db PATH`] | Routes ONE case and prints the receipt: the queue it went to, whether it escalated, and the declared vocabulary it was routed against. The queue routes **only if the taxonomy has declared it** — an undeclared queue escalates to a human, and so does every case in a domain that has declared nothing. That is the anti-invention law made visible: the seam holds **no class→queue table of its own**, so a queue becomes routable when something declares it. |
| `brain route --class human_unmeasured` (and any unrecognised label) | **REFUSED, exit 2.** `--class` must be a label the classifier emits. An unrecognised label is *no class* — never a default. Routing a case under a class the classifier did not emit is routing on nothing, and silently defaulting would make that invisible. |
| `brain route --confidence N` | Accepted and **DISCARDED**, and the receipt says so. Confidence is a quality signal; whether a destination exists is a fact about the declared vocabulary. No number, however high, can make an undeclared destination declared. |

## Evidence & physical erasure (v1.28.91)

| Command | Purpose |
|---|---|
| `brain anchor` [`--db PATH`] | Prints the deterministic state fingerprint (audit chain head + knowledge content census + row counts) — record the line OFF-HOST (paper, password manager, second machine). Read-only, audited by nothing on purpose: the anchor's own audit row would move the chain head it just fingerprinted; the off-host copy IS the evidence. Run per domain DB. |
| `brain anchor --verify "<recorded line>"` [`--db PATH`] | Recomputes and diffs against a recorded line. ANY state change since the record trips it — legitimate writes too (the audit chain explains those); what it uniquely catches is a moved knowledge census on a chain that still verifies: business-row tamper behind the chain, the class no in-tree verifier detected (seventh pass, R7-08). |
| `brain census` [`--db PATH`] | The **drift census**: re-scores the FROZEN gold corpus and diffs every cell against the committed baseline (`evals/R57_DRIFT_BASELINE.json`) under ONE global tolerance (500 units of 10000). A breach writes a hash-chained `findings` row (`source=drift_census`) and **exits non-zero**; a clean pass writes nothing at all and exits 0. Externally cron-driven on purpose — there is NO in-process scheduler, because a shipper running inside the server it measures is a correlated failure. A cell with no baseline is **reported loudly** (the unbaselined/orphaned counts print with their names) — honest ceiling: only a tolerance breach changes the exit code today; the library's own `is_clean` law (`breaches == 0 && unbaselined == 0 && orphaned == 0`) is stricter than the CLI gate, so read the printed counts, not just the exit code. |
| `brain census --print-baseline` | Emits the measured vector in the committed baseline's exact shape. Re-anchoring is a **deliberate, diffable act**: commit the result with a message saying WHY the scores moved. A baseline that drifts without a reason in the log is a census that has stopped measuring. Needs no database. |
| `brain shred [--db PATH] --yes` | The operator-invoked physical residue drop after a logical purge. `--yes` is REQUIRED (there is no interactive prompt — the refusal without it is deliberate); `--db` is optional and defaults to `BRAIN_DB_PATH`/the default DB. Steps: `secure_delete=ON` (readback asserted) → `wal_checkpoint(TRUNCATE)` → `VACUUM` (rebuild from live pages only) → `wal_checkpoint(TRUNCATE)` → `integrity_check`, evidenced by one hash-chained `forget` audit row. Freelist reads back 0. Does NOT touch filesystem copies, `<db>.bak` snapshots, standby follower chunks, or SSD wear-leveling — printed on every run. Run per domain DB, ideally in a quiet moment (VACUUM holds the writer). |

## Code index (C0)

The per-repo code index substrate: schema + tree-sitter parse + symbol chunks + lexical/vector tables, incremental by content hash. **M2 landed the index's first consumer**: the GDL Triage phase appends span-cited, gate-verified code hits to its candidates when `BRAIN_CODE_INDEX_ROOT` names a repo that has an index (additive-optional — unset, or no index there, and Triage behaves exactly as before). Still no route, no wire change, and no token-reduction claim (M2 records bundle-token estimates as measurements, not savings). The index lives in one file per repo (`<root>/.brain-code-index.db`, `--index` overrides); the crate that owns it loads no model and makes no network call — the embedding profile's model arrives through a port the kernel fills.

| Command | Purpose |
|---|---|
| `brain code-index ingest <repo-root> [--index PATH] [--profile NAME]` | Build (or incrementally refresh) the code index: reparses exactly the files whose content hash moved (never mtime); a same-commit re-ingest writes zero data rows. Prints the store counts, the per-extension coverage table (what is counted but never parsed is named — `.svelte` counted, not skipped), and errors are counted not hidden. A profile change refuses until rebuilt, naming both profiles. Proof: `time brain code-index ingest .` twice — the second run says `unchanged, 0 files moved` |
| `brain code-index status <repo-root> [--index PATH]` | What the index holds: the indexed commit vs HEAD, `index_version`, embed dim/profile, store counts, and the coverage table — and **`fresh` or `stale` decided by the commit alone, never by mtime** (stale = HEAD ≠ the indexed commit). Proof: `brain code-index status .` after a commit moves HEAD |
| `brain code-index recall <repo-root> [--index PATH] [--misses] [--vec] [--consumer] [--depth N]` | The frozen 46-question set (SHA-256-pinned in the crate; a changed set fails the build) through the three lexical control arms — file BM25 / chunk+symbol / RRF-fused — recall@1/5/10 file level, recall@10 symbol level, each split by `has_identifier`, the set's hash printed beside the table. The measured floor at C0 (brain-server at `1919ca34`: 827 files, 71,604 chunks): recall@5 = 0.652 — re-verified 2026-11-30 on the same tree byte-identical (the arms' code is bit-stable; the tree moved). `--misses` names every entry any arm failed to fully recall. The BASELINE — no vector result may ever be quoted without it. M1's `--vec` adds the fourth arm `fused+vec` (dense KNN over the chunk vectors RRF-fused with the two lexical arms; the query embedder arrives through the Encoder port and REFUSES a profile/dim mismatch with the index — P-5), prints per-query wall p50/p95 (the embed leg reported separately) and the A-6 paired sign verdict with its four guards (recall@1/@5, both strata). M2's `--consumer` rides the frozen 46 through the Triage provider's exact retrieval entry (the M2 consumer — lexical + graph only, the dense arms never consulted) beside the baseline: the Δ-vs-harness table (the gate: recall@5 within one entry-mean step, |Δ| ≤ 1/46 ≈ 0.022), bundle-token p50/p95 (estimates, no reduction claim), per-query wall, and the span refusals; `--vec` and `--consumer` refuse each other. `--depth N` names the candidate-list depth (A-7's one exposed retrieval parameter; absent = the frozen baseline's own depth 10) |
| `brain coder run --objective TEXT --workdir DIR --db PATH [--max-turns N]` | RP6: ONE governed coding task end-to-end through the executor seam — the scripted provider (RP6 ships `scripted` only; the live provider is RP7's named act), the rooted workspace seam, the crate's turn loop; the run's lifecycle and each tool effect audit through the WorkflowHost at `--db` (REQUIRED — the ungoverned dev loop is not a shipping shape). A1–A7 pinned; the verdict stays with `brain-executor-core` |
| `brain coder print --objective TEXT --workdir DIR --db PATH [--max-turns N] [--mode text\|json] [--write] [--exec] [--live --wire NAME --base-url URL --model ID [--api-key-file PATH]]` | RP7: the headless one-shot. It follows the crate's print contract (final text on stdout; `--mode json` streams the event vocabulary one JSON line each; exit 0 completed, 78 context overflow (the admission-refused compact), 1 otherwise). `--db` REQUIRED; every tool effect audits through the WorkflowHost, and a row that cannot be written fails the command (in text mode only the end row is written). The run stops at a one-hour wall cap (`wall_cap`). `--write`/`--exec` widen the envelope EXPLICITLY (fail-closed default: reads only); `--live` (rp8-replan W2) streams the NAMED wire through `provider_wire`: the crate encodes the body and translates the response, the kernel's screened, DNS-pinned transport carries the bytes as they arrive (no buffering); the request goes to `--base-url` + the wire's route (`/responses`, `/chat/completions`, `/messages`, and for `ollama-chat` and `pi-native` the server-root routes `/api/chat` and `/v1/pi/stream`, so their `--base-url` carries no `/v1`). All five wires encode (W4), each under its local-profile defaults: the completions body collapses system prompts into one message and sends `max_tokens` with `stream_options.include_usage`; the messages body sends no `cache_control` and no `tool_choice`, and replays only signed thinking and redacted blocks; the ollama-chat body sends one system message per prompt, the cap as `options.num_predict`, the sampling temperature in `options` too, no `think` and no `tool_choice` (Ollama has none), streams NDJSON back, and pauses rather than runs a tool call that a `length` stop or incomplete JSON arguments may have cut. The pi-native body is gjc's canonical Context (`modelId`, `context.systemPrompt`/`messages`/`tools`, `options.maxTokens` and `options.temperature`); the wire is a model proxy, so tools ride as definitions only and every call comes back to this loop to run; a call flagged `incompleteArguments` or a `length` stop pauses the turn. The endpoint screen is the production posture: https and a publicly routable address only. With `BRAIN_PROVIDER_LOCAL_PROFILE=1` (W3, the A-RP2 named act) a loopback IP literal is also admitted (`127.0.0.0/8` or `[::1]`, http or https, never a name), pinned with no DNS lookup and announced on stderr; every other URL meets the production screen unchanged. `--api-key-file` is an owner-only (0600/0400) one-line file. The `BRAIN_GDL_PROVIDER_*` env profile no longer feeds this command; without `--live` the scripted provider answers |
| `brain coder run` envelope note (RP7) | the executor's registry is Tier 1: read/glob/find/grep (shared) + `write`/`edit` through the RP4 engine (exclusive; D-7's ambiguous-match and no-op refusals ride their diagnostics) + the kernel's mediated `exec` def (argv-only; the operator allowlist its trust anchor; an envelope without `exec` refuses at the tool's first line) |
| `brain coder bench --corpus PATH --db PATH [--arm scripted\|live\|gjc\|control] [--wire NAME --base-url URL --model ID [--api-key-file PATH]] [--worktrees DIR --target-dir DIR --check-cap-secs N --node-modules DIR]` | RP8: the preregistered bench runner — drives the executor seam per corpus task, scores the metrics per the preregistration (`docs/coder/bench/RP8_PREREGISTRATION_2026-11-30.md`), recounts the counters. `scripted` replays each task's pinned reference diff (machinery validation, not model capability). `live` (rp8-replan W7) runs the native loop over the named wire, screened exactly as `coder print --live`. `gjc` runs the second body at `BRAIN_GJC_PATH` (else beside `brain`), `--model` passed to gjc; a call to a tool outside the envelope that gjc refuses is counted and the third ends the task (`unoffered_tools`); one that ran ends the task as a counted gate bypass. On a corpus row without a `check` spec, `live` and `gjc` record compile@1/test@1 as not measured (the workspace holds the touched files only). A corpus row with a `check` spec (rp8-replan P6) runs in a full git worktree at its parent commit (`--worktrees`, default under the temp dir); after the run the runner applies the hidden tests and runs the checker (cargo with a shared `--target-dir`, or svelte-check plus vitest over a copy of `--node-modules` (a clone on macOS), default the repo's `shell/node_modules`; a TS task refuses when it is absent), each command under `--check-cap-secs` (default 1800), and scores compile@1, test@1 and resolve@1 on the final tree whatever the end reason. `control` runs the control rows only: the untouched start must fail every FAIL_TO_PASS test and the reference must pass them twice. Each arm refuses the other arms' flags; the T1 arm stays preregistered UNAVAILABLE; --db REQUIRED, every task audits |
| `brain entity-collisions --db PATH [--limit N]` | graph S4: the same-name entity collision report — READ-ONLY, `--db` REQUIRED and must be a COPY (drills never touch the served store); entities whose edges reach ≥ 2 distinct domains, ranked by source spread, up to five sanitized evidence titles each; decides nothing — the report is read (`docs/graph/S4_COLLISION_REPORT_2026-11-30.md`) |
| `brain scaffold-bench --repo-root DIR --scaffold-id N --corpus-hash H [--split dev\|held-out] [--held-out-file PATH] [--index PATH] [--commit SHA] [--depth N]` | SI1: the local bench runner in A-3's shape; the CLI COMPUTES the recall run over the split and POSTS it to `/workflow/scaffolds/bench-runs` (the route records and recomputes the digest). `dev` = the embedded frozen 46; `held-out` = the operator's file OUTSIDE any work tree, and an in-tree file is refused `split_not_held_out` (a bench the repo can edit is a bench the repo can pass) |

## Examples

```bash
# Health + stats
brain status

# Structured recall with lexical control
brain query "blueberry alternative" --phrase "antioxidant" --exclude "smoothie" --k 5

# Explain why results were chosen
brain explain "blueberry alternative"

# Ingest a whole vault directory (dry-run first, then for real)
brain ingest-dir ~/notes/health --dry-run
brain ingest-dir ~/notes/health

# Check the memory for duplicates and conflicts
brain check-consistency

# Verify row-level governance integrity (owner/scope/domain tamper-evidence)
brain verify-governance

# Seed the policy-anchor registry from the corpus's manifest (hash-verifies held text)
brain policy-anchor seed --manifest ANCHORS.json --corpus-root ph-ai-policies

# The quarter question, deterministically
brain policy-anchor verify --as-of 2026-06-30

# May this pack activate? (exit 0 yes; exit 2 refused, naming every blocker)
brain policy-anchor gate --pack gov.education

# Back up the database (passphrase via file; DB path from BRAIN_DB_PATH)
brain backup ~/backups/brain-$(date +%F).enc --passphrase-file ~/.config/brain-server/backup.pass
```

## Next steps

- **[API Reference](./api.md)** — the same surface over HTTP.
- **[Quickstart](./quickstart.md)** — a working end-to-end example.
