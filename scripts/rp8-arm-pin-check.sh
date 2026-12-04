#!/usr/bin/env bash
# rp8-replan S3: an unpinned arm does not run. Re-hash one arm's files and its
# engine binary against the COMMITTED pin file, before a bench run.
#
#   scripts/rp8-arm-pin-check.sh <arm-number> <engine-binary> <model-dir>
#   scripts/rp8-arm-pin-check.sh <arm-number> <engine-binary> <source>=<dir> [<source>=<dir>...]
#
# Each pinned file is looked up by its relative path under the directory of
# ITS OWN source (an arm with one source takes one plain directory; Arm 5
# takes `sliderforthewin/Looped-Qwen3.8-27B=<dir>` and
# `prism-ml/Ternary-Bonsai-2.5-27B-mlx-2bit=<dir>`, because both checkouts
# carry a LICENSE and a README.md with different digests; Arm 6 takes three:
# the adapter checkout, Arm 2's base directory, and the base config). A file pinned with
# `"loaded": false` is skipped; the docs-truth pin allows that only for the
# MTP drafter. There is no override for the pin file: the committed one is
# the law, and its own sha256 is printed with the result.
#
# Exit codes:
#   0  every digest matches and the arm is runnable
#   1  a digest differs or a pinned file is missing (the run is refused)
#   2  the arm is not runnable, its engine has no pin, or the call is wrong
# Reads only; hashes with Python's hashlib (sha256); makes no network call.
set -euo pipefail

REPO="$(cd "$(dirname "$0")/.." && pwd)"
PINS="$REPO/docs/coder/bench/rp8_arm_pins_2026-12-04.json"

if [[ $# -lt 3 ]]; then
  echo "usage: $0 <arm-number> <engine-binary> <model-dir> | <source>=<dir>..." >&2
  exit 2
fi
ARM="$1"
ENGINE_BIN="$2"
shift 2

python3 -I - "$PINS" "$ARM" "$ENGINE_BIN" "$@" <<'PY'
import hashlib, json, os, sys

def refuse(msg, code=2):
    print(f"REFUSED: {msg}", file=sys.stderr)
    sys.exit(code)

def sha256(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()

pins_path, arm_no, engine_bin, dir_args = sys.argv[1], sys.argv[2], sys.argv[3], sys.argv[4:]
try:
    pins = json.load(open(pins_path))
except (OSError, ValueError) as e:
    refuse(f"cannot read the pin file {pins_path}: {e}")
print(f"pins {pins_path} sha256 {sha256(pins_path)}")

arm = next((a for a in pins.get("arms", []) if str(a.get("arm")) == arm_no), None)
if arm is None:
    refuse(f"no arm {arm_no} in the pin file")
if arm.get("runnable") is not True:
    refuse(f"arm {arm_no} ({arm['name']}) is not runnable: {arm['s2']}")
engine = next((e for e in pins.get("engines", []) if e.get("id") == arm.get("engine")), None)
if engine is None or not engine.get("sha256"):
    refuse(f"engine {arm.get('engine')} has no pinned digest")

sources = {f.get("source", arm["source"]) for f in arm["files"]}
dirs = {}
for d in dir_args:
    if "=" in d:
        src, path = d.split("=", 1)
        if src not in sources:
            refuse(f"{src} is not a source of arm {arm_no} ({sorted(sources)})")
        dirs[src] = path
    elif len(sources) == 1 and not dirs:
        dirs[next(iter(sources))] = d
    else:
        refuse(f"arm {arm_no} has sources {sorted(sources)}: pass <source>=<dir> for each")
missing = sources - dirs.keys()
if missing:
    refuse(f"no directory given for {sorted(missing)}")

bad = 0
got = sha256(engine_bin) if os.path.isfile(engine_bin) else None
if got != engine["sha256"]:
    print(f"MISMATCH engine {engine['id']}: pinned {engine['sha256']}, got {got}", file=sys.stderr)
    bad += 1
else:
    print(f"ok  engine {engine['id']} {got}")
for f in arm["files"]:
    if f.get("loaded") is False:
        print(f"skip {f['path']} (pinned, not loaded)")
        continue
    path = os.path.join(dirs[f.get("source", arm["source"])], f["path"])
    if not os.path.isfile(path):
        print(f"MISSING {f['path']}", file=sys.stderr)
        bad += 1
        continue
    got = sha256(path)
    if got != f["sha256"]:
        print(f"MISMATCH {f['path']}: pinned {f['sha256']}, got {got}", file=sys.stderr)
        bad += 1
    else:
        print(f"ok  {f['path']} {got}")
if bad:
    refuse(f"arm {arm_no} has {bad} unpinned or mismatched item(s); the run does not start", 1)
print(f"PINNED: arm {arm_no} ({arm['name']}) matches every pin")
PY
