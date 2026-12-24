#!/usr/bin/env bash
# usage: apple-notes-read.sh addresses [--from DIR]
#        apple-notes-read.sh read --from DIR [--day YYYY-MM-DD] [--evidence DOC]
#        apple-notes-read.sh --check [--day YYYY-MM-DD] [--evidence DOC]
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"

usage() {
	sed -n '2,4s/^# //p' "$0" >&2
	exit 2
}

ACT="${1:-}"
FROM="" DAY="$(date +%F)" EVIDENCE="$ROOT/docs/MACOS_27_RELEASE_EVIDENCE.md"
case "$ACT" in addresses | read | --check) shift ;; *) usage ;; esac
while [[ $# -gt 0 ]]; do
	[[ $# -ge 2 ]] || usage
	case "$1" in
		--from) FROM="$2" ;;
		--day) DAY="$2" ;;
		--evidence) EVIDENCE="$2" ;;
		*) usage ;;
	esac
	shift 2
done
[[ "$ACT" != read || -n "$FROM" ]] || usage

exec python3 -I - "$ACT" "$FROM" "$DAY" "$EVIDENCE" <<'PY'
import datetime, hashlib, json, pathlib, re, sys

SITE = "https://developer.apple.com"
DATA = SITE + "/tutorials/data/documentation"
KEYS = "com.apple.security.hardened-process"
FIXED = {
    "macos-release-notes": f"{DATA}/macos-release-notes.json",
    "app-review-guidelines": f"{SITE}/app-store/review/guidelines/",
    **{
        KEYS + end: f"{DATA}/bundleresources/entitlements/{KEYS}{end}.json"
        for end in ("", ".dyld-ro", ".enhanced-security-version", ".no-guard-objects", ".platform-restrictions")
    },
}
ROW = re.compile(r"\| `([^`|]+)` \| (\d{4}-\d\d-\d\d) \| ([^|]*) \| ([^|]*) \| ([^|]*) \|$")
UNREAD = "to read"


def refuse(why):
    sys.exit(f"release_notes_unread: {why}")


def words(node, titles):
    if isinstance(node, list):
        return "".join(words(item, titles) for item in node)
    if not isinstance(node, dict):
        return ""
    if node.get("type") == "reference":
        return titles.get(node["identifier"], {}).get("title", node["identifier"])
    own = node.get("text") or node.get("code") or ""
    own = "\n".join(own) if isinstance(own, list) else own
    return own + "".join(words(value, titles) for value in node.values() if isinstance(value, (dict, list))) + "\n"


def mark(name, saved):
    text = saved.read_text(encoding="utf8")
    if name == "app-review-guidelines":
        found = re.search(r"Last Updated:\s*(?:<[^>]*>\s*)*([A-Z][a-z]+ \d{1,2}, \d{4})", text)
        if not found:
            refuse(f"{saved} has no line that says when the guidelines changed")
        return found[1]
    page = json.loads(text)
    said = words([page.get("abstract", []), page["primaryContentSections"]], page.get("references", {}))
    return hashlib.sha256(" ".join(said.split()).encode()).hexdigest()[:12]


def notes(index):
    names = []
    for section in json.loads(index.read_text(encoding="utf8"))["topicSections"]:
        for identifier in section["identifiers"]:
            name = identifier.rsplit("/", 1)[-1].lower()
            if re.fullmatch(r"macos-27(_\d+)*-release-notes", name):
                names.append(name)
    return sorted(set(names))


def pages(folder):
    found = {name: address for name, address in FIXED.items() if name != "macos-release-notes"}
    index = pathlib.Path(folder) / "macos-release-notes"
    if folder and index.is_file():
        for name in notes(index):
            found[name] = f"{DATA}/macos-release-notes/{name}.json"
    elif act == "read":
        refuse(f"{index} is not saved")
    return found


act, folder, day, evidence = sys.argv[1:]
try:
    judged = datetime.date.fromisoformat(day)
except ValueError:
    sys.exit(f"not a day: {day}")

if act == "addresses":
    for name, address in {"macos-release-notes": FIXED["macos-release-notes"], **pages(folder)}.items():
        if not folder or not (pathlib.Path(folder) / name).is_file():
            print(address, name)
    sys.exit()

document = pathlib.Path(evidence)
if not document.is_file():
    refuse(f"{evidence} is missing")
lines = document.read_text(encoding="utf8").splitlines()
rows = [(at, ROW.match(line).groups()) for at, line in enumerate(lines) if ROW.match(line)]

if act == "read":
    if not rows and "|---|---|---|---|---|" not in lines:
        sys.exit(f"{evidence} has no table")
    last = {row[0]: row for _, row in rows}
    fresh = []
    for name in sorted(pages(folder)):
        saved = pathlib.Path(folder) / name
        if not saved.is_file():
            refuse(f"{name} is not saved in {folder}")
        now = mark(name, saved)
        before = last.get(name)
        if before and before[1] >= day and before[2] == now:
            continue
        same = before and before[2] == now and before[3] != UNREAD
        fresh.append(f"| `{name}` | {day} | {now} | {'nothing' if same else UNREAD} | {'none' if same else '-'} |")
    end = (rows[-1][0] if rows else lines.index("|---|---|---|---|---|")) + 1
    document.write_text("\n".join(lines[:end] + fresh + lines[end:]) + "\n", encoding="utf8")
    print(f"{len(fresh)} new rows, {sum(UNREAD in row for row in fresh)} of them to read")
    sys.exit()

if not rows:
    refuse(f"{evidence} has no rows")
first = min(row[1] for _, row in rows)
if day < first:
    print(f"nothing was watched before {first}")
    sys.exit()
known = {row[0] for _, row in rows if row[1] <= day}
oldest = (judged - datetime.timedelta(days=7)).isoformat()
stale = []
for name in sorted(known | {"app-review-guidelines"}):
    recent = [row for _, row in rows if row[0] == name and oldest <= row[1] <= day]
    if not recent or recent[-1][3].strip() in ("", UNREAD):
        stale.append(name)
if not any(name.startswith("macos-27") for name in known):
    stale.append("macos-27-release-notes")
if stale:
    refuse(f"not read in the seven days before {day}: {', '.join(stale)}")
print(f"{len(known)} pages read in the seven days before {day}")
PY
