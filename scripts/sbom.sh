#!/usr/bin/env bash
# Generate a CycloneDX SBOM for a brain-server release (EU CRA / OWASP A03:2025).
#
# Usage: scripts/sbom.sh
#   → writes sbom/brain-server-<version>.cdx.json
#
# Requires `cargo-cyclonedx` (a release-time tool, NOT a runtime dependency):
#   cargo install cargo-cyclonedx
# Fails loud with install instructions if it is absent.
set -euo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$REPO/Cargo.toml" | head -1)"
OUT="$REPO/sbom/brain-server-${VERSION}.cdx.json"

if ! cargo cyclonedx --version >/dev/null 2>&1; then
  cat >&2 <<EOF
ERR: 'cargo cyclonedx' is not installed (it is a release-time tool, not a
     runtime dependency). Install it and re-run:
       cargo install cargo-cyclonedx
EOF
  exit 1
fi

# Generate JSON CycloneDX for this package; cargo-cyclonedx drops
# brain-server.cdx.json in the repo root (default naming).
# --spec-version 1.5: the L7-05 bump (the committed SBOM rode the generator
# default, 1.3). 1.5 is the tool's CEILING, not the choice: cargo-cyclonedx
# 0.5.9 (latest as of 2026-09-14) supports 1.3/1.4/1.5 only, and it reads no
# config file (env/CLI only — verified in its source). 1.6/1.7 land when the
# upstream cyclonedx-bom crate ships them; bump this one flag then.
( cd "$REPO" && cargo cyclonedx --format json --spec-version 1.5 >/dev/null )

SRC="$REPO/brain-server.cdx.json"
if [[ ! -f "$SRC" ]]; then
  SRC="$(ls "$REPO"/*.cdx.json 2>/dev/null | head -1 || true)"
fi
[[ -f "$SRC" ]] || { echo "ERR: cargo cyclonedx produced no .cdx.json" >&2; exit 1; }

mkdir -p "$(dirname "$OUT")"
mv -f "$SRC" "$OUT"

# gjc (rp8-replan W6) ships inside the Tools pkg and the Linux tarball, but
# it is not a cargo dependency, so cargo-cyclonedx cannot see it. It joins
# the manifest as ONE application component named from the pins in
# scripts/gjc-sidecar.sh (MIT, its pinned source commit); check-dist-sbom.sh
# admits exactly that component beside the lockfile's.
python3 - "$OUT" "$REPO/scripts/gjc-sidecar.sh" <<'GJC'
import json, re, sys
out, script = sys.argv[1], sys.argv[2]
pins = dict(re.findall(r'^(GJC_[A-Z_]+)="([^"]*)"', open(script).read(), re.M))
version, commit = pins["GJC_VERSION"], pins["GJC_SOURCE_COMMIT"]
doc = json.load(open(out))
comps = [c for c in doc.get("components", []) if c.get("name") != "gjc"]
comps.append({
    "type": "application",
    "bom-ref": f"gjc@{version}",
    "name": "gjc",
    "version": version,
    "description": "gajae-code's coding agent, the governed second body; built from the pinned source commit",
    "licenses": [{"license": {"id": "MIT"}}],
    "purl": f"pkg:github/markfietje/gajae-code@{commit}",
    "externalReferences": [{"type": "vcs", "url": "https://github.com/markfietje/gajae-code"}],
})
doc["components"] = comps
with open(out, "w") as f:
    json.dump(doc, f, indent=2)
    f.write("\n")
GJC
echo "OK  wrote $OUT"
