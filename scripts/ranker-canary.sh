#!/usr/bin/env bash
# scripts/ranker-canary.sh — the ranker bump gate (the 2026-12-09 re-cut).
#
# Runs the real recall shape against a COPY of the served store, on a TEST
# port, and refuses on regression. Required before tagging any release whose
# Cargo.lock moved ort / fastembed / model2vec-rs / rusqlite (see
# .agents/skills/release/SKILL.md), and ad hoc at any time:
#
#   cargo build --release --features bench,migrate,rerank-tier,compliance-pack \
#     --bin brain-server
#   scripts/ranker-canary.sh
#
# Assertions (thresholds are STARTING values, calibrated from the 2026-12-08
# incident record; they tighten with data, they never loosen to green — the
# script prints the actuals so the operator can re-derive them):
#   1. recall wall-clock p95 < 4.5 s   (half the 8 s cap; observed 2.7 s on
#      the restored stack)
#   2. HTTP 200 on every call — zero 503 recall_unavailable
#   3. telemetry.vec_candidates > 0 on every query  (the embedding-space
#      tripwire: a dep bump that moves the space returns 0 silently)
#   4. telemetry.rerank_ms < 3000 ms on every query
#   5. peak RSS < 3.0 GB (sampled every 200 ms; the balloon signature was
#      an 8.7 GB footprint / 25.8 GB peak)
#   6. zero CoreML / Espresso / ANEservices frames in a MID-RUN `sample` of
#      the server process (the incident sample carried 138 CoreML frames)
#
# LAWS this script obeys:
#   - it NEVER touches the served store (sqlite3 .backup to a work dir) and
#     NEVER binds the served port (127.0.0.1:8799);
#   - it NEVER echoes the auth token (the token file is read directly into
#     the request header inside the workload process; nothing prints it);
#   - the boot env shape comes from the deployment's launchd plist — the
#     plist env var is BIND_PORT, not BRAIN_PORT;
#   - the run record lands under scratch/ (ephemeral, not committed).

set -euo pipefail

REPO="$(cd "$(dirname "$0")/.." && pwd)"
BIN="$REPO/target/release/brain-server"
PLIST="$HOME/Library/LaunchAgents/com.brain.server.plist"
HOST="127.0.0.1"
PORT="8799"
BASE="http://$HOST:$PORT"
LIMIT=12
REPS=3
P95_CAP_MS=4500
RERANK_CAP_MS=3000
RSS_CAP_KB=$((3 * 1024 * 1024))   # 3.0 GB, in the KB units `ps -o rss` prints
READY_TIMEOUT_SECS=120

log()  { printf '>> %s\n' "$*"; }
ok()   { printf 'OK  %s\n' "$*"; }
die()  { printf 'ERR %s\n' "$*" >&2; exit 1; }

[[ -x "$BIN" ]] || die "no release binary at $BIN — build first with the install-service feature set:
  cargo build --release --features bench,migrate,rerank-tier,compliance-pack --bin brain-server"
[[ -f "$PLIST" ]] || die "plist not found: $PLIST"
command -v sqlite3 >/dev/null || die "sqlite3 not found"
command -v plutil >/dev/null || die "plutil not found"
command -v /usr/bin/python3 >/dev/null || die "/usr/bin/python3 not found"

mkdir -p "$REPO/scratch"
WORK="$(mktemp -d "$REPO/scratch/ranker-canary.XXXXXX")"
RECORD="$REPO/scratch/ranker-canary-$(date +%Y%m%d-%H%M%S).txt"
BOOT_LOG="$WORK/boot.log"
RESULTS="$WORK/calls.jsonl"
EP_SAMPLE="$WORK/ep-sample.txt"
RSS_PEAK="$WORK/rss_peak.txt"
MID_MARKER="$WORK/mid.marker"
MID_DONE="$WORK/mid.done"

kill_server() { kill "${SERVER_PID:-0}" 2>/dev/null || true; wait "${SERVER_PID:-0}" 2>/dev/null || true; }
trap kill_server EXIT

log "reading the deployment env shape from the plist"
plutil -convert json -o "$WORK/plist.json" "$PLIST"
SERVED_DB="$(/usr/bin/python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["EnvironmentVariables"]["BRAIN_DB_PATH"])' "$WORK/plist.json")"
TOKEN_FILE="$(/usr/bin/python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["EnvironmentVariables"]["AUTH_TOKEN_FILE"])' "$WORK/plist.json")"
[[ -f "$SERVED_DB" ]] || die "served store not found: $SERVED_DB"
[[ -f "$TOKEN_FILE" ]] || die "auth token file not found: $TOKEN_FILE"

log "snapshotting the served store (online backup — the served store is never touched)"
sqlite3 "$SERVED_DB" ".backup '$WORK/brain.db'"
[[ -f "$WORK/brain.db" ]] || die "store snapshot failed"

# The env the server boots with: the plist's set, minus the two overrides.
# BIND_PORT (the plist's name — NOT BRAIN_PORT) is the TEST port. One env
# var per line; the array expansion below preserves values with spaces.
/usr/bin/python3 - "$WORK/plist.json" "$WORK/brain.db" "$PORT" > "$WORK/server.env" <<'PY'
import json, sys
plist_path, store_copy, port = sys.argv[1], sys.argv[2], sys.argv[3]
env = json.load(open(plist_path))["EnvironmentVariables"]
env.pop("BIND_PORT", None)
env.pop("BRAIN_DB_PATH", None)
env["BIND_HOST"] = "127.0.0.1"
env["BIND_PORT"] = port
env["BRAIN_DB_PATH"] = store_copy
for k, v in env.items():
    print(f"{k}={v}")
PY

log "booting the freshly built binary on $BASE (store copy: $WORK/brain.db)"
declare -a env_args=()
while IFS= read -r line; do env_args+=("$line"); done < "$WORK/server.env"
env -i HOME="$HOME" USER="$(id -un)" TMPDIR="${TMPDIR:-/tmp}" \
  PATH="/usr/bin:/bin:/usr/sbin:/sbin:/usr/local/bin" \
  "${env_args[@]}" "$REPO/scripts/in-scratch.sh" "$WORK" "$PORT" "$BIN" >"$BOOT_LOG" 2>&1 &
SERVER_PID=$!

healthy=0
for _ in $(seq 1 $((READY_TIMEOUT_SECS * 2))); do
  if ! kill -0 "$SERVER_PID" 2>/dev/null; then
    tail -20 "$BOOT_LOG" >&2 || true
    die "server exited during boot — see the boot log above"
  fi
  if curl -sf -m 2 "$BASE/health" >/dev/null 2>&1; then healthy=1; break; fi
  sleep 0.5
done
[[ "$healthy" = 1 ]] || { tail -20 "$BOOT_LOG" >&2 || true; die "server never became healthy in ${READY_TIMEOUT_SECS}s"; }

grep -q "rerank tier warm at boot" "$BOOT_LOG" \
  || die "the boot log never said 'rerank tier warm at boot' — the canary needs the armed tier (MODEL_PROFILE comes from the plist)"
grep -q "auto_device=PreferCPU" "$BOOT_LOG" \
  || die "the boot log never named the CPU pin (auto_device=PreferCPU) — the reranker's load line must carry it"

# ── the RSS sampler: every 200 ms while the workload runs ───────────────────
(
  peak=0
  while kill -0 "$SERVER_PID" 2>/dev/null; do
    rss="$(ps -o rss= -p "$SERVER_PID" 2>/dev/null | tr -d ' ' || true)"
    if [[ -z "$rss" ]]; then break; fi
    if (( rss > peak )); then peak="$rss"; printf '%s' "$peak" > "$RSS_PEAK"; fi
    sleep 0.2
  done
) &
SAMPLER_PID=$!

# ── the workload: 5 fixed house-shape queries × $REPS reps ──────────────────
# Runs in the background so the shell can service the MID-RUN execution-
# provider sample (assertion 6): the workload pauses at the second query's
# second rep — sessions hot — until the shell has sampled and touched
# $MID_DONE. The token is read INSIDE the workload process and used only as
# a header value; nothing ever prints it.
/usr/bin/python3 - "$BASE" "$TOKEN_FILE" "$RESULTS" "$LIMIT" "$REPS" \
  "$MID_MARKER" "$MID_DONE" <<'PY' >"$WORK/workload.log" 2>&1 &
import json, os, sys, time, urllib.error, urllib.request

base, token_file, results_path = sys.argv[1], sys.argv[2], sys.argv[3]
limit, reps = int(sys.argv[4]), int(sys.argv[5])
mid_marker, mid_done = sys.argv[6], sys.argv[7]

queries = [
    "what did we decide about the release",
    "how does recall handle timeouts",
    "the deployment steps for the service",
    "what changed in the last round",
    "the rerank tier decision",
]

# The token is read here and used only as a header value; it is never
# printed, logged, or echoed. The token file may carry a MULTI-token set
# (whitespace-separated — the server's auth middleware splits the same way),
# so take the first; the raw file content would smuggle a newline into the
# header (urllib refuses it, curl splits it — both fail the call).
with open(token_file) as f:
    token = f.read().split()[0]

mid_index = reps + 2  # the second query's second rep — sessions hot
out = open(results_path, "w")

for qi, q in enumerate(queries):
    for rep in range(1, reps + 1):
        call_index = qi * reps + rep
        if call_index == mid_index:
            out.flush()
            open(mid_marker, "w").close()
            while not os.path.exists(mid_done):
                time.sleep(0.1)  # the shell samples EP frames NOW (assertion 6)
        body = json.dumps({"query": q, "limit": limit, "provenance": True}).encode()
        req = urllib.request.Request(
            base + "/recall",
            data=body,
            headers={
                "Content-Type": "application/json",
                "Authorization": f"Bearer {token}",
            },
            method="POST",
        )
        start = time.monotonic()
        status, payload = None, None
        try:
            with urllib.request.urlopen(req, timeout=30) as resp:
                status = resp.status
                payload = json.loads(resp.read().decode())
        except urllib.error.HTTPError as e:
            status = e.code
            try:
                payload = json.loads(e.read().decode())
            except Exception:
                payload = None
        except Exception:
            payload = None
            status = 0
        wall_ms = round((time.monotonic() - start) * 1000.0)
        tel = (payload or {}).get("telemetry") or {}
        out.write(json.dumps({
            "query": q,
            "call_index": call_index,
            "status": status,
            "wall_ms": wall_ms,
            "vec_candidates": tel.get("vec_candidates"),
            "rerank_ms": tel.get("rerank_ms"),
            "error_body": (payload or {}).get("error") or (payload or {}).get("message"),
        }) + "\n")
out.close()
PY
WORKLOAD_PID=$!

sampled=0
while kill -0 "$WORKLOAD_PID" 2>/dev/null; do
  if [[ "$sampled" = 0 && -f "$MID_MARKER" ]]; then
    sampled=1
    sample "$SERVER_PID" 2 -file "$EP_SAMPLE" >/dev/null 2>&1 || true
    touch "$MID_DONE"
  fi
  sleep 0.2
done
wait "$WORKLOAD_PID" || { cat "$WORK/workload.log" >&2 || true; die "the workload process failed"; }
[[ "$sampled" = 1 ]] || die "the workload never reached its mid-run marker — no EP sample was taken"

kill "$SAMPLER_PID" 2>/dev/null || true
wait "$SAMPLER_PID" 2>/dev/null || true

# ── the verdicts ────────────────────────────────────────────────────────────
set +e
/usr/bin/python3 - "$RESULTS" "$RSS_PEAK" "$EP_SAMPLE" \
  "$P95_CAP_MS" "$RERANK_CAP_MS" "$RSS_CAP_KB" <<'PY' | tee "$RECORD"
import json, math, re, sys

results_path, rss_path, ep_path, p95_cap, rerank_cap, rss_cap = sys.argv[1:7]
p95_cap, rerank_cap, rss_cap = int(p95_cap), int(rerank_cap), int(rss_cap)

calls = [json.loads(l) for l in open(results_path) if l.strip()]
failures = []

non200 = [c for c in calls if c.get("status") != 200]
if non200:
    failures.append(
        f"assertion 2 (HTTP 200 on every call, zero 503 recall_unavailable): "
        f"{len(non200)}/{len(calls)} non-200, first: {json.dumps(non200[0])[:300]}")

zero_vec = [c for c in calls if c.get("status") == 200 and not c.get("vec_candidates")]
if zero_vec:
    failures.append(
        f"assertion 3 (vec_candidates > 0 on every query): {len(zero_vec)} zero-candidate "
        f"call(s) — the embedding space moved under the store; run POST /reindex as Admin, "
        f"first: {json.dumps(zero_vec[0])[:300]}")

slow = [c for c in calls if c.get("status") == 200 and (c.get("rerank_ms") or 0) >= rerank_cap]
if slow:
    worst = max((c.get("rerank_ms") or 0) for c in calls)
    failures.append(
        f"assertion 4 (rerank_ms < {rerank_cap} ms on every query): max rerank_ms={worst}, "
        f"first: {json.dumps(slow[0])[:300]}")

walls = sorted(c["wall_ms"] for c in calls)
p95 = None
if walls:
    p95 = walls[max(0, math.ceil(0.95 * len(walls)) - 1)]
    if p95 >= p95_cap:
        failures.append(
            f"assertion 1 (recall wall p95 < {p95_cap} ms): p95={p95} ms over {len(walls)} calls "
            f"(min={walls[0]}, max={walls[-1]}) — the recall cap is blowing again")

peak = 0
try:
    peak = int(open(rss_path).read().strip() or 0)
except FileNotFoundError:
    failures.append("assertion 5 (peak RSS): the sampler produced no reading")
if peak >= rss_cap:
    failures.append(
        f"assertion 5 (peak RSS < {rss_cap} KB = 3.0 GB): peak={peak} KB "
        f"({peak / 1048576:.2f} GB) — the memory-balloon signature")

frames = None
try:
    sample_text = open(ep_path).read()
    # Count EXECUTION frames, not the binary-image list: the prebuilt ONNX
    # Runtime links the CoreML/Espresso/ANE frameworks, so they appear in
    # every process's "Binary Images" section regardless of policy. The
    # incident signature was FRAMES (138 in thread backtraces) — the call
    # graph — so the image list (everything from the "Binary Images" line
    # on) is excluded before the grep.
    if "Binary Images" in sample_text:
        sample_text = sample_text.split("Binary Images")[0]
    frames = len(re.findall(r"CoreML|Espresso|ANEservices", sample_text, re.IGNORECASE))
except FileNotFoundError:
    failures.append("assertion 6 (EP sample): no sample file was produced")
if frames is not None and frames > 0:
    failures.append(
        f"assertion 6 (zero CoreML/Espresso/ANEservices frames in the mid-run sample): "
        f"{frames} matches — an execution provider registered on the ONNX sessions")

actuals = {
    "calls": len(calls),
    "p95_ms": p95,
    "wall_min_ms": walls[0] if walls else None,
    "wall_max_ms": walls[-1] if walls else None,
    "max_rerank_ms": max((c.get("rerank_ms") or 0 for c in calls), default=None),
    "min_vec_candidates": min((c.get("vec_candidates") or 0 for c in calls), default=None),
    "peak_rss_gb": round(peak / 1048576, 3) if peak else None,
    "ep_frames": frames,
}
header = "CANARY GREEN — all assertions passed, actuals:" if not failures else "CANARY RED:"
lines = [header] + [f"  - {f}" for f in failures] + ["  actuals: " + json.dumps(actuals)]
print("\n".join(lines))
sys.exit(1 if failures else 0)
PY
verdict=${PIPESTATUS[0]}
if [[ "$verdict" = 0 ]]; then
  ok "canary green — record: $RECORD (work dir: $WORK)"
else
  log "canary RED — record: $RECORD (work dir: $WORK keeps the boot log, sample, and per-call JSONL)"
fi
exit "$verdict"
