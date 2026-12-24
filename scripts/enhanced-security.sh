#!/usr/bin/env bash
# usage: enhanced-security.sh apply --app APP --sign IDENTITY --evidence DOC [--measuring]
#        enhanced-security.sh entitlements --app APP [--evidence DOC]
#        enhanced-security.sh measure --baseline APP --variant APP --host USER@HOST --out DOC [--program NAME]
#        enhanced-security.sh verdict --evidence DOC
set -euo pipefail

PROGRAMS=(brain-server brain-afm shell-vision shell-talk brain-shell)
RUNS=5
WORK="$(mktemp -d)"
REMOTE=""
HOST=""

refuse() {
	echo "$1: $2" >&2
	exit 1
}

usage() {
	sed -n '2,5s/^# //p' "$0" >&2
	exit 2
}

on_host() { ssh -o BatchMode=yes "$HOST" "$@"; }

clean_up() {
	if [[ -n "$REMOTE" ]]; then
		on_host "rm -rf ${REMOTE:?}" </dev/null || echo "left on $HOST: $REMOTE" >&2
	fi
	rm -rf "${WORK:?}"
}
trap clean_up EXIT

place() {
	case "$1" in
		brain-afm) echo Contents/Helpers/brain-afm.app/Contents/MacOS/brain-afm ;;
		*) echo "Contents/MacOS/$1" ;;
	esac
}

signed_as() {
	case "$1" in
		brain-shell) echo "$APP" ;;
		brain-afm) echo "$APP/Contents/Helpers/brain-afm.app" ;;
		*) echo "$APP/Contents/MacOS/$1" ;;
	esac
}

ledger() {
	python3 -I - "$@" <<'PY'
import datetime, json, os, plistlib, re, statistics, sys

HARDENED = "com.apple.security.hardened-process"
KEYS = {
    HARDENED: True,
    HARDENED + ".enhanced-security-version-string": "2",
    HARDENED + ".platform-restrictions-string": "2",
    HARDENED + ".dyld-ro": True,
}
TIME_BOUND, MEMORY_BOUND, STEADY = 1.10, 1.25, 1.05


def entitlements(path):
    data = open(path, "rb").read()
    return plistlib.loads(data) if data.strip() else {}


def cells(line):
    return [cell.strip() for cell in line.strip().strip("|").split("|")]


def rows(path):
    table = {}
    for line in open(path, encoding="utf8"):
        if re.match(r"\| [a-z]+-[a-z]+ \|", line):
            row = cells(line)
            if len(row) != 10 or row[0] in table:
                sys.exit(f"enhanced_security_unreadable: {line.strip()}")
            table[row[0]] = row
    return table


def number(cell):
    return float(cell) if re.fullmatch(r"\d+(\.\d+)?", cell) and float(cell) > 0 else None


def judged(row):
    if number(row[1]) and row[2].startswith("died: "):
        return "left out: " + row[2]
    values = [number(row[at]) for at in (1, 2, 4, 5)]
    if None in values:
        return "not measured"
    time, memory = values[1] / values[0], values[3] / values[2]
    if time <= TIME_BOUND and memory <= MEMORY_BOUND:
        return "keeps"
    return f"left out: time {time:.3f}, memory {memory:.3f}"


def keeps(row):
    return bool(row) and row[9] == "keeps" == judged(row)


def rewrite(path, change):
    lines = open(path, encoding="utf8").read().splitlines(keepends=True)
    for at, line in enumerate(lines):
        if re.match(r"\| [a-z]+-[a-z]+ \|", line):
            row = change(cells(line))
            lines[at] = "| " + " | ".join(row) + " |\n"
    open(path, "w", encoding="utf8").write("".join(lines))


def add(source, target):
    held = entitlements(source)
    held.update(KEYS)
    with open(target, "wb") as out:
        plistlib.dump(held, out)


def carried(evidence, *sources):
    table = rows(evidence) if evidence else {}
    refused = []
    for source in sources:
        program = os.path.basename(source)
        held = {k: v for k, v in entitlements(source).items() if "hardened-process" in k}
        print(f"{program}: " + (", ".join(f"{k}={v}" for k, v in sorted(held.items())) or "none of the keys"))
        row = table.get(program)
        if evidence and held != (KEYS if keeps(row) else {}):
            verdict = f"its row says {row[9]}, its numbers say {judged(row)}" if row else "it has no row"
            refused.append(f"enhanced_security_unmeasured: {program} carries {len(held)} such keys; {verdict}")
    if refused:
        sys.exit("\n".join(refused))


def lived(program, runs):
    lines = open(runs, encoding="utf8").read().splitlines()
    died = next((line for line in lines if line.startswith("died: ")), None)
    if died:
        sys.exit(f"enhanced_security_baseline_died: {program} without the keys {died}")
    return [line.split() for line in lines]


def steady(program, runs):
    times = [float(seconds) for seconds, _ in lived(program, runs)]
    if max(times) > min(times) * STEADY:
        sys.exit(f"enhanced_security_unsteady: {program} took {min(times)} s and {max(times)} s with the same build")


def write(path, program, commit, baseline, variant):
    def middle(pairs):
        return (statistics.median(float(s) for s, _ in pairs),
                statistics.median(int(b) for _, b in pairs) / 1048576)

    t1, m1 = middle(lived(program, baseline))
    lines = open(variant, encoding="utf8").read().splitlines()
    died = next((line for line in lines if line.startswith("died: ")), None)
    t2, m2 = (died, None) if died else middle([line.split() for line in lines])
    new = [program, f"{t1:.2f}", t2 if m2 is None else f"{t2:.2f}", "-" if m2 is None else f"{t2 / t1:.3f}",
           f"{m1:.1f}", "-" if m2 is None else f"{m2:.1f}", "-" if m2 is None else f"{m2 / m1:.3f}",
           datetime.date.today().isoformat(), commit, "not judged"]
    if program not in rows(path):
        sys.exit(f"enhanced_security_unreadable: {path} has no row for {program}")
    rewrite(path, lambda row: new if row[0] == program else row)


def frame(report):
    text = open(report, encoding="utf8", errors="replace").read().partition("\n")[2]
    try:
        crash = json.loads(text)
        first = crash["threads"][crash["faultingThread"]]["frames"][0]
        image = crash["usedImages"][first["imageIndex"]].get("name", "?")
        print(f"died: {first.get('symbol', hex(first['imageOffset']))} ({image})".replace("|", "/"))
    except (ValueError, KeyError, IndexError):
        print("died: no crash report")


def commit(*provenances):
    commits = {json.load(open(path))["kernel_commit"] for path in provenances}
    if len(commits) != 1:
        sys.exit(f"enhanced_security_argument_invalid: the two apps are of two commits: {', '.join(sorted(commits))}")
    print(commits.pop()[:8])


act, *rest = sys.argv[1:]
if act == "verdict":
    rewrite(rest[0], lambda row: row[:9] + [judged(row)])
elif act == "kept":
    print(" ".join(program for program, row in rows(rest[0]).items() if keeps(row)))
else:
    {"add": add, "carried": carried, "steady": steady, "write": write, "frame": frame, "commit": commit}[act](*rest)
PY
}

entitlements_of() {
	codesign -d --entitlements - --xml "$1" 2>/dev/null >"$2" \
		|| refuse enhanced_security_unreadable "the signature of $1 could not be read"
}

apply() {
	local program kept again=0
	kept=" $(ledger kept "$EVIDENCE") " || exit 1
	if ((MEASURING)); then kept=" ${PROGRAMS[*]} "; fi
	for program in "${PROGRAMS[@]}"; do
		if [[ "$kept" == *" $program "* ]]; then
			entitlements_of "$APP/$(place "$program")" "$WORK/held.plist"
			ledger add "$WORK/held.plist" "$WORK/signed.plist"
		elif [[ "$program" == brain-shell && "$again" == 1 ]]; then
			entitlements_of "$APP/$(place "$program")" "$WORK/signed.plist"
		else
			continue
		fi
		codesign --force --options runtime --timestamp --entitlements "$WORK/signed.plist" \
			--sign "$SIGN" "$(signed_as "$program")" \
			|| refuse enhanced_security_unsigned "$program could not be signed again"
		again=1
	done
}

entitlements() {
	local file program held=()
	for program in "${PROGRAMS[@]}"; do
		[[ -f "$APP/$(place "$program")" ]] || refuse enhanced_security_unreadable "$APP holds no $(place "$program")"
	done
	while IFS= read -r file; do
		mkdir -p "$WORK/held/${#held[@]}"
		held+=("$WORK/held/${#held[@]}/$(basename "$file")")
		entitlements_of "$file" "${held[${#held[@]} - 1]}"
	done < <(find "$APP" -type f -perm -u+x | sort)
	ledger carried "$EVIDENCE" "${held[@]}"
}

workload() {
	cat <<'SH'
set -u
program="$1"
work="$(mktemp -d "${TMPDIR:-/tmp}/sm-es-work.XXXXXX")"
finish() {
	[ -s "$work/pid" ] && kill -KILL "$(cat "$work/pid")" 2>/dev/null
	rm -rf "${work:?}"
}
trap finish EXIT
give_up() { echo "gave up: $1" >&2; exit 1; }
answers() { curl -s -o "$work/answer" --max-time 2 "$1" && grep -q "$2" "$work/answer"; }
once() {
	/usr/bin/time -l "$program" "${@:2}" 2>&1 >"$work/answer" || give_up "it did not end well"
	grep -q "$1" "$work/answer" || give_up "it answered: $(head -c 300 "$work/answer")"
}
start() {
	/usr/bin/time -l /bin/sh -c 'echo "$$" >"$0"; exec "$1"' "$work/pid" "$program" 2>&1 >/dev/null &
	timed=$!
}
wait_for() {
	for _ in $(seq 1 1200); do
		"$@" && return
		kill -0 "$timed" 2>/dev/null || give_up "it ended while it started"
		sleep 0.1
	done
	give_up "it did not answer in time"
}
stop() {
	kill -TERM "$(cat "$work/pid")"
	wait "$timed"
	ended=$?
	: >"$work/pid"
}
SH
	case "$1" in
		brain-shell)
			cat <<'SH'
service() {
	for port in 18765 28765 38765; do answers "http://127.0.0.1:$port/health" . && return; done
	return 1
}
service && give_up "a memory service already answers on this Mac"
start
wait_for service
stop
SH
			;;
		brain-server)
			cat <<'SH'
at=http://127.0.0.1:18799
export BRAIN_DATA_ROOT="$work" BRAIN_DB_PATH="$work/brain.db" HF_HOME="$HOME/sm-es-models"
export BIND_HOST=127.0.0.1 BIND_PORT=18799 BRAIN_WRITE_POSTURE=open
for n in $(seq 1 300); do
	[ "$n" -eq 1 ] || echo next
	cat <<REQUEST
url = "$at/ingest/memory"
header = "content-type: text/plain"
data = "Record $n. The garden behind house number $n has $((n * 3)) rows of beans."
output = "/dev/null"
REQUEST
done >"$work/save"
for n in $(seq 1 300); do
	[ "$n" -eq 1 ] || echo next
	cat <<REQUEST
url = "$at/recall"
header = "content-type: application/json"
data = "{\"v\":1,\"query\":\"how many rows of beans are behind house number $n\"}"
output = "/dev/null"
REQUEST
done >"$work/ask"
start
wait_for answers "$at/health/db" '"model_state":"ready"'
curl -sS --fail --fail-early -K "$work/save" || give_up "a record was not saved"
curl -sS --fail --fail-early -K "$work/ask" || give_up "a search was not answered"
stop
[ "$ended" -eq 0 ] || give_up "it stopped with $ended"
SH
			;;
		brain-afm)
			cat <<'SH'
"$program" >"$work/answer" <<<'{"id":"g1","op":"tag","tier":"on_device","limit":5,"text":"The garden behind the house has nine rows of beans."}' \
	|| give_up "it did not end well"
grep -q '"ok":true' "$work/answer" || give_up "it answered: $(head -c 300 "$work/answer")"
for n in $(seq 1 60000); do
	echo "{\"id\":\"g$n\",\"op\":\"none\",\"text\":\"The garden behind house number $n has nine rows of beans.\"}"
done >"$work/lines"
once '"id":"g60000"' <"$work/lines"
SH
			;;
		shell-vision)
			cat <<'SH'
{
	echo '{"id":"o1","op":"ocr","dpi":300}'
	cat <<'PDF'
%PDF-1.4
1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj
2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj
3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 595 842]/Contents 4 0 R/Resources<</Font<</F 5 0 R>>>>>>endobj
4 0 obj<</Length 98>>stream
BT /F 24 Tf 60 700 Td (The garden behind the house) Tj 0 -40 Td (has nine rows of beans.) Tj ET
endstream endobj
5 0 obj<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>endobj
trailer<</Root 1 0 R>>
%%EOF
PDF
} >"$work/page"
for _ in $(seq 1 10); do once 'nine rows of beans' <"$work/page"; done
SH
			;;
		shell-talk)
			cat <<'SH'
for _ in $(seq 1 20); do once '"event":"status"' status --locale en-US; done
SH
			;;
	esac
}

starter() {
	local side="$1" from="$2" app="$WORK/$1/Starter.app" program
	mkdir -p "$app/Contents/MacOS" "$app/Contents/Helpers"
	cp -Rp "$from" "$WORK/$side/StewardMem.app"
	cp "$WORK/starter" "$app/Contents/MacOS/starter"
	cp "$WORK/starter-info.plist" "$app/Contents/Info.plist"
	for program in brain-server shell-vision shell-talk; do
		cp -p "$from/$(place "$program")" "$app/Contents/MacOS/$program"
	done
	cp -Rp "$from/Contents/Helpers/brain-afm.app" "$app/Contents/Helpers/brain-afm.app"
	codesign --force --options runtime --entitlements "$WORK/starter.plist" --sign - "$app" \
		|| refuse enhanced_security_unsigned "the starter for $side"
}

run_once() {
	local side="$1" program="$2" start status=0
	if [[ "$program" == brain-shell ]]; then
		start="/bin/bash -s -- $REMOTE/$side/StewardMem.app/$(place "$program")"
	else
		start="$REMOTE/$side/Starter.app/Contents/MacOS/starter -s -- $REMOTE/$side/Starter.app/$(place "$program")"
	fi
	on_host "touch $REMOTE/started && $start" <"$WORK/workload.sh" >"$WORK/said.txt" 2>&1 || status=$?
	[[ "$status" != 255 ]] || refuse enhanced_security_host_unreachable "$HOST: $(tail -n 1 "$WORK/said.txt")"
	if [[ "$status" == 0 ]]; then
		awk '/^ +[0-9.]+ real / { t += $1; n += 1 }
			/peak memory footprint/ { if ($1 + 0 > m) m = $1 + 0 }
			END { if (!n || !m) exit 1; printf "%.2f %d\n", t, m }' "$WORK/said.txt" \
			|| refuse enhanced_security_unreadable "$program, $side: it ran to its end, but its time or memory is missing"
		return
	fi
	echo "$program, $side: $(grep '^gave up: ' "$WORK/said.txt" || tail -n 1 "$WORK/said.txt")" >&2
	on_host "for n in 1 2 3 4 5 6 7 8 9 10; do
		f=\$(find ~/Library/Logs/DiagnosticReports -name '$program-*.ips' -newer $REMOTE/started 2>/dev/null | head -n 1)
		[ -n \"\$f\" ] && cat \"\$f\" && break
		sleep 1
	done" </dev/null >"$WORK/report.ips"
	ledger frame "$WORK/report.ips"
}

measure_one() {
	local program="$1" turn
	workload "$program" >"$WORK/workload.sh"
	run_once baseline "$program" >"$WORK/warm.txt"
	run_once variant "$program" >>"$WORK/warm.txt"
	: >"$WORK/baseline.txt"
	: >"$WORK/variant.txt"
	for ((turn = 0; turn < 2; turn++)); do run_once baseline "$program" >>"$WORK/baseline.txt"; done
	ledger steady "$program" "$WORK/baseline.txt" || return 1
	: >"$WORK/baseline.txt"
	for ((turn = 0; turn < RUNS; turn++)); do
		run_once baseline "$program" >>"$WORK/baseline.txt"
		run_once variant "$program" >>"$WORK/variant.txt"
	done
	ledger write "$OUT" "$program" "$COMMIT" "$WORK/baseline.txt" "$WORK/variant.txt"
}

measure() {
	local program failed=0 record=Contents/Resources/binaries/SIDECAR_PROVENANCE.json
	[[ "$HOST" =~ ^[A-Za-z0-9_][A-Za-z0-9._-]*@[A-Za-z0-9][A-Za-z0-9.-]*$ ]] \
		|| refuse enhanced_security_argument_invalid "--host takes USER@HOST"
	COMMIT="$(ledger commit "$BASELINE/$record" "$VARIANT/$record")" || exit 1
	cat >"$WORK/starter.c" <<'C'
#include <unistd.h>
int main(int count, char **words) {
	(void)count;
	words[0] = "/bin/bash";
	execv(words[0], words);
	return 127;
}
C
	cc -o "$WORK/starter" "$WORK/starter.c" || refuse enhanced_security_unsigned "the starter does not compile"
	cat >"$WORK/starter-info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>starter</string>
<key>CFBundleIdentifier</key><string>com.stewardmem.measure.starter</string>
<key>CFBundlePackageType</key><string>APPL</string>
</dict></plist>
PLIST
	cat >"$WORK/starter.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>com.apple.security.app-sandbox</key><true/>
<key>com.apple.security.network.client</key><true/>
<key>com.apple.security.network.server</key><true/>
<key>com.apple.security.temporary-exception.sbpl</key><array><string>(allow process-info-rusage)</string></array>
</dict></plist>
PLIST
	mkdir -p "$WORK/baseline" "$WORK/variant"
	starter baseline "$BASELINE"
	starter variant "$VARIANT"
	local made
	made="$(on_host "mktemp -d /tmp/sm-es.XXXXXX" </dev/null)" \
		|| refuse enhanced_security_host_unreachable "$HOST"
	[[ "$made" =~ ^/tmp/sm-es\.[A-Za-z0-9]+$ ]] || refuse enhanced_security_host_unreachable "$HOST answered: $made"
	REMOTE="$made"
	scp -q -r "$WORK/baseline" "$WORK/variant" "$HOST:$REMOTE/" \
		|| refuse enhanced_security_host_unreachable "the two apps did not reach $HOST"
	for program in "${ONLY[@]}"; do measure_one "$program" || failed=1; done
	return "$failed"
}

APP="" SIGN="" EVIDENCE="" BASELINE="" VARIANT="" OUT="" MEASURING=0 COMMIT="" ONLY=("${PROGRAMS[@]}")
ACT="${1:-}"
[[ $# -gt 0 ]] && shift
while [[ $# -gt 0 ]]; do
	[[ "$1" == --measuring || $# -ge 2 ]] || usage
	case "$1" in
		--app) APP="${2%/}"; shift 2 ;;
		--sign) SIGN="$2"; shift 2 ;;
		--evidence) EVIDENCE="$2"; shift 2 ;;
		--baseline) BASELINE="${2%/}"; shift 2 ;;
		--variant) VARIANT="${2%/}"; shift 2 ;;
		--host) HOST="$2"; shift 2 ;;
		--out) OUT="$2"; shift 2 ;;
		--program)
			[[ " ${PROGRAMS[*]} " == *" $2 "* ]] || refuse enhanced_security_argument_invalid "no program $2"
			ONLY=("$2")
			shift 2
			;;
		--measuring) MEASURING=1; shift ;;
		*) usage ;;
	esac
done

for bundle in "$APP" "$BASELINE" "$VARIANT"; do
	[[ -z "$bundle" || -d "$bundle/Contents" ]] || refuse enhanced_security_argument_invalid "no app at $bundle"
done
for document in "$EVIDENCE" "$OUT"; do
	[[ -z "$document" || -f "$document" ]] || refuse enhanced_security_argument_invalid "no document at $document"
done

case "$ACT" in
	apply) [[ -n "$APP" && -n "$SIGN" && -n "$EVIDENCE" ]] || usage; apply ;;
	entitlements) [[ -n "$APP" ]] || usage; entitlements ;;
	measure) [[ -n "$BASELINE" && -n "$VARIANT" && -n "$HOST" && -n "$OUT" ]] || usage; measure ;;
	verdict) [[ -n "$EVIDENCE" ]] || usage; ledger verdict "$EVIDENCE" ;;
	*) usage ;;
esac
