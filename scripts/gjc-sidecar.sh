#!/usr/bin/env bash
# gjc-sidecar.sh — build gjc, the governed second body (rp8-replan W6), from
# its PINNED source, the way StewardMem ships it.
#
# gjc is gajae-code's coding agent (MIT; github.com/markfietje/gajae-code), a
# Bun-compiled binary with its Rust native addon embedded. It is never
# committed here (W-L8): CI builds it from the pin below, stamps a provenance
# record, and it ships INSIDE the Tools pkg and the Linux tarball, never as a
# release-page asset.
#
# Usage:
#   scripts/gjc-sidecar.sh [--source DIR] [--target ID] [--out DIR]
#     --source  the gajae-code checkout (default: $GJC_SOURCE, else
#               ~/Sites/gajae-code); it must sit at the pinned commit, clean
#     --target  darwin-arm64 | darwin-x64 | linux-x64 | linux-arm64
#               (default: this host; gjc embeds a HOST-built native addon, so
#               a target is built on its own runner)
#     --out     where the binary and its record land (default: target/gjc)
#
# Writes <out>/gjc-<target> and <out>/gjc-<target>.provenance.json:
#   {version, source_commit, bun, rust, target, sha256}
# Pins checked before anything builds: the source commit, Bun's version, the
# Rust toolchain the source pins. Any mismatch refuses by name.
set -euo pipefail

# ── the pins (one place: release.yml, release-app-sign.sh, install-service.sh,
#    sbom.sh and check-dist-sbom.sh read them from here) ───────────────────
GJC_VERSION="0.22.3"
GJC_SOURCE_COMMIT="5389a2dd3af9391b597198d0b7b775888cb4958b"
GJC_BUN_VERSION="1.4.5"
GJC_RUST_TOOLCHAIN="nightly-2026-08-12"

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SOURCE="${GJC_SOURCE:-$HOME/Sites/gajae-code}"
TARGET=""
OUT="$REPO/target/gjc"

die() { echo "gjc-sidecar: $*" >&2; exit 1; }

while [[ $# -gt 0 ]]; do
	case "$1" in
		--source) SOURCE="${2:?--source needs a directory}"; shift 2 ;;
		--target) TARGET="${2:?--target needs an id}"; shift 2 ;;
		--out) OUT="${2:?--out needs a directory}"; shift 2 ;;
		-h|--help) sed -n '2,23p' "$0"; exit 0 ;;
		*) die "unknown argument: $1" ;;
	esac
done

host_target() {
	local os arch
	case "$(uname -s)" in
		Darwin) os=darwin ;;
		Linux) os=linux ;;
		*) die "no gjc target for host OS $(uname -s)" ;;
	esac
	case "$(uname -m)" in
		arm64|aarch64) arch=arm64 ;;
		x86_64) arch=x64 ;;
		*) die "no gjc target for host arch $(uname -m)" ;;
	esac
	echo "$os-$arch"
}
HOST="$(host_target)"
TARGET="${TARGET:-$HOST}"
case "$TARGET" in
	darwin-arm64|darwin-x64|linux-x64|linux-arm64) ;;
	*) die "unknown target '$TARGET' (darwin-arm64 | darwin-x64 | linux-x64 | linux-arm64)" ;;
esac
[[ "$TARGET" == "$HOST" ]] ||
	die "target $TARGET is not this host ($HOST): gjc embeds a host-built native addon, so each target builds on its own runner"

# ── 1 · the pins hold, or nothing builds ─────────────────────────────────────
[[ -d "$SOURCE/.git" || -f "$SOURCE/.git" ]] || die "no git checkout at $SOURCE (set --source or GJC_SOURCE)"
head="$(git -C "$SOURCE" rev-parse HEAD)"
[[ "$head" == "$GJC_SOURCE_COMMIT" ]] ||
	die "source is at $head, the pin is $GJC_SOURCE_COMMIT — check out the pinned commit"
[[ -z "$(git -C "$SOURCE" status --porcelain --untracked-files=no)" ]] ||
	die "source has tracked changes — the build record names a commit, so the tree must be clean"
command -v bun >/dev/null 2>&1 || die "bun is not on PATH (the pin is $GJC_BUN_VERSION)"
bun_version="$(bun --version)"
[[ "$bun_version" == "$GJC_BUN_VERSION" ]] || die "bun is $bun_version, the pin is $GJC_BUN_VERSION"
command -v rustup >/dev/null 2>&1 || die "rustup is not on PATH (the native addon needs $GJC_RUST_TOOLCHAIN)"
pinned_toolchain="$(sed -n 's/^channel = "\(.*\)"/\1/p' "$SOURCE/rust-toolchain.toml" 2>/dev/null || true)"
[[ "$pinned_toolchain" == "$GJC_RUST_TOOLCHAIN" ]] ||
	die "the source pins Rust '${pinned_toolchain:-none}', this script pins $GJC_RUST_TOOLCHAIN — re-pin both together"
rust_version="$(cd "$SOURCE" && rustup run "$GJC_RUST_TOOLCHAIN" rustc --version)" ||
	die "the Rust toolchain $GJC_RUST_TOOLCHAIN is not installed (rustup toolchain install $GJC_RUST_TOOLCHAIN)"

# ── 2 · the build: gjc's own release path, one host target ──────────────────
echo "== gjc $GJC_VERSION @ ${GJC_SOURCE_COMMIT:0:9} for $TARGET (bun $bun_version, $rust_version) =="
# The native addon is built the way gajae-code's own CI builds it
# (`ci:build:native` with the target's platform, arch and variant; x64
# embeds the `baseline` variant), with the pinned toolchain's cargo first on
# PATH so a preinstalled cargo cannot win.
os="${TARGET%%-*}"
arch="${TARGET##*-}"
variant=""
[[ "$arch" == x64 ]] && variant="baseline"
toolchain_bin="$(dirname "$(rustup which --toolchain "$GJC_RUST_TOOLCHAIN" cargo)")"
(
	cd "$SOURCE"
	export PATH="$toolchain_bin:$PATH"
	bun install --frozen-lockfile
	TARGET_PLATFORM="$os" TARGET_ARCH="$arch" TARGET_VARIANTS="$variant" PI_NATIVE_PROFILE=dist \
		bun run ci:build:native
	bun scripts/ci-release-build-binaries.ts --targets "$TARGET"
)
# The build stages and then resets its embedded artifacts. Two tracked files
# may be rewritten by the build itself:
#   - packages/natives/native/diagnostic-artifact.json: the native build
#     records the addon's digest there (measured on macOS 2026-12-03).
#   - packages/natives/native/index.d.ts: the napi typings. On Linux the
#     native build regenerates them ("fixed 13 const enums in index.d.ts",
#     the first Linux run, v1.29.52). A .d.ts holds declarations only and is
#     never loaded at run time, so it cannot change the binary; index.js,
#     which is, stays under the refusal below. Its diff is printed first so
#     the run log keeps the evidence.
# Both are restored to the pinned commit's bytes; any OTHER tracked change
# means the record below would name the wrong source, so it refuses.
DIAG_RECORD="packages/natives/native/diagnostic-artifact.json"
NAPI_TYPINGS="packages/natives/native/index.d.ts"
moved="$(git -C "$SOURCE" status --porcelain --untracked-files=no |
	grep -v -e " $DIAG_RECORD\$" -e " $NAPI_TYPINGS\$" || true)"
[[ -z "$moved" ]] ||
	die "the build left tracked changes in $SOURCE beyond $DIAG_RECORD and $NAPI_TYPINGS — refusing to record a provenance for a tree that moved: $moved"
if ! git -C "$SOURCE" diff --quiet -- "$NAPI_TYPINGS"; then
	echo "gjc-sidecar: the build regenerated $NAPI_TYPINGS (declarations only; restored):" >&2
	git -C "$SOURCE" diff --stat -- "$NAPI_TYPINGS" >&2
	git -C "$SOURCE" diff -- "$NAPI_TYPINGS" | head -n 200 >&2 || true
fi
git -C "$SOURCE" checkout -- "$DIAG_RECORD" "$NAPI_TYPINGS"
[[ -z "$(git -C "$SOURCE" status --porcelain --untracked-files=no)" ]] ||
	die "the source tree is not back at the pinned commit after the build"
built="$SOURCE/packages/coding-agent/binaries/gjc-$TARGET"
[[ -f "$built" ]] || die "the build produced no $built"

# ── 3 · land it: temp + seal + atomic rename ────────────────────────────────
mkdir -p "$OUT"
dest="$OUT/gjc-$TARGET"
tmp="$OUT/.gjc-$TARGET.new.$$"
cp -f "$built" "$tmp"
chmod 755 "$tmp"
if [[ "$TARGET" == darwin-* ]]; then
	# A freshly copied executable carries com.apple.provenance and is
	# SIGKILLed at first exec (exit 137). Strip it, then ad-hoc seal WITH the
	# JIT entitlements a Bun binary needs under a hardened runtime (the
	# operator's Developer ID pass re-signs with the same file).
	xattr -d com.apple.provenance "$tmp" 2>/dev/null || true
	xattr -d com.apple.quarantine "$tmp" 2>/dev/null || true
	codesign --force --sign - --identifier gjc --entitlements "$REPO/scripts/gjc-entitlements.plist" "$tmp"
fi
mv -f "$tmp" "$dest"

# ── 4 · the witness: the landed bytes name the pinned version ───────────────
reported="$("$dest" --version 2>/dev/null | head -1 || true)"
[[ "$reported" == "gjc/$GJC_VERSION" ]] ||
	die "the landed binary reports '${reported:-nothing}', the pin is gjc/$GJC_VERSION"

sha="$( (command -v shasum >/dev/null && shasum -a 256 "$dest" || sha256sum "$dest") | awk '{print $1}')"
cat > "$dest.provenance.json" <<EOF
{
  "version": "$GJC_VERSION",
  "source_commit": "$GJC_SOURCE_COMMIT",
  "bun": "$bun_version",
  "rust": "$GJC_RUST_TOOLCHAIN",
  "target": "$TARGET",
  "sha256": "$sha"
}
EOF
echo "OK  $dest ($reported, sha256 $sha)"
echo "OK  $dest.provenance.json"
