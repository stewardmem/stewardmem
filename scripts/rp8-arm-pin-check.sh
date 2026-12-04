#!/usr/bin/env bash
# rp8-replan S3: an unpinned arm does not run. Re-hash one arm's files and its
# engine binary against the COMMITTED pin file, before a bench run.
#
#   scripts/rp8-arm-pin-check.sh <arm-number> <engine-binary> <model-dir>
#   scripts/rp8-arm-pin-check.sh <arm-number> <engine-binary> <source>=<dir> [<source>=<dir>...]
#   ... [-- <launch argv>]   (required when the arm pins launch_argv)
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
# An engine with "linkage": "dynamic" must sit under its pinned install prefix,
# and every file in its library dirs must be pinned. An arm may name fixed
# dirs (the directory given must be the one the engine reads), closed dirs
# (only pinned files allowed) and a pack (each symlink must resolve to its
# pinned target). An arm that pins launch_argv (Arm 5: the env -i line with
# --no-pld and --prefill-chunk 512) must be given its launch after `--`, and
# any argv that differs from the pin refuses; <home> stands for $HOME and
# <pack> for the pack directory given to the check.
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
launch = None
if "--" in dir_args:
    i = dir_args.index("--")
    dir_args, launch = dir_args[:i], dir_args[i + 1:]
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
# A dynamically linked engine pins the libraries it loads too. Its binary
# names them by absolute path under its install prefix, so the prefix is
# pinned and the binary given here must live there (a clean copy elsewhere
# would check files that never run). A library dir is closed: an unpinned
# file in it is a mismatch. A dynamic engine with no library list refuses.
prefix = os.path.dirname(os.path.dirname(os.path.realpath(engine_bin)))
libs = engine.get("libraries")
if engine.get("linkage") == "dynamic":
    if not libs:
        refuse(f"engine {engine['id']} is dynamic but pins no libraries")
    if prefix != os.path.realpath(engine.get("install_prefix") or "/nonexistent"):
        print(f"MISMATCH engine {engine['id']}: binary under {prefix}, pinned prefix {engine.get('install_prefix')}", file=sys.stderr)
        bad += 1
lib_dirs = set()
for lib in libs or []:
    rel = lib["path"]
    if os.path.isabs(rel) or ".." in rel.split("/"):
        refuse(f"engine library path {rel!r} must be relative, without '..'")
    lib_dirs.add(os.path.dirname(rel))
    path = os.path.join(prefix, rel)
    got = sha256(path) if os.path.isfile(path) else None
    if got != lib["sha256"]:
        print(f"MISMATCH engine library {rel}: pinned {lib['sha256']}, got {got}", file=sys.stderr)
        bad += 1
    else:
        print(f"ok  engine library {rel} {got}")
pinned_libs = {lib["path"] for lib in libs or []}
for d in sorted(lib_dirs):
    for name in sorted(os.listdir(os.path.join(prefix, d))):
        if os.path.join(d, name) not in pinned_libs:
            print(f"UNPINNED engine file {os.path.join(d, name)}", file=sys.stderr)
            bad += 1

def closed_dir_check(source, rel_dir, allow=()):
    """Every entry of a closed directory is a pinned file of `source`, a
    directory holding pinned files, or a name the pin allows (a log dir)."""
    global bad
    pinned = {f["path"] for f in arm["files"] if f.get("source", arm["source"]) == source}
    base = os.path.join(dirs[source], rel_dir) if rel_dir else dirs[source]
    for name in sorted(os.listdir(base)):
        rel = os.path.join(rel_dir, name) if rel_dir else name
        if name in allow or any(q.startswith(rel + "/") for q in pinned):
            continue
        if rel not in pinned:
            print(f"UNPINNED {source}: {rel}", file=sys.stderr)
            bad += 1

# A closed directory (the plugin dir mlx-serve scans) holds only pinned files.
# A fixed dir is the one the engine itself reads (mlx-serve reads
# ~/.mlx-serve): a clean copy elsewhere must not pass for it.
for src, fixed in arm.get("fixed_dirs", {}).items():
    if os.path.realpath(dirs[src]) != os.path.realpath(os.path.expanduser(fixed)):
        print(f"MISMATCH {src}: checked {dirs[src]}, the engine reads {fixed}", file=sys.stderr)
        bad += 1
for c in arm.get("closed_dirs", []):
    closed_dir_check(c["source"], c["dir"], c.get("allow", ()))

# A pack is a directory of the pack's own pinned files plus symlinks. Each
# symlink must resolve to the exact pinned file (or directory) it is pinned
# to: swapping loop_adapter.safetensors to another checkpoint is a mismatch.
pack = arm.get("pack")
if pack:
    psrc, links = pack["source"], pack["links"]
    own = {f["path"] for f in arm["files"] if f.get("source", arm["source"]) == psrc}
    pdir = dirs[psrc]
    seen = set()
    for name in sorted(os.listdir(pdir)):
        entry = os.path.join(pdir, name)
        if os.path.islink(entry):
            want = links.get(name)
            if want is None:
                print(f"UNPINNED pack link {name}", file=sys.stderr)
                bad += 1
                continue
            pinned_src = {f["path"] for f in arm["files"] if f.get("source", arm["source"]) == want["source"]}
            covered = want["path"] in pinned_src or any(q.startswith(want["path"] + "/") for q in pinned_src)
            if not covered:
                print(f"UNPINNED pack link target {name} -> {want['source']}: {want['path']}", file=sys.stderr)
                bad += 1
            target = os.path.realpath(os.path.join(dirs[want["source"]], want["path"]))
            if os.path.realpath(entry) != target:
                print(f"MISMATCH pack link {name}: points at {os.path.realpath(entry)}, pinned {target}", file=sys.stderr)
                bad += 1
            else:
                print(f"ok  pack link {name} -> {want['source']}: {want['path']}")
            seen.add(name)
        elif name not in own:
            print(f"UNPINNED pack entry {name}", file=sys.stderr)
            bad += 1
    for name in sorted(set(links) - seen):
        print(f"MISSING pack link {name}", file=sys.stderr)
        bad += 1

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
# A pinned launch is compared argument by argument: a launch that drops or
# changes a flag (PLD back on, a moving prefill chunk) does not start.
want_argv = arm.get("launch_argv")
if want_argv is not None:
    if not launch:
        refuse(f"arm {arm_no} pins its launch: pass it after `--`")
    subst = {"<home>": os.environ.get("HOME", ""), "<pack>": dirs.get((pack or {}).get("source"), "")}
    want = list(want_argv)
    for k, v in subst.items():
        want = [a.replace(k, v) for a in want]
    if launch != want:
        print(f"MISMATCH launch: pinned {want}, got {launch}", file=sys.stderr)
        bad += 1
    else:
        print("ok  launch matches launch_argv")
elif launch:
    refuse(f"arm {arm_no} pins no launch_argv; nothing to check the launch against")
if bad:
    refuse(f"arm {arm_no} has {bad} unpinned or mismatched item(s); the run does not start", 1)
print(f"PINNED: arm {arm_no} ({arm['name']}) matches every pin")
PY
