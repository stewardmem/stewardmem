#!/usr/bin/env bash
# THE MAS LANE — the Mac App Store edition's build + submission (PLAN_MAS_FORK
# §3, 2026-10-30). The Developer-ID lane (release-app-sign.sh) is UNTOUCHED:
# same scripts, same chain, same cadence — this fork is ADDITIVE, and the two
# lanes share nothing but the tree.
#
# Usage:
#   scripts/release-app-store.sh --profile embedded.provisionprofile \
#       --helper-profile StewardMem_MAS_AFM.provisionprofile [--dry-run]
#
# ── WHAT THIS IS, AND WHAT IT IS NOT ───────────────────────────────────────
#
# The store edition is the SANDBOXED, UPDATER-FREE, Signal-free fork:
#   - built with the `mas` cargo feature (the updater plugin, its commands,
#     and its module are compiled OUT — guideline 2.5.2: the store owns
#     updates; an excision, not a runtime flag)
#   - built with `tauri.appstore.conf.json`: the DISTINCT bundle id
#     (`com.stewardmem.shell.mas` — store/DMG update paths never cross), the
#     sandbox entitlements, and the privacy manifest placed at
#     Contents/Resources/PrivacyInfo.xcprivacy
#   - packaged as a productbuild pkg (Apple's own installer tech — satisfies
#     2.4.5(ii) for submission packaging)
#   - NOT notarized: App Store review replaces notarization on this channel
#
# ── THE BRAIN-AFM HELPER APP (2026-12-15) ──────────────────────────────────
#
# brain-afm, the one FoundationModels caller, ships WRAPPED as
# Contents/Helpers/brain-afm.app with its own App ID
# (com.stewardmem.shell.mas.afm), its own embedded provisioning profile, and
# Entitlements-afm-helper.plist. Why: the private-cloud-compute key cannot be
# claimed by a bare nested executable (nowhere to hold a profile; killed at
# launch, exit 137, measured 2026-12-15), and it must not ride the other
# nested executables (the same kill, for a binary that never calls PCC). The
# helper keeps app-sandbox + inherit — without inherit it dies with SIGTRAP
# when the kernel spawns it — and carries no network key. The kernel finds it
# through `config::afm_bridge_path`'s third candidate; the mlx-swift_Cmlx
# bundle moves with it (brain-afm loads it from its own directory).
#
# D6 DISCIPLINE, UNCHANGED AND EXTENDED: this lane runs OPERATOR-SIDE only.
# The public Actions never sign anything, never hold the Apple Distribution
# or Mac Installer Distribution certificates, never see the provisioning
# profile. There is no workflow that calls this script.
#
# ── THE FAIL-CLOSED PRECONDITIONS (each refusal names what is missing) ────
#
#   1. The Apple DISTRIBUTION identity ("Apple Distribution: Mark Fietje
#      (JHB4UNPL3G)") — NOT the Developer ID identity; the store re-signs,
#      but the upload must carry the distribution signature.
#   2. The provisioning profile for `com.stewardmem.shell.mas` (sandbox
#      capability on) — the operator exports it from the developer portal;
#      this lane validates that its embedded application-identifier matches
#      the overlay's bundle id BEFORE building, so a stale profile costs
#      nothing to discover.
#   3. `productbuild` and the Transporter (`iTMSTransporter`) for submission.
#
# ── THE ORDER ─────────────────────────────────────────────────────────────
#   preflight (identity, profile, tools) → build (mas feature + overlay +
#   entitlements, ad-hoc-rejected: the distribution identity signs) → verify
#   (entitlements ON the binary; sandbox key present; updater ABSENT; privacy
#   manifest present; EVERY nested Mach-O distribution-signed) → pkg → submit.
#
set -euo pipefail

cd "$(dirname "$0")/.."

PROFILE=""
HELPER_PROFILE=""
API_ISSUER=""
API_KEY=""
BUILD_NUMBER_OVERRIDE=""
DRY_RUN=0
ENHANCED_SECURITY=0
while [[ $# -gt 0 ]]; do
  case "$1" in
    --profile) PROFILE="$2"; shift 2 ;;
    # The brain-afm helper's OWN profile (App ID com.stewardmem.shell.mas.afm):
    # the private-cloud-compute key needs one, and only the helper app holds it.
    --helper-profile) HELPER_PROFILE="$2"; shift 2 ;;
    # The ASC API credentials (App Store Connect → Users and Access →
    # Integrations → App Store Connect API): the ISSUER id and the KEY id.
    # The .p8 PRIVATE key itself is fetched by Transporter from
    # ~/.appstoreconnect/private_keys/ (where Xcode/Transporter put it) or
    # via APPLE_API_KEY_PATH — the key IDs are identifiers, not secrets, but
    # they are passed as ARGUMENTS, never committed.
    --api-issuer) API_ISSUER="$2"; shift 2 ;;
    --api-key) API_KEY="$2"; shift 2 ;;
    # Optional pinned CFBundleVersion (e.g. --build-number 2 for the readable
    # "1.0.0 (2)" pair in ASC). Default stays the date+time stamp: unique per
    # run without the operator having to count. ASC refuses a duplicate
    # version+build pair, so an override must never reuse a processed number.
    --build-number) BUILD_NUMBER_OVERRIDE="$2"; shift 2 ;;
    --dry-run) DRY_RUN=1; shift ;;
    --enhanced-security) ENHANCED_SECURITY=1; shift ;;
    *) echo "usage: $0 --profile <embedded.provisionprofile> --helper-profile <StewardMem_MAS_AFM.provisionprofile> [--api-issuer <id> --api-key <keyid>] [--build-number <n>] [--dry-run] [--enhanced-security]" >&2; exit 2 ;;
  esac
done

fail() { echo "error: $1" >&2; exit 1; }

# ── 1. The distribution identity ──────────────────────────────────────────
# The store's upload signature. NOT the Developer ID identity — a MAS upload
# signed with it is refused by ASC, and a refusal after the build is an hour
# of runners spent learning what `security` knew for free.
IDENTITY_LINE="$(security find-identity -v -p codesigning 2>/dev/null | grep 'Apple Distribution' | head -1 || true)"
[[ -n "$IDENTITY_LINE" ]] || fail "no 'Apple Distribution' codesigning identity in the login keychain — create one in the developer portal (PLAN_MAS_FORK §5.1). Found only: $(security find-identity -v -p codesigning 2>/dev/null | grep -c '"' || echo 0) identity/identities, none Apple Distribution."
# The identity NAME is what codesign and the bundler both take: strip the
# hash, keep the common name, and EXPORT it — the build below must sign with
# THIS identity, not fall back to ad-hoc (a silent ad-hoc fallback would
# fail only at ASC, the expensive place).
SIGNING_IDENTITY="${IDENTITY_LINE#*\"}"
SIGNING_IDENTITY="${SIGNING_IDENTITY%\"}"
export APPLE_SIGNING_IDENTITY="$SIGNING_IDENTITY"
echo ">> distribution identity: $SIGNING_IDENTITY"

# ── 2. The provisioning profile ───────────────────────────────────────────
[[ -n "$PROFILE" ]] || fail "no --profile given — export the provisioning profile for com.stewardmem.shell.mas from the developer portal (§5.3) and pass its path."
[[ -f "$PROFILE" ]] || fail "the provisioning profile does not exist: $PROFILE"
# The profile's application-identifier: the CMS-decoded profile is an XML
# plist whose key LITERALLY contains dots (`com.apple.application-identifier`),
# which plutil's key-path syntax cannot address (measured: every quoted-key
# path form returns "no value at that key path"). The grep is the extractor
# — proven against the real StewardMem_MAS profile on 2026-10-31.
PROFILE_APP_ID="$(security cms -D -i "$PROFILE" 2>/dev/null | grep -A 1 'com.apple.application-identifier' | tail -1 | sed -e 's/.*<string>//' -e 's|</string>.*||' -e 's/^[[:space:]]*//' || true)"
[[ "$PROFILE_APP_ID" == "JHB4UNPL3G.com.stewardmem.shell.mas" ]] || fail "the profile's application-identifier is '${PROFILE_APP_ID:-unreadable}' — expected JHB4UNPL3G.com.stewardmem.shell.mas. A stale or wrong-app profile must be refused BEFORE the build, not by ASC afterwards."
echo ">> profile verified: $PROFILE_APP_ID"

# ── 2b. The brain-afm helper's provisioning profile ───────────────────────
# The helper's App ID, and the key it exists for, are BOTH checked on the
# decoded profile BEFORE the build: a profile without the PCC key signs a
# helper that is killed at its first escalated turn, and a profile for
# another App ID is refused by codesign an hour from now.
HELPER_BUNDLE_ID="com.stewardmem.shell.mas.afm"
HELPER_APP_ID="JHB4UNPL3G.$HELPER_BUNDLE_ID"
HELPER_ENTITLEMENTS="shell/src-tauri/Entitlements-afm-helper.plist"
PCC_KEY="com.apple.developer.private-cloud-compute"
[[ -n "$HELPER_PROFILE" ]] || fail "no --helper-profile given — export the Mac App Store profile for $HELPER_BUNDLE_ID (Private Cloud Compute capability on) and pass its path."
[[ -f "$HELPER_PROFILE" ]] || fail "the helper's provisioning profile does not exist: $HELPER_PROFILE"
# The same extractor as above, on the CMS-decoded XML.
HELPER_XML="$(security cms -D -i "$HELPER_PROFILE" 2>/dev/null || true)"
HELPER_PROFILE_APP_ID="$(grep -A 1 'com.apple.application-identifier' <<<"$HELPER_XML" | tail -1 | sed -e 's/.*<string>//' -e 's|</string>.*||' -e 's/^[[:space:]]*//' || true)"
[[ "$HELPER_PROFILE_APP_ID" == "$HELPER_APP_ID" ]] || fail "the helper profile's application-identifier is '${HELPER_PROFILE_APP_ID:-unreadable}' — expected $HELPER_APP_ID."
# The key must be GRANTED (true), not merely mentioned.
grep -A 1 "$PCC_KEY" <<<"$HELPER_XML" | tail -1 | grep '<true' >/dev/null \
  || fail "the helper profile does not grant $PCC_KEY — enable 'Access to models on Private Cloud Compute' on the $HELPER_BUNDLE_ID App ID and regenerate the profile."
echo ">> helper profile verified: $HELPER_PROFILE_APP_ID, $PCC_KEY granted"

# ── 3. The tools ──────────────────────────────────────────────────────
command -v productbuild >/dev/null 2>&1 || fail "productbuild not found (Xcode command-line tools)."
# Transporter's CLI is not on the default PATH (it lives inside the app
# bundle); the lane extends PATH with the well-known location rather than
# requiring the operator to export anything.
if ! command -v iTMSTransporter >/dev/null 2>&1 && [[ -x "/Applications/Transporter.app/Contents/itms/bin/iTMSTransporter" ]]; then
  export PATH="/Applications/Transporter.app/Contents/itms/bin:$PATH"
fi
command -v iTMSTransporter >/dev/null 2>&1 || fail "iTMSTransporter not found — install the Transporter app (the submission tool); this lane does not invent a submission path."
# The INSTALLER signature (a second identity, a second portal act): ASC
# refuses an unsigned installer pkg, and `productbuild --sign` wants the
# installer certificate by name. NOT found under `-p codesigning`: the
# installer cert carries Apple's installer-signing EKU (measured:
# 1.2.840.113635.100.4.9), which the codesigning policy filter excludes by
# design — the first drill caught the lane refusing a valid identity. The
# unfiltered valid-identity list is the source.
INSTALLER_IDENTITY="$(security find-identity -v 2>/dev/null | grep -E 'Mac Installer Distribution|3rd Party Mac Developer Installer' | head -1 || true)"
[[ -n "$INSTALLER_IDENTITY" ]] || fail "no Mac Installer Distribution identity in the keychain — create one in the developer portal (§5.1); the store's installer pkg must carry it."
INSTALLER_NAME="${INSTALLER_IDENTITY#*\"}"
INSTALLER_NAME="${INSTALLER_NAME%\"}"
echo ">> installer identity: $INSTALLER_NAME"

# ── 3b. The staged kernel and brain-afm ───────────────────────────────
# This lane PACKS the staged files, it never rebuilds them. On 2026-12-15 it
# packed the day before's kernel, which could not find the helper app, and
# every other check passed. So a stage older than its own sources is refused.
node shell/scripts/sidecar.mjs check-staged \
  || fail "the staged kernel or brain-afm is not what this tree builds (named above). Run: node shell/scripts/sidecar.mjs stage"

if [[ "$DRY_RUN" == "1" ]]; then
  echo ">> dry-run: preflight green (identity, profile $PROFILE_APP_ID, tools). Stopping before the build."
  exit 0
fi

# ── 4. The build: mas feature + appstore overlay + the profile ────────────
# The profile overlay is GENERATED here (never committed): config merging is
# additive per key, so the profile rides its own tiny config whose only job
# is to place `embedded.provisionprofile` inside Contents/.
STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT
cp "$PROFILE" "$STAGE/embedded.provisionprofile"
# The BUILD NUMBER (CFBundleVersion): ASC refuses a re-upload whose
# version+build pair already exists, so every lane run carries a fresh,
# monotonically increasing build number. ONE computation (the earlier draft
# computed date+time twice — a minute boundary between them could stamp the
# overlay and the record file with DIFFERENT numbers). Default: date+time —
# sortable, unique per run. --build-number pins a readable number (e.g. 2).
if [[ -n "$BUILD_NUMBER_OVERRIDE" ]]; then
  BUILD_NUMBER="$BUILD_NUMBER_OVERRIDE"
  [[ "$BUILD_NUMBER" =~ ^[0-9]+(\.[0-9]+){0,2}$ ]] || fail "--build-number '$BUILD_NUMBER' is not a valid CFBundleVersion (Apple: one to three period-separated integers)."
else
  BUILD_NUMBER="$(date +%Y%m%d%H%M)"
fi
cat > "$STAGE/tauri.appstore.profile.conf.json" <<JSON
{
  "bundle": {
    "macOS": {
      "files": {
        "embedded.provisionprofile": "$STAGE/embedded.provisionprofile"
      },
      "bundleVersion": "$BUILD_NUMBER"
    }
  }
}
JSON
echo ">> build number: $BUILD_NUMBER"
echo -n "$BUILD_NUMBER" > "$STAGE/build-number.txt"

node shell/scripts/native.mjs stage || fail "the native kit could not be staged"
echo ">> building the MAS edition (mas feature, appstore overlay)…"
# `--target` is PINNED, not implied: without it the bundler outputs to
# target/release/bundle/ (no triple), while the verification below inspects
# the triple-qualified path — a mismatch that once had the lane verifying
# the DIRECT channel's old bundle (no entitlements) and refusing a perfect
# MAS build. The explicit triple makes the output path the one the lane
# verifies, and matches the direct lane's own convention.
( cd shell && SHELL_BUILD_DIR=build-app pnpm tauri build \
    --target aarch64-apple-darwin \
    --config '{"build":{"frontendDist":"../build-app"}}' \
    --config src-tauri/tauri.appstore.conf.json \
    --config "$STAGE/tauri.appstore.profile.conf.json" \
    --features mas )

APP="shell/src-tauri/target/aarch64-apple-darwin/release/bundle/macos/StewardMem.app"
[[ -d "$APP" ]] || fail "the MAS bundle did not appear at $APP"
# gjc is EXCLUDED from the App Store lane (rp8-replan W6, the operator's
# decision B, 2026-12-03): it ships in the Developer ID app with its own
# JIT entitlements and no sandbox, which the store's sandbox law forbids.
# If the macOS overlay's externalBin carried it into this build, it leaves
# the bundle here, before the nested re-sign and the re-seal below.
rm -f "$APP/Contents/MacOS/gjc"
[[ ! -e "$APP/Contents/MacOS/gjc" ]] || fail "gjc is still in the MAS bundle — the App Store lane excludes it"
# stewardmem-detect is EXCLUDED too (the 2026-12-14 drill's finding): its
# module is compiled out of the mas shell, but the bundler auto-bundles
# EVERY cargo bin under src/bin/, so the binary still landed in
# Contents/MacOS — dead weight a reviewer can see. Same law as gjc: it
# leaves the bundle before the nested re-sign and the re-seal.
rm -f "$APP/Contents/MacOS/stewardmem-detect"
[[ ! -e "$APP/Contents/MacOS/stewardmem-detect" ]] || fail "stewardmem-detect is still in the MAS bundle — the App Store lane excludes it"
# The PRODUCT LAW: the store edition IS the app + kernel + bridge. externalBin
# lives in the appstore OVERLAY (the merge chain is base + appstore + profile
# overlay — tauri.macos.conf.json is NOT in it), so a config typo would ship a
# kernel-less app that only dies on the user's machine. Refuse HERE, on the
# bytes, named.
for b in brain-server brain-afm shell-vision shell-talk; do
  [[ -x "$APP/Contents/MacOS/$b" ]] \
    || fail "the sidecar $b is NOT in the bundle — the MAS merge chain lost externalBin; a kernel-less app must not be submitted."
done
[[ -f "$APP/Contents/Resources/binaries/SIDECAR_PROVENANCE.json" ]] \
  || fail "SIDECAR_PROVENANCE.json did not bundle — the kernel gate's sealed provenance would refuse at launch."

# ── THE BRAIN-AFM HELPER APP ─────────────────────────────────────────────
# The bundler lands brain-afm in Contents/MacOS like every sidecar. It leaves
# for Contents/Helpers/brain-afm.app BEFORE the nested sweep, so the sweep
# (everything in Contents/MacOS except the main binary) never signs it with
# the reduced sidecar set, and the helper is signed on its own terms below.
HELPER="$APP/Contents/Helpers/brain-afm.app"
HELPER_MACOS="$HELPER/Contents/MacOS"
mkdir -p "$HELPER_MACOS"
mv "$APP/Contents/MacOS/brain-afm" "$HELPER_MACOS/brain-afm"
[[ ! -e "$APP/Contents/MacOS/brain-afm" ]] || fail "brain-afm is still in Contents/MacOS — the PCC key cannot ride a bare nested executable."
# The helper's profile embeds in ITS Contents, exactly where codesign and
# the system look for it; a stale copy from an earlier lane run never
# survives.
cp "$HELPER_PROFILE" "$HELPER/Contents/embedded.provisionprofile"
# THE COPY CARRIES ITS ATTRIBUTES (ITMS-91009, measured 2026-12-15): `cp`
# brings com.apple.quarantine along from a profile saved by the browser, and
# Apple refuses the whole upload for one quarantined file. The EMBEDDED copy
# is stripped here; the file in the operator's folder is never touched.
xattr -c "$HELPER/Contents/embedded.provisionprofile" \
  || fail "the embedded profile's extended attributes could not be cleared — ITMS-91009 would refuse the upload."
cat > "$HELPER/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleExecutable</key><string>brain-afm</string>
  <key>CFBundleIdentifier</key><string>$HELPER_BUNDLE_ID</string>
  <key>CFBundleName</key><string>brain-afm</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>1.0.0</string>
  <key>CFBundleVersion</key><string>$BUILD_NUMBER</string>
  <key>LSMinimumSystemVersion</key><string>27.0</string>
  <key>LSUIElement</key><true/>
</dict>
</plist>
PLIST
plutil -lint "$HELPER/Contents/Info.plist" >/dev/null \
  || fail "the helper's Info.plist does not lint — the wrap is broken."
[[ -x "$HELPER_MACOS/brain-afm" ]] \
  || fail "the wrapped helper carries no executable brain-afm."
mkdir -p "$HELPER/Contents/Resources"
cp shell/src-tauri/privacy/brain-afm/PrivacyInfo.xcprivacy "$HELPER/Contents/Resources/PrivacyInfo.xcprivacy"
xattr -c "$HELPER/Contents/Resources/PrivacyInfo.xcprivacy" \
  || fail "the helper's privacy manifest keeps its extended attributes; ITMS-91009 would refuse the upload."
plutil -lint "$HELPER/Contents/Resources/PrivacyInfo.xcprivacy" >/dev/null \
  || fail "the helper's privacy manifest does not lint."

# ── THE METALLIB BUNDLE LAW (round 21, 2026-11-15) ─────────────────────
# brain-afm loads mlx-swift_Cmlx.bundle from the directory of the INVOKED
# path; without it the child dies at first MLX use ("Failed to load the
# default metallib … library not found", exit 255) — the exact failure that
# killed both serving-kernel writer turns on 2026-11-15. The placement
# follows brain-afm into the helper (the tauri conf carries NO MacOS files
# mapping — the bundler's own seal refuses an unsigned nested bundle there,
# measured, Posture L 2026-11-15); copy-only here, because the helper's own
# signing below seals it.
scripts/stage-metallib-bundle.sh "$APP" --staged shell/src-tauri/binaries
[[ -d "$HELPER_MACOS/mlx-swift_Cmlx.bundle" ]] \
  || fail "mlx-swift_Cmlx.bundle is NOT beside brain-afm in the helper app — the writer tier would die at first MLX use (exit 255); the metallib law refuses."
[[ -f "$HELPER_MACOS/mlx-swift_Cmlx.bundle/Contents/Resources/default.metallib" ]] \
  || fail "the bundled mlx-swift_Cmlx.bundle carries no default.metallib — the resource bundle without its metallib is the broken shape; refusing."
[[ ! -e "$APP/Contents/MacOS/mlx-swift_Cmlx.bundle" ]] \
  || fail "mlx-swift_Cmlx.bundle is still in Contents/MacOS — it belongs beside brain-afm in the helper app."

# ── THE HELPER'S OWN SEAL (inside-out, before the main sweep) ────────────
# 1. The resource bundle, plain: codesign accepts --entitlements on a
#    resource-only bundle and silently drops them (measured 2026-12-09), so
#    there is nothing to grant; seal + runtime + timestamp.
# 2. The helper app, with Entitlements-afm-helper.plist: app-sandbox +
#    inherit, the PCC key, and its own application-identifier /
#    team-identifier — authorized by the embedded profile, which is why the
#    helper IS an app bundle.
IDENTITY_NAME="${IDENTITY_LINE#*\"}"
IDENTITY_NAME="${IDENTITY_NAME%\"}"
[[ ! -d "$HELPER_MACOS/mlx-swift_Cmlx.bundle/Contents/MacOS" ]] \
  || fail "mlx-swift_Cmlx.bundle carries Contents/MacOS — a resource-only bundle grew an executable; extend the sidecar law to it before shipping."
codesign --force --options runtime --timestamp \
  --sign "$IDENTITY_NAME" "$HELPER_MACOS/mlx-swift_Cmlx.bundle" \
  || fail "the helper's mlx-swift_Cmlx.bundle could not be signed."
codesign --force --options runtime --timestamp \
  --entitlements "$HELPER_ENTITLEMENTS" \
  --sign "$IDENTITY_NAME" "$HELPER" \
  || fail "the brain-afm helper app could not be signed with its own entitlements — check that its profile matches $HELPER_APP_ID."
node shell/scripts/extension.mjs jobs "$APP" \
  || fail "the job status extension could not be built for this app."
node shell/scripts/extension.mjs place "$APP" --sign "$IDENTITY_NAME" \
  || fail "the app's extensions could not be placed and sealed."

# ── THE NESTED-EXECUTABLE LAW (ITMS-90885, 2026-10-31) ─────────────────
# Tauri signed EVERY Mach-O with the FULL entitlements — including
# com.apple.application-identifier on the nested sidecars. A nested
# executable carrying an application-identifier but no provisioning profile
# of its own is REFUSED for TestFlight (a BARE nested executable has
# nowhere to hold one; the wrapped helper below carries its own). Fix: re-sign
# the sidecars with the REDUCED entitlements (app-sandbox + inherit only, NO
# identity keys), then re-sign the parent — nested-binary changes require
# re-sealing the bundle. brain-afm is NOT in this sweep: it left for its
# helper app above and carries its own identity keys under its own profile.
# THE SWEEP IS EXHAUSTIVE, NOT BY NAME: the bundler auto-bundles EVERY cargo
# bin under src/bin/ (measured on the tauri-cli 2.12.4 source,
# get_binaries(): it reads src/bin/ itself, independent of externalBin) —
# brain-shell, brain-server AND stewardmem-detect all land in
# Contents/MacOS. A by-name loop that misses one ships ITMS-90885 again:
# sign() applies the FULL entitlements (application-identifier included) to
# EVERY nested Mach-O. Re-sign each nested executable (everything in
# Contents/MacOS except the main binary) with the REDUCED entitlements.
MAIN_BIN="$(plutil -extract CFBundleExecutable raw "$APP/Contents/Info.plist")"
shopt -s nullglob
NESTED_BINS=("$APP/Contents/MacOS/"*)
shopt -u nullglob
for f in "${NESTED_BINS[@]}"; do
  b="$(basename "$f")"
  [[ "$b" == "$MAIN_BIN" ]] && continue
  [[ -x "$f" ]] || continue
  if [[ -d "$f" ]]; then
    # NO directory skip here: mlx-swift_Cmlx.bundle (the metallib law, round
    # 21) is a nested CODE bundle in MacOS — the parent's seal refuses it
    # unsigned (measured, Posture L 2026-11-15). But the REDUCED
    # ENTITLEMENTS ARE NOT PART OF ITS LAW: codesign ACCEPTS --entitlements
    # on a resource-only bundle with exit 0 (round 21's measurement) yet
    # SILENTLY DROPS them (measured 2026-12-09, Xcode 27.2: after the
    # accepted signing pass, `-d --entitlements -` prints no block at all).
    # They are void there anyway — no Mach-O, no process, no sandbox to
    # grant, no application-identifier for ITMS-90885 to demand a profile
    # for. Sign it plain (seal + runtime flag + timestamp), and refuse if
    # it ever grows an executable — that Mach-O belongs to the sidecar law.
    [[ ! -d "$f/Contents/MacOS" ]] \
      || fail "the nested bundle $b carries Contents/MacOS — a resource-only bundle grew an executable; extend the sidecar law to it before shipping."
    codesign --force --options runtime --timestamp \
      --sign "$IDENTITY_NAME" "$f" \
      || fail "the nested bundle $b could not be re-signed."
  else
    codesign --force --options runtime --timestamp \
      --entitlements shell/src-tauri/Entitlements-sidecar.plist \
      --sign "$IDENTITY_NAME" "$f" \
      || fail "the nested executable $b could not be re-signed with the reduced entitlements."
  fi
done
codesign --force --options runtime --timestamp \
  --entitlements shell/src-tauri/Entitlements.plist \
  --sign "$IDENTITY_NAME" "$APP" \
  || fail "the bundle could not be re-sealed after the nested re-sign."
MEASURING=()
[[ "$ENHANCED_SECURITY" == "1" ]] && MEASURING=(--measuring)
scripts/enhanced-security.sh apply --app "$APP" --sign "$IDENTITY_NAME" ${MEASURING[@]+"${MEASURING[@]}"} \
  --evidence docs/MACOS_27_ENHANCED_SECURITY_EVIDENCE.md \
  || fail "the Enhanced Security keys could not be signed in (named above)."
echo ">> nested executables re-signed: app-sandbox + inherit, NO application-identifier (ITMS-90885)"
echo ">> brain-afm helper app signed: app-sandbox + inherit + the PCC key, under its own profile"

# ── 5. The verification: the store's shape, ON the bytes ──────────────────
echo ">> verifying the MAS edition's shape…"
node shell/scripts/native.mjs siri "$APP" \
  || fail "siri_findings: the app's actions are not ready for Siri (named above)."
node shell/scripts/privacy-manifest.mjs scan --bundle "$APP" \
  || fail "the privacy manifests and the app's programs do not agree (named above)."
# NO QUARANTINE ANYWHERE (ITMS-91009). One file with com.apple.quarantine
# fails Apple's processing half an hour after upload, so the whole bundle is
# walked here, after every copy and every signature. Read-only on the tree:
# a hit is a refusal, naming the file, never a silent strip.
QUARANTINED="$(xattr -rl "$APP" 2>/dev/null | grep -c 'com.apple.quarantine' || true)"
[[ "$QUARANTINED" == "0" ]] \
  || fail "$QUARANTINED file(s) in the app carry com.apple.quarantine (ITMS-91009): $(xattr -rl "$APP" 2>/dev/null | grep -B1 'com.apple.quarantine' | grep -v '^--$' | cut -c1-200 | head -4)"
# NOTE on the greps: NO `-q`. Under `set -o pipefail`, `grep -q` closing its
# stdin on the first match SIGPIPEs `codesign` mid-write (exit 141), and the
# pipeline reads as failure EVEN WHEN THE MATCH SUCCEEDED — the first drill
# failed on whichever arm matched first (the entitlements arm, then the
# identity arm). `grep >/dev/null` reads the whole stream; the exit code is
# then the match's alone.
codesign -d --entitlements :- "$APP" 2>/dev/null | grep 'com.apple.security.app-sandbox' >/dev/null \
  || fail "the bundle's entitlements do not carry app-sandbox — the store build is the sandboxed one; refusing to ship an unsandboxed edition."
STORE_FILE_KEYS="com.apple.security.files.bookmarks.app-scope com.apple.security.files.user-selected.read-write"
FILE_KEYS="$(codesign -d --entitlements :- "$APP" 2>/dev/null | grep -o 'com\.apple\.security\.files\.[A-Za-z0-9._-]*' | sort -u | paste -sd ' ' - || true)"
[[ "$FILE_KEYS" == "$STORE_FILE_KEYS" ]] \
  || fail "the bundle's file entitlements are '$FILE_KEYS'; the store edition carries exactly $STORE_FILE_KEYS."
codesign -dvv "$APP" 2>&1 | grep 'Authority=Apple Distribution' >/dev/null \
  || fail "the bundle is not signed with the Apple Distribution identity."
codesign -dvv "$APP" 2>&1 | grep 'Identifier=com.stewardmem.shell.mas' >/dev/null \
  || fail "the bundle id is not the store edition's — the overlay's distinct identifier did not apply."
[[ -f "$APP/Contents/Resources/PrivacyInfo.xcprivacy" ]] \
  || fail "the privacy manifest is missing from Contents/Resources — the ASC upload would take ITMS-91053."
[[ -f "$HELPER/Contents/Resources/PrivacyInfo.xcprivacy" ]] \
  || fail "brain-afm.app carries no privacy manifest in its Contents/Resources; the ASC upload would take ITMS-91053 for the helper."
plutil -p "$APP/Contents/Info.plist" | grep -q 'ITSAppUsesNonExemptEncryption' \
  || fail "ITSAppUsesNonExemptEncryption is missing from Info.plist."
# THE REQUIREMENTS, on the bytes: macOS 27 or later, Apple silicon only. The
# system enforces both from these keys, so a build without them would install
# on a Mac where the Private Cloud Compute API does not exist.
[[ "$(plutil -extract LSMinimumSystemVersion raw "$APP/Contents/Info.plist")" == "27.0" ]] \
  || fail "LSMinimumSystemVersion is not 27.0 — the store edition requires macOS 27."
[[ "$(plutil -extract LSRequiresNativeExecution raw "$APP/Contents/Info.plist")" == "true" ]] \
  || fail "LSRequiresNativeExecution is missing — the store edition is Apple silicon only."
for wanted in 'NSMicrophoneUsageDescription ..*' 'CFBundleURLTypes stewardmem' 'CFBundleDocumentTypes md'; do
  plutil -extract "${wanted%% *}" xml1 -o - "$APP/Contents/Info.plist" 2>/dev/null \
    | grep "<string>${wanted#* }</string>" >/dev/null \
    || fail "info_plist_key_missing: ${wanted%% *} is missing from the built Info.plist, or does not say ${wanted#* }."
done
for f in "$APP/Contents/MacOS/"* "$HELPER_MACOS/brain-afm"; do
  [[ -f "$f" && -x "$f" ]] || continue
  [[ "$(lipo -archs "$f")" == "arm64" ]] \
    || fail "$(basename "$f") is not arm64-only: $(lipo -archs "$f")"
done
# The nested-executable law, witnessed EXHAUSTIVELY: NO Mach-O in
# Contents/MacOS except the main executable may carry an
# application-identifier (ITMS-90885 refuses TestFlight for a nested Mach-O
# with an identity entitlement but no profile of its own). The sweep is
# dynamic — a future src/bin/ addition is covered, not forgotten.
for f in "${NESTED_BINS[@]}"; do
  b="$(basename "$f")"
  [[ "$b" == "$MAIN_BIN" ]] && continue
  [[ -x "$f" ]] || continue
  if codesign -d --entitlements - "$f" 2>/dev/null | grep 'application-identifier' >/dev/null; then
    fail "the nested executable $b carries an application-identifier — ITMS-90885 will refuse TestFlight."
  fi
  if [[ -d "$f" ]]; then
    # A resource-only bundle has NO entitlement slot (codesign drops them
    # silently, and they are void there — see the sweep). Its law: its own
    # seal verifies, and that is the seal the parent embeds.
    codesign --verify --strict "$f" 2>/dev/null \
      || fail "the nested bundle $b fails its own seal — the parent's seal would refuse it, or ASC after."
  else
    codesign -d --entitlements - "$f" 2>/dev/null | grep 'app-sandbox' >/dev/null \
      || fail "the nested executable $b lost its sandbox entitlement in the re-sign."
    # Without inherit the sandboxed kernel dies at launch (SIGTRAP in
    # _libsecinit_appsandbox, measured 2026-12-14).
    codesign -d --entitlements - "$f" 2>/dev/null | grep 'com.apple.security.inherit' >/dev/null \
      || fail "the nested executable $b lacks com.apple.security.inherit — a helper a sandboxed app launches dies at launch without it."
  fi
done
# The excision, proven on the bytes: the updater's own strings (its source
# paths and its error prose, measured in the direct binary) must not appear
# in the mas binary at all — the plugin, its commands and its module are
# compiled out under the feature, and this is the post-build witness.
if strings "$APP/Contents/MacOS/brain-shell" \
    | grep -E 'tauri-plugin-updater|Updater does not have any endpoints' >/dev/null; then
  fail "the updater's code is IN the mas binary — the excision did not apply."
fi
# THE HELPER'S LAW, on the bytes. The private-cloud-compute key must be on
# the helper and NOWHERE ELSE: a bare nested executable that carries it is
# killed at launch, so the sweep above must have kept it off the others.
HELPER_ENTS="$(codesign -d --entitlements - "$HELPER" 2>/dev/null || true)"
grep "$PCC_KEY" <<<"$HELPER_ENTS" >/dev/null \
  || fail "the brain-afm helper does not carry $PCC_KEY — the escalated tier would read 'refused' on every machine."
grep 'com.apple.security.app-sandbox' <<<"$HELPER_ENTS" >/dev/null \
  || fail "the brain-afm helper lost its sandbox entitlement."
# Without inherit the helper dies with SIGTRAP when the kernel spawns it.
grep 'com.apple.security.inherit' <<<"$HELPER_ENTS" >/dev/null \
  || fail "the brain-afm helper lacks com.apple.security.inherit — it dies at launch without it."
grep "com.apple.application-identifier" <<<"$HELPER_ENTS" >/dev/null \
  && grep "$HELPER_APP_ID" <<<"$HELPER_ENTS" >/dev/null \
  || fail "the brain-afm helper's application-identifier is not $HELPER_APP_ID."
grep 'com.apple.developer.team-identifier' <<<"$HELPER_ENTS" >/dev/null \
  || fail "the brain-afm helper carries no team-identifier."
grep 'com.apple.security.network' <<<"$HELPER_ENTS" >/dev/null \
  && fail "the brain-afm helper carries a network key — beside inherit it is killed at launch; the parent's sandbox grants what it inherits."
codesign -dvv "$HELPER" 2>&1 | grep 'Authority=Apple Distribution' >/dev/null \
  || fail "the brain-afm helper is not signed with the Apple Distribution identity."
codesign -dvv "$HELPER" 2>&1 | grep "Identifier=$HELPER_BUNDLE_ID" >/dev/null \
  || fail "the brain-afm helper's bundle id is not $HELPER_BUNDLE_ID."
[[ -f "$HELPER/Contents/embedded.provisionprofile" ]] \
  || fail "the brain-afm helper carries no embedded.provisionprofile — its identity keys need one."
# The EMBEDDED profile is re-read (not the file on disk): what ships must
# itself grant the key and name the helper's App ID.
HELPER_EMBEDDED_XML="$(security cms -D -i "$HELPER/Contents/embedded.provisionprofile" 2>/dev/null || true)"
grep -A 1 "$PCC_KEY" <<<"$HELPER_EMBEDDED_XML" | tail -1 | grep '<true' >/dev/null \
  || fail "the helper's EMBEDDED profile does not grant $PCC_KEY."
grep -A 1 'com.apple.application-identifier' <<<"$HELPER_EMBEDDED_XML" | tail -1 | grep "$HELPER_APP_ID" >/dev/null \
  || fail "the helper's EMBEDDED profile does not name $HELPER_APP_ID."
codesign --verify --strict "$HELPER" 2>/dev/null \
  || fail "the brain-afm helper fails its own seal — the parent's seal would refuse it, or ASC after."
for f in "${NESTED_BINS[@]}"; do
  [[ -x "$f" ]] || continue
  [[ ! -d "$f" ]] || continue
  codesign -d --entitlements - "$f" 2>/dev/null | grep "$PCC_KEY" >/dev/null \
    && fail "the nested executable $(basename "$f") carries the PCC key — a bare nested executable claiming it is killed at launch; it belongs to the brain-afm helper alone."
done

if [[ "$ENHANCED_SECURITY" == "1" ]]; then
  scripts/enhanced-security.sh entitlements --app "$APP"
  echo ">> a measuring build: $APP. It is not packaged and not uploaded."
  exit 0
fi
scripts/enhanced-security.sh entitlements --app "$APP" --evidence docs/MACOS_27_ENHANCED_SECURITY_EVIDENCE.md \
  || fail "a program carries Enhanced Security keys that its measurement does not allow (named above)."

echo ">> the MAS edition's shape is green: sandboxed, updater-free, manifest present."

# ── 6. The pkg ────────────────────────────────────────────────────────
echo ">> productbuild…"
PKG="target/StewardMem-MAS.pkg"
mkdir -p "$(dirname "$PKG")"
productbuild --component "$APP" /Applications "$PKG" --sign "$INSTALLER_NAME" \
  || fail "productbuild failed — the store's installer could not be built or signed."

# ── 7. The submission ───────────────────────────────────────────────
echo ">> submitting via Transporter (this is the operator's ASC record's door)…"
if [[ -z "$API_ISSUER" || -z "$API_KEY" ]]; then
  fail "no ASC API credentials given — pass --api-issuer <issuer-id> --api-key <key-id> (App Store Connect → Integrations → App Store Connect API; the .p8 private key must sit in ~/.appstoreconnect/private_keys/ or be given via APPLE_API_KEY_PATH). The legacy Apple-ID + app-specific-password shape is deliberately not offered: a password in a command line is the posture this repo declined."
fi
iTMSTransporter -m upload -assetFile "$PKG" \
  -apiIssuer "$API_ISSUER" -apiKey "$API_KEY" \
  || fail "the Transporter submission failed — inspect the ASC record; this lane does not retry."
# Record the uploaded build number so the second half of the lane
# (scripts/release-app-store-submit.py) attaches exactly this build.
printf %s "$BUILD_NUMBER" > target/StewardMem-MAS.build-number
echo ">> submitted. The ASC record, the 'Data Not Collected' privacy label, and the"
echo "   TestFlight Test Information are OPERATOR acts (§5) — code cannot do them."
echo "   Test Information says: chat answers on-device; a chat too long for the Mac"
echo "   goes to Apple's Private Cloud Compute only after the person allows it (the"
echo "   PCC entitlement IS granted in this build). A named model_unavailable"
echo "   refusal remains the DESIGNED posture on machines without Apple"
echo "   Intelligence, not a defect."
