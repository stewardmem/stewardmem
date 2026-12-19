#!/usr/bin/env bash
# seal-talk-in-app.sh: give Talk's listener and the Developer ID app the
# microphone key, then re-seal the parent with it.
#
#   scripts/seal-talk-in-app.sh <app-bundle> --sign <identity>|-
#
# The bundler signs the app and Contents/MacOS/shell-talk with the hardened
# runtime and no entitlements, and under the hardened runtime macOS refuses
# the microphone without asking. TCC reads the key on the RESPONSIBLE
# process, the app that launched shell-talk, not on shell-talk alone.
# Measured 2026-12-18 in tccd's log: "kTCCServiceMicrophone requires
# entitlement com.apple.security.device.audio-input but it is missing for
# responsible=... brain-shell", then "Policy disallows prompt": no dialog,
# and the app never appears in Privacy & Security > Microphone. The system's
# own dictation (the composer's Dictate button) is the app's request too.
# So both get exactly shell/src-tauri/Entitlements-talk.plist (that one
# key, no sandbox). The verify walk demands it on shell-talk and on the
# app's main executable, and refuses it anywhere else. The App Store lane
# never runs this: there the app's Entitlements.plist carries the key and
# shell-talk inherits the app's sandbox.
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
codesign --force --sign "$SIGN" --options runtime ${TS[@]+"${TS[@]}"} \
	--entitlements "$ENTITLEMENTS" "$APP" ||
	fail "the parent app could not be re-sealed with the microphone key"
codesign -d --entitlements - "$APP" 2>/dev/null | grep -q "com.apple.security.device.audio-input" ||
	fail "the app's signature does not carry audio-input after the re-seal"
echo "shell-talk sealed: $TALK and the app (hardened runtime + audio-input, no sandbox; parent re-sealed)"
