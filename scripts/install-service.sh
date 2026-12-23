#!/usr/bin/env bash
# Build the release binary, install it to ~/.local/bin, and restart the
# launchd service so the running com.brain.server picks up the new binary.
# When the Tauri bundler has produced a StewardMem .app (universal release
# bundle dir), it is installed to /Applications as well — best-effort, so
# CLI-only installs keep working when no bundle exists.
#
# Usage: scripts/install-service.sh
#
# Always installs the kernel, the CLIs, the service and the /app web client
# (run `pnpm install` in shell/ once first). The desktop app is built only
# where its pinned gjc build, or a gajae-code checkout to make it from
# ($GJC_SOURCE, else ~/Sites/gajae-code), is present. BRAIN_DESKTOP_APP=1
# demands the app and BRAIN_DESKTOP_APP=0 leaves it out.
#
# Idempotent: safe to run repeatedly. A missing launchd plist at
# ~/Library/LaunchAgents/com.brain.server.plist is written once; an existing
# one is only edited key by key.
set -euo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN_NAME="brain-server"
SRC_BIN="$REPO/target/release/$BIN_NAME"
DEST_DIR="$HOME/.local/bin"
DEST_BIN="$DEST_DIR/$BIN_NAME"
# The Tools pkg's versioned layout (the selective installer's):
#   tools/<version>/<bin>, with ~/.local/bin/<bin> linked at the current
#   one and <bin>-<version> aliases pinned per version. A destination
#   symlink pointing in here is ADOPTED (the versioned install + flip,
#   install_bin below); a symlink anywhere else is refused.
TOOLS_ROOT="$HOME/Library/Application Support/StewardMem/tools"
# Operator CLIs shipped alongside the server: brain (doctor/bench/ingest),
# mcp (MCP bridge), bench (latency harness), brain-migrate-rehearse (v0.9.9
# Qualify — copy-and-verify migration rehearsal). All are tiny static-ish
# clients.
# v0.9.6: brain-connector-stub is always built; brain-connector-gh needs the
# connector-github feature (reqwest + jsonwebtoken deps).
CLI_BINS=("brain" "mcp" "bench" "brain-connector-stub")
# v0.9.9: brain-migrate-rehearse needs the `migrate` feature to compile. Built
# in the same `cargo build` invocation as the others via --features bench,migrate.
FEATURE_BINS=("brain-migrate-rehearse:migrate")
# Optional binaries that require extra features to build. Built best-effort:
# if the feature flag is off, the binary is just absent from target/release.
OPTIONAL_BINS=("brain-connector-gh:connector-github" "brain-connector-crm:connector-crm")
LABEL="com.brain.server"
PLIST="$HOME/Library/LaunchAgents/${LABEL}.plist"
TOKEN_FILE="$HOME/.config/brain-server/auth-token"
UID_NUM="$(id -u)"

log() { printf '>> %s\n' "$*"; }
ok()  { printf 'OK  %s\n' "$*"; }
die() { printf 'ERR %s\n' "$*" >&2; exit 1; }

# Decided once, up front. A checkout that is present but off its pin still
# means "this machine builds the app": the gjc step below refuses by name.
DESKTOP_APP="${BRAIN_DESKTOP_APP:-}"
if [[ -z "$DESKTOP_APP" ]]; then
	DESKTOP_APP=0
	if [[ -f "$REPO/target/gjc/gjc-darwin-arm64.provenance.json" || -n "${GJC_SOURCE:-}" || -e "$HOME/Sites/gajae-code/.git" ]]; then
		DESKTOP_APP=1
	fi
fi
[[ "$DESKTOP_APP" == "0" || "$DESKTOP_APP" == "1" ]] \
	|| die "BRAIN_DESKTOP_APP must be 0 or 1 (got: '$DESKTOP_APP')"

# 1. Build the release binary + operator CLIs.
#    `--features bench,migrate` are empty features (no extra deps) — they only
#    gate compilation of the bench + brain-migrate-rehearse binaries.
# v1.28.7: the compliance pack (Art.12/14/15/30 evidence tables + decision
# ledger) is built IN by default — the evidence surfaces are dormant without
# the feature, which is a deploy-drift trap. Set BRAIN_NO_COMPLIANCE_PACK=1
# to build without it.
COMPLIANCE_FEATURE="compliance-pack"
[[ "${BRAIN_NO_COMPLIANCE_PACK:-0}" = "1" ]] && COMPLIANCE_FEATURE=""
FEATURES="bench,migrate,rerank-tier${COMPLIANCE_FEATURE:+,$COMPLIANCE_FEATURE}"
# rerank-tier compiles the cross-encoder stage into the binary, but the RUNTIME
# gate is the profile: only enterprise/desktop/quality-local boot ever arms it
# (bootstrap.rs), so an edge host carries the code without ever paying for it.
log "building release binaries (features: $FEATURES)..."
( cd "$REPO" && cargo build --release --features "$FEATURES" \
    --bin "$BIN_NAME" --bin brain --bin mcp --bin bench --bin brain-connector-stub --bin brain-migrate-rehearse )
[[ -x "$SRC_BIN" ]] || die "build did not produce $SRC_BIN"

# 1b. Build optional binaries that need extra features. Best-effort: if the
#     operator didn't enable the feature, the binary is just absent and the
#     install step below skips it. The first build with a new feature pays the
#     dep-compile cost (~30-60s); subsequent builds are incremental.
for entry in "${OPTIONAL_BINS[@]}"; do
    bin="${entry%%:*}"
    feature="${entry##*:}"
    if [[ -x "$REPO/target/release/$bin" ]]; then
        log "$bin already built (feature $feature)"
    else
        log "building $bin (feature $feature)..."
        if ( cd "$REPO" && cargo build --release --features "$feature" --bin "$bin" ); then
            ok "$bin built"
        else
            log "$bin build failed (feature $feature not enabled?); skipping"
        fi
    fi
done

# 1c. The build's own version, measured ONCE and fail-closed: the
#     Tools-layout installs below name the versioned directory with it,
#     and an unparseable `--version` is a refusal, not an empty dir name
#     (the app gate's NEW_KERNEL law — a fact, never a hope).
BUILD_VERSION="$("$SRC_BIN" --version 2>/dev/null | awk '{print $2}')"
[[ "$BUILD_VERSION" =~ ^[0-9]+(\.[0-9]+)+$ ]] \
	|| die "cannot read the built version from $SRC_BIN --version (got: '${BUILD_VERSION:-nothing}') — refusing to install an unmeasurable binary"

# 1d. Build the desktop bundle from the same clean, versioned source as the
#     kernel. Staging refreshes the kernel sidecars and their sealed
#     provenance; Tauri then embeds that exact set in the .app. The stage
#     command intentionally refuses dirty trees because its provenance names
#     a commit, so local installs must run from a committed checkout.
if [[ "$DESKTOP_APP" == "1" ]]; then
	# gjc rides inside the app (rp8-replan W6, the operator's decision B), so
	# the stage refuses without the pinned gjc build. Build it when it is absent
	# (scripts/gjc-sidecar.sh refuses by name if its pins cannot be met: the
	# gajae-code checkout, Bun, the Rust toolchain); a stale build is refused by
	# the stage itself.
	if [[ ! -f "$REPO/target/gjc/gjc-darwin-arm64.provenance.json" ]]; then
		log "no pinned gjc build — building it (scripts/gjc-sidecar.sh)..."
		"$REPO/scripts/gjc-sidecar.sh" || die "gjc could not be built — the app ships gjc (decision B); fix the named pin and re-run"
	fi
	log "staging version-matched app sidecars..."
	( cd "$REPO" && node shell/scripts/sidecar.mjs stage )
	log "building StewardMem.app..."
	( cd "$REPO/shell" && pnpm tauri build --bundles app --target aarch64-apple-darwin )
	# gjc's OWN entitlements (decision B): the bundler signed Contents/MacOS/gjc
	# with the hardened runtime and none, and a Bun binary needs the JIT set.
	# Re-signed with the identity the bundler used, parent re-sealed.
	APP_BUILT="$REPO/shell/src-tauri/target/aarch64-apple-darwin/release/bundle/macos/StewardMem.app"
	GJC_SIGN_ID="${APPLE_SIGNING_IDENTITY:-$(node -e 'const c=JSON.parse(require("node:fs").readFileSync(process.argv[1],"utf8"));process.stdout.write(c?.bundle?.macOS?.signingIdentity??"-")' "$REPO/shell/src-tauri/tauri.macos.conf.json")}"
	"$REPO/scripts/seal-gjc-in-app.sh" "$APP_BUILT" --sign "$GJC_SIGN_ID" || die "gjc in the app could not be sealed with its entitlements"
	# Talk's listener and the app: the microphone key (TCC reads it on the app).
	"$REPO/scripts/seal-talk-in-app.sh" "$APP_BUILT" --sign "$GJC_SIGN_ID" || die "shell-talk in the app could not be sealed with its entitlements"
else
	log "desktop app NOT built: no pinned gjc build and no gajae-code checkout, or BRAIN_DESKTOP_APP=0 (the kernel service and /app install without it)"
fi
# Tauri's beforeBuildCommand leaves shell/build in the webview's root posture;
# the launchd-served /app seat needs the regular /app-prefixed shell build.
log "building the launchd-served /app client..."
( cd "$REPO/shell" && pnpm build ) \
	|| die "the /app client did not build -- install its dependencies first: (cd shell && pnpm install) -- then re-run"

# 1f. A first install has no launchd job yet. Written only when absent, after
#     the builds; the steps below fill in the environment. WorkingDirectory
#     is HOME because launchd's default, /, cannot hold a model cache.
# Seconds to wait for /health in step 4.
HEALTH_TRIES=90
if [[ ! -f "$PLIST" ]]; then
	# A first start downloads the models, the reranker among them, before it
	# listens. That takes minutes, not seconds.
	HEALTH_TRIES=1800
	mkdir -p "$(dirname "$PLIST")" "$HOME/Library/Logs"
	cat > "$PLIST" <<PLIST_EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
	<key>Label</key><string>${LABEL}</string>
	<key>ProgramArguments</key><array><string>${DEST_BIN}</string></array>
	<key>EnvironmentVariables</key><dict/>
	<key>WorkingDirectory</key><string>${HOME}</string>
	<key>RunAtLoad</key><true/>
	<key>KeepAlive</key><true/>
	<key>StandardOutPath</key><string>${HOME}/Library/Logs/brain-server.log</string>
	<key>StandardErrorPath</key><string>${HOME}/Library/Logs/brain-server.err.log</string>
</dict></plist>
PLIST_EOF
	plutil -lint "$PLIST" >/dev/null || die "the new plist does not parse: $PLIST"
	ok "wrote a new launchd job -> $PLIST"
fi

# 2. Install server + operator CLIs to ~/.local/bin
#    (decoupled from the checkout: survives cargo clean).
#    On macOS (Sonoma+), newly-written executables get a `com.apple.provenance`
#    xattr that Gatekeeper uses to SIGKILL the process on first exec. Strip it
#    so the binary is actually runnable.
mkdir -p "$DEST_DIR"
# Optional release-artifact verification (P2-10 posture): when the operator
# provides BRAIN_RELEASE_PUBKEY (minisign public key file) and a detached
# signature <binary>.minisig exists next to the source binary, every install
# is verified BEFORE it lands. Missing signature + pubkey = refuse (fail-
# closed); no pubkey configured = local-build trust (documented ceiling).
verify_signature() {
	src="$1"
	if [[ -z "${BRAIN_RELEASE_PUBKEY:-}" ]]; then
		return 0
	fi
	sig="$src.minisig"
	[[ -f "$sig" ]] || die "BRAIN_RELEASE_PUBKEY set but $sig missing — refusing unsigned artifact"
	command -v minisign >/dev/null 2>&1 || die "minisign not found; required to verify BRAIN_RELEASE_PUBKEY"
	minisign -Vm "$src" -p "$BRAIN_RELEASE_PUBKEY" || die "signature verification FAILED for $src"
	ok "verified $src against $BRAIN_RELEASE_PUBKEY"
}
# The post-landing treatment, shared by both landing shapes below: the
# xattr strips and the re-adhoc-sign. Same trust basis: the operator is
# installing brain-server on their own machine.
seal_binary() {
	# Strip the local-build provenance xattr (Gatekeeper SIGKILLs otherwise) AND
	# the downloaded-file quarantine xattr, so an operator who installs a
	# downloaded release artifact isn't blocked on first exec.
	xattr -d com.apple.provenance "$1" 2>/dev/null || true
	xattr -d com.apple.quarantine "$1" 2>/dev/null || true
	# macOS 27 (Tahoe, 26A434): a freshly-written ad-hoc binary can be refused
	# at exec by taskgated — "Taskgated Invalid Signature", exit 137, empty
	# stderr, nothing in the kernel log — even though `codesign -vv` validates
	# the file and a byte-identical re-install execs cleanly. Observed live on
	# the 2026-10-18 deploy: ~/.local/bin/mcp died on every spawn (the MCP
	# catalog showed the server exiting) until the file was re-signed or
	# re-installed. Re-adhoc-sign here so the exec-time verdict is minted at
	# install time; idempotent for an already-valid binary, same-trust (local
	# ad-hoc), fail-open like the strips above.
	codesign -f -s - "$1" >/dev/null 2>&1 || true
}
install_bin() {
	src="$1"; dest="$2"
	verify_signature "$src"
	# THE LANDING RULES (measured 2026-11-03): a plain `cp -f` through a
	# symlink destination writes THROUGH the link — the Tools pkg's
	# `~/.local/bin/brain-server -> ".../tools/1.29.40/brain-server"` had
	# its versioned binary overwritten in place by a local build: the
	# directory's name stopped naming its contents, the previous version's
	# bytes were gone, and the pkg's <name>-<version> alias pointed at the
	# liar. The destination's SHAPE is resolved first:
	#   • a real file — temp-copy + atomic rename (also removes cp's
	#     truncated-binary window when the destination is being served);
	#   • a symlink into the Tools layout — the pkg's OWN flow, adopted:
	#     the binary lands in tools/<BUILD_VERSION>/ and the link is
	#     re-pointed atomically; the pkg's <name>-<version> aliases are
	#     untouched and keep naming their own versions;
	#   • any other symlink — REFUSED, naming link and target: an unknown
	#     link's target is not ours to overwrite.
	if [[ -L "$dest" ]]; then
		target="$(readlink "$dest")"
		case "$target" in
			"$TOOLS_ROOT"/*)
				dir="$TOOLS_ROOT/$BUILD_VERSION"
				name="$(basename "$dest")"
				tmp="$dir/.$name.new.$$"
				mkdir -p "$dir"
				cp -f "$src" "$tmp"
				chmod +x "$tmp"
				seal_binary "$tmp"
				mv -f "$tmp" "$dir/$name"
				tmp_link="$dest.relink.$$"
				ln -s "$dir/$name" "$tmp_link"
				mv -f "$tmp_link" "$dest"
				ok "installed $dir/$name (versioned; $dest re-pointed)"
				;;
			*)
				die "refusing to write through the symlink $dest -> $target — only the Tools pkg layout ($TOOLS_ROOT) is adopted; remove the link or point it into $TOOLS_ROOT first"
				;;
		esac
		return
	fi
	tmp="$dest.new.$$"
	cp -f "$src" "$tmp"
	chmod +x "$tmp"
	seal_binary "$tmp"
	mv -f "$tmp" "$dest"
	ok "installed $dest"
}
install_bin "$SRC_BIN" "$DEST_BIN"
for bin in "${CLI_BINS[@]}"; do
	src="$REPO/target/release/$bin"
	[[ -x "$src" ]] || die "build did not produce $src"
	install_bin "$src" "$DEST_DIR/$bin"
done
# v0.9.9: feature-gated CLI bins (built in the main cargo line, so they exist).
for entry in "${FEATURE_BINS[@]}"; do
	bin="${entry%%:*}"
	src="$REPO/target/release/$bin"
	if [[ -x "$src" ]]; then
		install_bin "$src" "$DEST_DIR/$bin"
	fi
done
# Optional bins: install only if they were built (feature on).
for entry in "${OPTIONAL_BINS[@]}"; do
	bin="${entry%%:*}"
	src="$REPO/target/release/$bin"
	if [[ -x "$src" ]]; then
		install_bin "$src" "$DEST_DIR/$bin"
	fi
done

# 1d. The chat writer bridge (brain-afm — a Swift sidecar built by the
#     sidecar stage, never by cargo, so the bin lists above cannot carry
#     it). THE 2026-11-13 CLASS, measured live: a kernel upgrade that
#     leaves an older brain-afm beside it breaks the chat writer's
#     protocol — the new kernel's `prewarm` op met `unknown op prewarm`
#     and every grounded turn answered 500 Internal Error. The bridge
#     moves WITH the kernel it serves: installed from the staged sidecar
#     artifact only when the sealed provenance names the SAME
#     kernel_version as the binary being installed. Absent or mismatched,
#     the skip is LOUD — the operator must know the chat writer keeps its
#     old protocol.
AFM_SRC="$REPO/shell/src-tauri/binaries/brain-afm-aarch64-apple-darwin"
AFM_BUNDLE_SRC="$REPO/shell/src-tauri/binaries/mlx-swift_Cmlx.bundle"
SIDECAR_PROV="$REPO/shell/src-tauri/binaries/SIDECAR_PROVENANCE.json"
if [[ -x "$AFM_SRC" && -f "$SIDECAR_PROV" ]]; then
	SRC_KERNEL_VERSION="$(plutil -extract kernel_version raw "$SIDECAR_PROV" 2>/dev/null || true)"
	if [[ -n "$SRC_KERNEL_VERSION" && "$SRC_KERNEL_VERSION" == "$BUILD_VERSION" ]]; then
		install_bin "$AFM_SRC" "$DEST_DIR/brain-afm"
		ok "installed brain-afm beside the kernel (sealed provenance, kernel $SRC_KERNEL_VERSION)"
		# THE METALLIB BUNDLE LAW (round 21): brain-afm loads
		# mlx-swift_Cmlx.bundle from the directory of the INVOKED path; the
		# binary alone dies at first MLX use ("Failed to load the default
		# metallib", exit 255 — killed both serving-kernel writer turns on
		# 2026-11-15). The bundle lands beside it from the SAME staged sidecar
		# output. An existing bundle is refreshed only when its metallib
		# differs (the pair must move together — a stale bundle against a new
		# binary is a new failure class); identical bytes stay untouched.
		if [[ -d "$AFM_BUNDLE_SRC" && -f "$AFM_BUNDLE_SRC/Contents/Resources/default.metallib" ]]; then
			if [[ ! -d "$DEST_DIR/mlx-swift_Cmlx.bundle" ]]; then
				cp -R "$AFM_BUNDLE_SRC" "$DEST_DIR/mlx-swift_Cmlx.bundle"
				ok "installed mlx-swift_Cmlx.bundle beside brain-afm (metallib present)"
			elif ! cmp -s "$AFM_BUNDLE_SRC/Contents/Resources/default.metallib" "$DEST_DIR/mlx-swift_Cmlx.bundle/Contents/Resources/default.metallib"; then
				tmp_bundle="$DEST_DIR/.mlx-swift_Cmlx.bundle.new.$$"
				rm -rf "$tmp_bundle"
				cp -R "$AFM_BUNDLE_SRC" "$tmp_bundle"
				rm -rf "$DEST_DIR/mlx-swift_Cmlx.bundle"
				mv "$tmp_bundle" "$DEST_DIR/mlx-swift_Cmlx.bundle"
				ok "refreshed mlx-swift_Cmlx.bundle beside brain-afm (metallib changed with the build)"
			else
				log "mlx-swift_Cmlx.bundle unchanged beside brain-afm (metallib identical)"
			fi
		else
			log "mlx-swift_Cmlx.bundle NOT installed: no staged bundle (stage first: node shell/scripts/sidecar.mjs stage) — brain-afm without it dies at first MLX use (exit 255)"
		fi
	else
		log "brain-afm NOT updated: staged provenance names kernel ${SRC_KERNEL_VERSION:-none}, installing kernel $BUILD_VERSION — the bridge must move WITH the kernel (an old bridge breaks the chat writer: unknown op prewarm)"
	fi
else
	log "brain-afm NOT updated: no staged sidecar artifact (stage first: node shell/scripts/sidecar.mjs stage) — an old bridge beside the new kernel breaks the chat writer: unknown op prewarm"
fi

# 1e. gjc, the governed second body (rp8-replan W6), beside the kernel.
#     Built by scripts/gjc-sidecar.sh from its pinned source, never by cargo
#     (step 1d builds it when absent: the app ships it too, decision B). It
#     lands beside the kernel (the exe-sibling `config::gjc_path()`
#     resolves) only when its provenance record names THIS script's pinned
#     version and the bytes hash to the record; otherwise the skip is logged
#     and the kernel install goes on (the native loop does not need gjc).
GJC_HOST=""
case "$(uname -m)" in
	arm64) GJC_HOST="darwin-arm64" ;;
	x86_64) GJC_HOST="darwin-x64" ;;
esac
GJC_SRC="$REPO/target/gjc/gjc-$GJC_HOST"
GJC_PROV="$GJC_SRC.provenance.json"
GJC_PIN="$(sed -n 's/^GJC_VERSION="\(.*\)"/\1/p' "$REPO/scripts/gjc-sidecar.sh")"
if [[ -n "$GJC_HOST" && -x "$GJC_SRC" && -f "$GJC_PROV" ]]; then
	gjc_rec_version="$(plutil -extract version raw "$GJC_PROV" 2>/dev/null || true)"
	gjc_rec_sha="$(plutil -extract sha256 raw "$GJC_PROV" 2>/dev/null || true)"
	gjc_sha="$(shasum -a 256 "$GJC_SRC" | awk '{print $1}')"
	if [[ "$gjc_rec_version" != "$GJC_PIN" ]]; then
		log "gjc NOT installed: the staged record names ${gjc_rec_version:-none}, the pin is $GJC_PIN (rebuild: scripts/gjc-sidecar.sh)"
	elif [[ "$gjc_rec_sha" != "$gjc_sha" ]]; then
		log "gjc NOT installed: the staged bytes ($gjc_sha) do not match their own record ($gjc_rec_sha) — rebuild: scripts/gjc-sidecar.sh"
	else
		install_bin "$GJC_SRC" "$DEST_DIR/gjc"
		gjc_reported="$("$DEST_DIR/gjc" --version 2>/dev/null | head -1 || true)"
		if [[ "$gjc_reported" == "gjc/$GJC_PIN" ]]; then
			ok "installed gjc beside the kernel ($gjc_reported, sha256 ${gjc_sha:0:12})"
		else
			log "gjc installed but reports '${gjc_reported:-nothing}' from $DEST_DIR/gjc, the pin is gjc/$GJC_PIN"
		fi
	fi
else
	log "gjc NOT installed: no staged build at $GJC_SRC (optional; build it: scripts/gjc-sidecar.sh)"
fi

# 2a. Install the StewardMem desktop app (v1.29.31: the chat-first IA — the
#     app is now the product surface, so an operator install should not have
#     to hand-copy the bundle out of the target tree). Best-effort like the
#     optional bins: no bundle → skip with a log line, never fatal, so
#     CLI-only/headless installs are unaffected. The bundler's raw bundle is
#     "StewardMem.app" (tauri.conf productName). The pre-rebrand names
#     ("Brain Shell.app", "Brain-Shell.app") are HISTORY and are no longer
#     candidates: since III-5 the identifier is com.stewardmem.shell and the
#     fresh-start law holds — an old install is REMOVED and the new app
#     REINSTALLED, never adopted in place (the updater's in-place path is
#     not exercised across the identifier change). The app is ARM64-ONLY
#     since III-5, and the bundle now lives under the aarch64 target dir.
APP_BUNDLE_DIR="$REPO/shell/src-tauri/target/aarch64-apple-darwin/release/bundle/macos"
APP_INSTALL_DIR="${APP_INSTALL_DIR:-/Applications}"
# One candidate, no loop: the pre-rebrand names ("Brain Shell.app",
# "Brain-Shell.app") are HISTORY (see above), so a one-iteration for-loop
# here would only re-introduce the SC2043 lint warning for a shape nothing
# extends.
SRC_APP="$APP_BUNDLE_DIR/StewardMem.app"
[[ -d "$SRC_APP" ]] || SRC_APP=""
if [[ "$DESKTOP_APP" != "1" ]]; then
    log "desktop app install skipped (not built this run)"
elif [[ -z "$SRC_APP" ]]; then
    log "no .app in $APP_BUNDLE_DIR -> desktop app install skipped (build the shell first: cd shell && pnpm tauri build)"
else
    # The app's gate refuses at launch unless the kernel it finds on the port
    # reports the version inside the bundle's sealed provenance, so installing
    # a bundle staged against an older kernel ships a broken surface behind a
    # green install log. Read the seal out of the STAGED bundle before touching
    # the install dir: a stale bundle is refused here, naming both versions
    # and the re-stage that fixes it, and /Applications keeps the previous
    # (working) app.
    SRC_PROV="$SRC_APP/Contents/Resources/binaries/SIDECAR_PROVENANCE.json"
    [[ -f "$SRC_PROV" ]] || die "staged app carries no sealed provenance ($SRC_PROV) — stage the sidecar first: node shell/scripts/sidecar.mjs stage"
    SRC_KERNEL="$(plutil -extract kernel_version raw "$SRC_PROV" 2>/dev/null || true)"
    [[ -n "$SRC_KERNEL" ]] || die "staged app's provenance names no kernel_version: $SRC_PROV"
    NEW_KERNEL="$("$SRC_BIN" --version 2>/dev/null | awk '{print $NF}' || true)"
    [[ -n "$NEW_KERNEL" ]] || die "cannot read the new kernel's version from $SRC_BIN --version"
    [[ "$SRC_KERNEL" == "$NEW_KERNEL" ]] || die "staged app ships kernel $SRC_KERNEL but this install runs kernel $NEW_KERNEL — the app's version gate would refuse it at launch. Re-stage the bundle: node shell/scripts/sidecar.mjs stage && (cd shell && pnpm tauri build --bundles app --target aarch64-apple-darwin)"
    DEST_APP="$APP_INSTALL_DIR/$(basename "$SRC_APP")"
    # Never replace a RUNNING app: the live instance would keep executing a
    # half-replaced bundle while its resources shift underneath it.
    if pgrep -f "$DEST_APP/Contents/MacOS" >/dev/null 2>&1; then
        die "StewardMem is running from $DEST_APP -- quit it, then re-run"
    fi
    # Remove-then-copy, never merge: a plain copy-over leaves stale files from
    # the previous bundle inside the new one. The rm is guarded to the install
    # dir so a mis-set APP_INSTALL_DIR cannot delete elsewhere. ditto (not
    # cp -R) preserves signatures, modes and symlinks the way installer copy
    # does.
    case "$DEST_APP" in
        "$APP_INSTALL_DIR"/*.app) rm -rf "$DEST_APP" ;;
        *) die "refusing to install outside $APP_INSTALL_DIR: $DEST_APP" ;;
    esac
    ditto "$SRC_APP" "$DEST_APP"
    # Same trust basis as install_bin above: locally-written bundles can carry
    # provenance/quarantine xattrs that Gatekeeper/taskgated act on at exec.
    xattr -cr "$DEST_APP" 2>/dev/null || true
    # The installed copy must still pass its own seal (ad-hoc + hardened
    # runtime): a broken install dies here rather than at first launch.
    codesign --verify --deep --strict "$DEST_APP" >/dev/null 2>&1 \
        || die "installed app failed codesign verification: $DEST_APP"
    ok "installed $DEST_APP"
    # Echo the kernel the installed app carries (and attaches to) — the sealed
    # provenance, the same record the gate enforces at launch. Version-checked
    # above, so the echo is a fact, not a hope.
    ok "installed app ships kernel $SRC_KERNEL (sealed provenance)"
fi

# 2b. Ensure the auth token is read from a 0600 secret file, not the plist env.
#     Never changes an existing token value — only relocates it from the plist's
#     plaintext AUTH_TOKEN into the file (or leaves an existing file untouched).
#     Idempotent: safe to run repeatedly.
AUTH_VAL="$(plutil -extract EnvironmentVariables.AUTH_TOKEN raw "$PLIST" 2>/dev/null || true)"
if [[ -n "$AUTH_VAL" ]]; then
	# Plaintext token in plist: relocate it verbatim to a 0600 file.
	mkdir -p "$(dirname "$TOKEN_FILE")"
	chmod 700 "$(dirname "$TOKEN_FILE")"
	printf '%s' "$AUTH_VAL" > "$TOKEN_FILE"
	chmod 600 "$TOKEN_FILE"
	plutil -remove EnvironmentVariables.AUTH_TOKEN "$PLIST"
	# Clear any stale AUTH_TOKEN_FILE first so the insert is idempotent.
	plutil -remove EnvironmentVariables.AUTH_TOKEN_FILE "$PLIST" 2>/dev/null || true
	plutil -insert EnvironmentVariables.AUTH_TOKEN_FILE -string "$TOKEN_FILE" "$PLIST"
	ok "relocated AUTH_TOKEN verbatim -> $TOKEN_FILE (0600); plaintext removed from plist"
elif plutil -extract EnvironmentVariables.AUTH_TOKEN_FILE raw "$PLIST" >/dev/null 2>&1; then
	# Already file-backed. Preserve contents; only enforce perms.
	[[ -f "$TOKEN_FILE" ]] || die "plist sets AUTH_TOKEN_FILE but $TOKEN_FILE is missing — refusing to invent a token"
	chmod 600 "$TOKEN_FILE"
	ok "auth token sourced from $TOKEN_FILE (0600) — contents untouched"
fi

# 2c. Compliance-pack signing key: provision a 0600 key file (generate once)
#     and point the service at it via BRAIN_AUDIT_SIGNING_KEY_FILE, so Art.12
#     decision records are SIGNED in production, not silently unsigned.
if [[ -n "$COMPLIANCE_FEATURE" ]]; then
	AUDIT_KEY_FILE="$HOME/.config/brain-server/audit-signing-key"
	mkdir -p "$(dirname "$AUDIT_KEY_FILE")"
	chmod 700 "$(dirname "$AUDIT_KEY_FILE")"
	if [[ ! -f "$AUDIT_KEY_FILE" ]]; then
		openssl rand -hex 32 > "$AUDIT_KEY_FILE"
		chmod 600 "$AUDIT_KEY_FILE"
		ok "generated audit signing key -> $AUDIT_KEY_FILE (0600)"
	else
		chmod 600 "$AUDIT_KEY_FILE"
		ok "audit signing key already present at $AUDIT_KEY_FILE (contents untouched)"
	fi
	plutil -remove EnvironmentVariables.BRAIN_AUDIT_SIGNING_KEY "$PLIST" 2>/dev/null || true
	plutil -remove EnvironmentVariables.BRAIN_AUDIT_SIGNING_KEY_FILE "$PLIST" 2>/dev/null || true
	plutil -insert EnvironmentVariables.BRAIN_AUDIT_SIGNING_KEY_FILE -string "$AUDIT_KEY_FILE" "$PLIST"
	ok "service signs decision records via $AUDIT_KEY_FILE"
fi

# 2d. Seatbelt write posture (v1.28.10): agents propose, operators dispose.
#     The installed deployment runs BRAIN_WRITE_POSTURE=review, and a SECOND
#     agent token is provisioned (the token file is whitespace-split
#     multi-token): line 1 = operator-held (approvals, erasure — never enters
#     openclaw config), line 2 = agent-held (the one the openclaw plugin
#     carries; its writes land as proposals under the review posture).
AGENT_TOKEN_FILE="$HOME/.config/brain-server/auth-agent-token"
if [[ -f "$TOKEN_FILE" ]]; then
	# The write posture is a NEW-INSTALL default (the preflight line): review
	# is inserted only when the plist carries NO explicit posture yet. An
	# operator-set value (including a deliberate `open` opt-out) is NEVER
	# overwritten by a re-run — the installer provisions, the operator owns.
	CURRENT_POSTURE="$(plutil -extract EnvironmentVariables.BRAIN_WRITE_POSTURE raw "$PLIST" 2>/dev/null || true)"
	if [[ -z "$CURRENT_POSTURE" ]]; then
		plutil -insert EnvironmentVariables.BRAIN_WRITE_POSTURE -string "review" "$PLIST"
		ok "BRAIN_WRITE_POSTURE=review installed (new-install default)"
	else
		ok "BRAIN_WRITE_POSTURE=$CURRENT_POSTURE kept (operator-set; untouched)"
	fi
	if [[ ! -f "$AGENT_TOKEN_FILE" ]]; then
		openssl rand -hex 32 > "$AGENT_TOKEN_FILE"
		chmod 600 "$AGENT_TOKEN_FILE"
		# append as the second whitespace-split token in the server's file.
		printf '\n%s' "$(cat "$AGENT_TOKEN_FILE")" >> "$TOKEN_FILE"
		chmod 600 "$TOKEN_FILE" "$AGENT_TOKEN_FILE"
		ok "generated agent token -> $AGENT_TOKEN_FILE (0600); operator token stays line 1 of $TOKEN_FILE"
	else
		chmod 600 "$AGENT_TOKEN_FILE"
		ok "agent token already present at $AGENT_TOKEN_FILE (contents untouched)"
	fi
fi

# 2e. Model-artifact pinning (Bedrock): generate a BRAIN_MODEL_MANIFEST for
#     the local model artifacts and point the service at it — the server then
#     verifies every pinned file's SHA-256 at boot (fail-closed). The config
#     models dir is pinned too (rerank tier + injection classifier live there).
if command -v shasum >/dev/null 2>&1; then
	MANIFEST="$HOME/.config/brain-server/model-manifest.json"
	if bash "$REPO/scripts/gen-model-manifest.sh" "$MANIFEST" \
		"$HOME/.fastembed_cache" "$REPO/models" "$HOME/.config/brain-server/models" >/dev/null 2>&1; then
		plutil -remove EnvironmentVariables.BRAIN_MODEL_MANIFEST "$PLIST" 2>/dev/null || true
		plutil -insert EnvironmentVariables.BRAIN_MODEL_MANIFEST -string "$MANIFEST" "$PLIST"
		ok "model manifest provisioned -> $MANIFEST"
	else
		log "model manifest generation skipped (no model artifacts found)"
	fi
fi

# 2f. Pores: the layer-2 injection classifier auto-loads (feature-gated
#     builds) when its model artifact is present at the default location.
#     Scaffold the location and surface the posture; artifact FETCHING stays
#     an operator step (the manifest above pins integrity, the server boot
#     log + /health/db echo the on|off|absent state).
CLS_DIR="$HOME/.config/brain-server/models/injection-classifier"
mkdir -p "$CLS_DIR" 2>/dev/null || true
chmod 700 "$CLS_DIR" 2>/dev/null || true
if [ ! -f "$CLS_DIR/model.onnx" ] || [ ! -f "$CLS_DIR/tokenizer.json" ]; then
	log "injection classifier artifacts absent -> layer 2 stays off (place model.onnx + tokenizer.json in $CLS_DIR, or set BRAIN_INJECTION_CLASSIFIER=off to silence)"
fi

# 2g. Rerank tier (the quality-local host posture). The cross-encoder stage is
#     compiled in (FEATURES above) and ARMED only on quality-local /
#     desktop / enterprise profiles — quality-local keeps the same embedding
#     model and dim (no re-embed) and adds the rerank tier at boot. The model
#     is mxbai-rerank-base-v1 int8: the MEASURED pick (2026-10-09, live A/B/C
#     over the real store) — large-v1 scored marginally better on some queries
#     but ran 3-7.6s per unscoped recall against the server's 8s recall
#     timeout, while base ran 1-2.5s with comparable ordering (both fixed the
#     gut-lining query identically). Artifacts stay an operator fetch (the
#     manifest in 2e pins their integrity); a missing/failed load fails OPEN
#     to the RRF order — recall never stalls on a reranker fault. Also
#     retires the dead legacy RERANK_ENABLED env (read by nothing since the
#     profile gate landed).
#
#     The model is a CONFIGURABLE OPTION, never a hardcode: the server's seam
#     is `BRAIN_RERANK_MODEL_DIR` (any BYO-ONNX dir with onnx/model_quantized
#     .onnx + the four tokenizer files), and the installer's provisioned
#     default is overridable at install time —
#       RERANK_MODEL=mxbai-rerank-large-v1 ./scripts/install-service.sh
#     names a sibling dir under ~/.config/brain-server/models/ (default:
#     mxbai-rerank-base-v1, the measured latency pick; large-v1 is the
#     measured quality-when-latency-allows option). An already-set
#     BRAIN_RERANK_MODEL_DIR in the plist is operator-owned and untouched.
RERANK_MODEL="${RERANK_MODEL:-mxbai-rerank-base-v1}"
CLS_RERANK_DIR="$HOME/.config/brain-server/models/$RERANK_MODEL"
mkdir -p "$CLS_RERANK_DIR/onnx" 2>/dev/null || true
chmod 700 "$CLS_RERANK_DIR" 2>/dev/null || true
plutil -remove EnvironmentVariables.RERANK_ENABLED "$PLIST" 2>/dev/null || true
CURRENT_PROFILE="$(plutil -extract EnvironmentVariables.MODEL_PROFILE raw "$PLIST" 2>/dev/null || true)"
if [[ -z "$CURRENT_PROFILE" ]]; then
	plutil -insert EnvironmentVariables.MODEL_PROFILE -string "quality-local" "$PLIST"
	ok "MODEL_PROFILE=quality-local installed (same embedder; arms the rerank tier)"
else
	ok "MODEL_PROFILE=$CURRENT_PROFILE kept (operator-set; untouched)"
fi
if [ ! -f "$CLS_RERANK_DIR/onnx/model_quantized.onnx" ] || [ ! -f "$CLS_RERANK_DIR/tokenizer.json" ]; then
	log "rerank artifacts absent for $RERANK_MODEL -> tier arms but fails open to RRF order (place the int8 ONNX + tokenizer set in $CLS_RERANK_DIR, or it falls back to the bge download)"
else
	plutil -remove EnvironmentVariables.BRAIN_RERANK_MODEL_DIR "$PLIST" 2>/dev/null || true
	plutil -insert EnvironmentVariables.BRAIN_RERANK_MODEL_DIR -string "$CLS_RERANK_DIR" "$PLIST"
	ok "BRAIN_RERANK_MODEL_DIR=$CLS_RERANK_DIR installed (absolute dir; CWD-relative is refused by the server)"
fi

# 2g.1. The rerank window + the pack's relevance weights (the 2026-12-09
#     operator round, measured on the served store). Both are GUARDED
#     inserts — provisioned when absent, operator-set values untouched
#     (the same law the write posture's guarded insert pins):
#
#     BRAIN_RERANK_TOP_N=20: the compiled default is 10, which leaves
#     grounding candidates unscored and starves the evidence pack (the
#     measured live case: the nattokinase FAQ chunk fell out of the
#     chat fence). 50 was measured FAILING on CPU — two of three
#     limit-32 recalls blew the kernel's 8s budget (503) and RSS
#     ballooned 2.9-3.6 GB; 20 measured GREEN — 3x 200s at 2.9-3.9s.
#     MUST be a plist STRING: launchd silently drops integer entries,
#     and the env read falls back to the compiled default (a silent
#     20 -> 10 regression shaped exactly like the starvation above).
#     PACKING_WEIGHTS=0.7,0.1,0.1,0.1: relevance-dominant packing —
#     the paper-default balance (0.4/0.2/0.2/0.2) admitted off-topic
#     rows into the chat fence while on-topic chunks fell out.
CURRENT_TOP_N="$(plutil -extract EnvironmentVariables.BRAIN_RERANK_TOP_N raw "$PLIST" 2>/dev/null || true)"
if [[ -z "$CURRENT_TOP_N" ]]; then
	plutil -insert EnvironmentVariables.BRAIN_RERANK_TOP_N -string "20" "$PLIST"
	ok "BRAIN_RERANK_TOP_N=20 installed (string; measured desktop pick — 10 starves the pack, 50 blows the 8s budget)"
else
	# Repair the launchd trap: an integer-typed entry is silently DROPPED
	# from the job env, so the value must be normalized to a string. The
	# xml1 shape is stable: <key>NAME</key> then the type line directly
	# after it — collapse whitespace and match the flattened pair.
	PLIST_XML="$(plutil -convert xml1 -o - "$PLIST" | tr -d '[:space:]')"
	if [[ "$PLIST_XML" == *'<key>BRAIN_RERANK_TOP_N</key><integer>'* ]]; then
		plutil -remove EnvironmentVariables.BRAIN_RERANK_TOP_N "$PLIST"
		plutil -insert EnvironmentVariables.BRAIN_RERANK_TOP_N -string "$CURRENT_TOP_N" "$PLIST"
		ok "BRAIN_RERANK_TOP_N=$CURRENT_TOP_N normalized to string (integer entries are dropped by launchd)"
	else
		ok "BRAIN_RERANK_TOP_N=$CURRENT_TOP_N kept (operator-set; untouched)"
	fi
fi
CURRENT_WEIGHTS="$(plutil -extract EnvironmentVariables.PACKING_WEIGHTS raw "$PLIST" 2>/dev/null || true)"
if [[ -z "$CURRENT_WEIGHTS" ]]; then
	plutil -insert EnvironmentVariables.PACKING_WEIGHTS -string "0.7,0.1,0.1,0.1" "$PLIST"
	ok "PACKING_WEIGHTS=0.7,0.1,0.1,0.1 installed (relevance-dominant evidence packing)"
else
	ok "PACKING_WEIGHTS=$CURRENT_WEIGHTS kept (operator-set; untouched)"
fi

# 2h. The /app seat's dist (plan 19 S1): pin the shell build as an absolute
#     BRAIN_CLIENT_DIST in the launchd plist, replacing any prior value —
#     the Dioxus-era key pointed at client/dist, which the decommission
#     deletes, and the server's in-process default (the RELATIVE
#     shell/build) only resolves when the server's CWD is the repo, which
#     launchd's is not. Never write a dist dir that does not exist:
#     shell/build is a build artifact of the shell workspace, and an
#     absent one is a refusal naming the build command, not a dead seat.
#     NOTE: the seat serves the /app posture (base=/app, `pnpm build`);
#     a build left by `pnpm tauri build` carries the webview's root
#     posture (SHELL_BASE=) — re-run `pnpm build` in shell/ before this
#     script when the bundle build ran last.
SHELL_DIST="$REPO/shell/build"
[[ -f "$SHELL_DIST/index.html" ]] \
	|| die "shell/build is absent ($SHELL_DIST) -- build the shell first: (cd shell && pnpm build) -- then re-run"
plutil -remove EnvironmentVariables.BRAIN_CLIENT_DIST "$PLIST" 2>/dev/null || true
plutil -insert EnvironmentVariables.BRAIN_CLIENT_DIST -string "$SHELL_DIST" "$PLIST"
ok "BRAIN_CLIENT_DIST=$SHELL_DIST pinned (the /app seat serves the shell build)"

# 4. The grounded chat writer uses the locally cached, standard Qwen3.5 4B
#    4-bit tier. Disable its hidden reasoning budget so the response tokens
#    go to the cited answer; both chat and cascade use the same model.
for KEY in BRAIN_CHAT_MODEL BRAIN_CASCADE_WRITER_MODEL; do
	plutil -remove "EnvironmentVariables.$KEY" "$PLIST" 2>/dev/null || true
	plutil -insert "EnvironmentVariables.$KEY" -string "qwen3.5-4b-4bit" "$PLIST"
done
plutil -remove EnvironmentVariables.BRAIN_MLX_THINKING_BUDGET "$PLIST" 2>/dev/null || true
plutil -insert EnvironmentVariables.BRAIN_MLX_THINKING_BUDGET -string "max=0,minAnswer=256" "$PLIST"
ok "Qwen3.5 4B 4-bit selected; hidden reasoning budget set to zero"

# 3. Restart the launchd service so it runs the new binary.
#    bootout is best-effort (service may not be loaded yet); bootstrap reloads
#    the plist, which always picks up the current binary at the copied path.
log "restarting launchd service ${LABEL}..."
launchctl bootout "gui/${UID_NUM}/${LABEL}" >/dev/null 2>&1 || true
sleep 0.5
launchctl bootstrap "gui/${UID_NUM}" "$PLIST" >/dev/null 2>&1 || \
  die "bootstrap failed -- run: launchctl bootstrap gui/${UID_NUM} $PLIST"

# 4. Verify the new process came up and is serving.
PID=""
for _ in $(seq 1 10); do
	PID="$(pgrep -f "$DEST_BIN" | head -1 || true)"
	[[ -n "$PID" ]] && break
	sleep 0.5
done
[[ -n "$PID" ]] || die "service did not start -- check ~/Library/Logs/brain-server.err.log"
ok "running pid $PID from $DEST_BIN"

log "waiting for health endpoint..."
# A FIRST boot after an upgrade can be much slower than a warm restart:
# migrations with Rust backfills run over every stored row (measured
# 2026-10-25: the v1.29.32 governance backfill hashed 8745 rows and the boot
# crossed the old 15-try (~45s) window seconds before serving — the install
# reported failure while the server was coming up healthy). Wait up to ~3 min.
# The check also matches the SERVED version against the installed binary's:
# a foreign kernel holding 127.0.0.1:8765 (an app sidecar, a dev instance)
# must not satisfy this check — the restart would look green while the new
# binary never bound the port.
WANT_VER="$("$DEST_BIN" --version 2>/dev/null | awk '{print $2}')"
healthy=0
if [[ "$HEALTH_TRIES" != "90" ]]; then
	log "a first start downloads about 2 GB of models; waiting up to 30 minutes (Ctrl-C leaves the service running)"
fi
for _ in $(seq 1 "$HEALTH_TRIES"); do
  body="$(curl -sf -m 2 http://127.0.0.1:8765/health 2>/dev/null || true)"
  if [[ -n "$body" ]]; then
    if [[ -z "$WANT_VER" ]] || grep -q "\"version\":\"$WANT_VER\"" <<<"$body"; then
      healthy=1; break
    fi
  fi
  sleep 1
done
if [[ "$healthy" != "1" ]]; then
    # Surface the evidence, not a pointer to it: the last log lines are what
    # the operator needs first (boot panic, migration stall, port held).
    printf 'ERR /health not ready after %ss (want version %s)\n' "$HEALTH_TRIES" "${WANT_VER:-any}" >&2
    printf '---- last brain-server.err.log lines ----\n' >&2
    tail -15 "$HOME/Library/Logs/brain-server.err.log" >&2 2>/dev/null || true
    printf '---- last brain-server.log lines ----\n' >&2
    tail -15 "$HOME/Library/Logs/brain-server.log" >&2 2>/dev/null || true
    die "service not healthy -- logs above"
fi
ok "/health OK (version ${WANT_VER:-unverified})"
POSTURE_ECHO="$(plutil -extract EnvironmentVariables.BRAIN_WRITE_POSTURE raw "$PLIST" 2>/dev/null || true)"
printf '\nDone. Logs: ~/Library/Logs/brain-server.{log,err.log}\n'
printf 'Write posture: %s\n' "${POSTURE_ECHO:-open (compiled default)}"
if [[ "${POSTURE_ECHO:-open}" != "review" ]]; then
	printf '  NOTE: not review-by-default. Agent writes go straight to memory.\n'
	printf '  Restore the guard: plutil -insert EnvironmentVariables.BRAIN_WRITE_POSTURE -string review '"'"'%s'"'"'\n' "$PLIST"
fi
printf '  review = agent writes land as human-approved proposals (opt-out: open).\n'
