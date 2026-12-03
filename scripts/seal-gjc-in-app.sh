#!/usr/bin/env bash
# seal-gjc-in-app.sh — give the bundled gjc its OWN entitlements (rp8-replan
# W6, the operator's decision B, 2026-12-03).
#
# Usage:
#   scripts/seal-gjc-in-app.sh <StewardMem.app> --sign <identity>|-
#
# gjc rides inside StewardMem.app as a tauri externalBin (Developer ID lane
# only; the App Store lane removes it). The bundler signs every nested
# sidecar with the hardened runtime and NO entitlements, and a Bun-compiled
# binary dies at its first JIT without them. This step re-signs
# Contents/MacOS/gjc with scripts/gjc-entitlements.plist (the Bun JIT set,
# no app-sandbox), then re-seals the parent, the same inside-out order the
# metallib placement uses. Every other sidecar keeps the signature the
# bundler gave it; this file is used for gjc and nothing else.
#
# THE POSTURE THIS BREAKS, on purpose and for gjc only: gjc runs unsandboxed
# with JIT allowed, because it runs the operator's own tools in the
# operator's own tree. That is why the App Store lane excludes it.
#
# Run it AFTER `pnpm tauri build` and BEFORE scripts/stage-metallib-bundle.sh
# (which re-seals the parent again) and before the verify walk, which checks
# gjc's entitlements and that no other Mach-O carries them.
set -euo pipefail

APP=""
SIGN=""
while [[ $# -gt 0 ]]; do
	case "$1" in
		--sign) SIGN="${2:?--sign needs an identity or -}"; shift 2 ;;
		*) APP="$1"; shift ;;
	esac
done
[[ -n "$APP" && -n "$SIGN" ]] || {
	echo "usage: seal-gjc-in-app.sh <app-bundle> --sign <identity>|-" >&2
	exit 2
}

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ENTITLEMENTS="$REPO/scripts/gjc-entitlements.plist"
GJC="$APP/Contents/MacOS/gjc"

fail() { echo "error: $1" >&2; exit 1; }

[[ -d "$APP" ]] || fail "the app bundle does not exist: $APP"
[[ -f "$ENTITLEMENTS" ]] || fail "the gjc entitlements file is absent: $ENTITLEMENTS"
[[ -x "$GJC" ]] || fail "no gjc in Contents/MacOS — the Developer ID app ships gjc (decision B); stage it first (scripts/gjc-sidecar.sh, then node shell/scripts/sidecar.mjs stage)"

TS=()
[[ "$SIGN" != "-" ]] && TS=(--timestamp)

codesign --force --sign "$SIGN" --options runtime ${TS[@]+"${TS[@]}"} \
	--entitlements "$ENTITLEMENTS" "$GJC" ||
	fail "gjc could not be signed with its entitlements"
codesign -d --entitlements - "$GJC" 2>/dev/null | grep -q "com.apple.security.cs.allow-jit" ||
	fail "gjc's signature does not carry allow-jit after the re-sign"
codesign --force --sign "$SIGN" --options runtime ${TS[@]+"${TS[@]}"} "$APP" ||
	fail "the parent app could not be re-sealed after the gjc re-sign"
echo "gjc sealed: $GJC (hardened runtime + scripts/gjc-entitlements.plist, no sandbox; parent re-sealed)"
