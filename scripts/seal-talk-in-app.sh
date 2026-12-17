#!/usr/bin/env bash
# seal-talk-in-app.sh: re-sign Talk's listener inside the Developer ID app
# with its own entitlements, then re-seal the parent.
#
#   scripts/seal-talk-in-app.sh <app-bundle> --sign <identity>|-
#
# The bundler signs Contents/MacOS/shell-talk with the hardened runtime and
# no entitlements, and under the hardened runtime a process without
# com.apple.security.device.audio-input reads no microphone. This gives
# shell-talk exactly shell/src-tauri/Entitlements-talk.plist (that one key,
# no sandbox) and re-seals the app. The verify walk demands the key on
# shell-talk and refuses it anywhere else. The App Store lane never runs
# this: there shell-talk inherits the app's sandbox.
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
	echo "usage: seal-talk-in-app.sh <app-bundle> --sign <identity>|-" >&2
	exit 2
}

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ENTITLEMENTS="$REPO/shell/src-tauri/Entitlements-talk.plist"
TALK="$APP/Contents/MacOS/shell-talk"
fail() { echo "error: $1" >&2; exit 1; }

[[ -d "$APP" ]] || fail "the app bundle does not exist: $APP"
[[ -f "$ENTITLEMENTS" ]] || fail "the Talk entitlements file is absent: $ENTITLEMENTS"
[[ -x "$TALK" ]] || fail "no shell-talk in Contents/MacOS — stage it first (node shell/scripts/sidecar.mjs stage)"

TS=()
[[ "$SIGN" != "-" ]] && TS=(--timestamp)
codesign --force --sign "$SIGN" --options runtime ${TS[@]+"${TS[@]}"} \
	--entitlements "$ENTITLEMENTS" "$TALK" ||
	fail "shell-talk could not be signed with its entitlements"
codesign -d --entitlements - "$TALK" 2>/dev/null | grep -q "com.apple.security.device.audio-input" ||
	fail "shell-talk's signature does not carry audio-input after the re-sign"
codesign --force --sign "$SIGN" --options runtime ${TS[@]+"${TS[@]}"} "$APP" ||
	fail "the parent app could not be re-sealed after the shell-talk re-sign"
echo "shell-talk sealed: $TALK (hardened runtime + audio-input, no sandbox; parent re-sealed)"
