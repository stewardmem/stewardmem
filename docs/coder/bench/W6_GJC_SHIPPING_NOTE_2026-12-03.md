# W6: how gjc ships inside StewardMem

**Date:** 2026-12-03 · **Round:** rp8-replan · **Stage:** W6 · **Status:**
a shipping note. It records where gjc lands, how its bytes are pinned,
and the one sidecar that breaks the app-sandbox posture (gjc, by the
operator's decision B).

## 1. What gjc is here

gjc is gajae-code's coding agent (MIT, github.com/markfietje/gajae-code), a
Bun-compiled executable with its Rust native addon embedded. In this round
it is the governed second body (W7 drives it through the executor seam). It
is never committed to this repo: it is built from a pinned source commit.

## 2. The pins (one place)

`scripts/gjc-sidecar.sh` holds them: `GJC_VERSION`, `GJC_SOURCE_COMMIT`,
`GJC_BUN_VERSION`, `GJC_RUST_TOOLCHAIN`. The script refuses a checkout at
another commit, a tree with tracked changes (before and after the build), a
different Bun, or a toolchain the source does not pin. It builds the native
addon the way gajae-code's own CI does (`ci:build:native` per platform, arch
and variant; x64 embeds the `baseline` variant), then the release binary
for ONE host target (the addon is host-built, so each target builds on its
own runner). On macOS it strips `com.apple.provenance` and the quarantine
xattr and ad-hoc seals with `scripts/gjc-entitlements.plist`. The landed
binary must report `gjc/<GJC_VERSION>`; the record
`gjc-<target>.provenance.json` holds `{version, source_commit, bun, rust,
target, sha256}`.

Every other surface reads the same pins: the workflow's `build-gjc` job,
`scripts/release-app-sign.sh`, `scripts/install-service.sh`,
`scripts/sbom.sh` and `scripts/check-dist-sbom.sh`.

## 3. Where it lands

| Surface | How |
|---|---|
| Local install | `scripts/install-service.sh` builds gjc with the sidecar script when no pinned build exists (the app it builds ships gjc), seals the app's gjc with its entitlements after `pnpm tauri build`, and lands `target/gjc/gjc-<host>` as `~/.local/bin/gjc` through `install_bin` (the Tools-layout symlink is adopted, any other symlink refused), only when the record names the pinned version and the bytes hash to it. Stale or tampered, the landing is skipped by name and the kernel install goes on. `scripts/release.sh` also builds gjc first when absent. |
| Kernel lookup | `config::gjc_path()`: `BRAIN_GJC_PATH`, else `gjc` beside the running executable (the `afm_bridge_path` pattern). |
| Release workflow | `build-gjc` (macos-15 darwin-arm64, macos-15-intel darwin-x64, ubuntu-22.04 linux-x64, ubuntu-22.04-arm linux-arm64) checks out gajae-code at the pinned commit and runs the sidecar script. The release job `needs` it. |
| Linux | `gjc-linux-x86_64` and `gjc-linux-aarch64`, each with its record, ride INSIDE `StewardMem-CLI-linux.tar.gz`; the integrity gate requires them. |
| macOS Tools pkg | `gjc-darwin-arm64` and `gjc-darwin-x86_64` stage beside the page; the operator's signing lane checks each record against the pins and the bytes, signs with Developer ID, the hardened runtime and `scripts/gjc-entitlements.plist` (a Bun engine JITs), and `build-tools-pkg.sh` packs `core/gjc`. |
| SBOM | `scripts/sbom.sh` appends one `application` component (MIT, `pkg:github/markfietje/gajae-code@<commit>`); `check-dist-sbom.sh --against-lockfile` admits exactly that one, at the pins; the release gate adds `--require-gjc`, so a release SBOM without it is refused. |
| App bundle | Developer ID `StewardMem.app` only, `Contents/MacOS/gjc`, its own entitlements (section 4). |
| Licences | `LICENSES.md` row and a `NOTICE` section (MIT, Yeachan-Heo and Gajae Code Contributors; the vendored pi-mono / oh-my-pi authors). |

The release page keeps its 9-asset set: gjc is inside the tarball and the
Tools DMG, never an asset of its own (pinned in
`tests/release_asset_trim.rs`).

## 4. The app bundle (the operator's decision B, 2026-12-03)

The operator chose to ship gjc inside StewardMem.app as well. How:

- `tauri.macos.conf.json` adds `binaries/gjc` to `externalBin`. The stage
  (`node shell/scripts/sidecar.mjs stage`) takes gjc from
  `target/gjc/gjc-darwin-arm64`, refuses it unless its record names the
  pinned version, commit and target and the bytes hash to the record, and
  stages one thin arm64 file, `gjc-aarch64-apple-darwin`, into the
  provenance record. CI's app job downloads the `build-gjc` artifact there;
  `shell.yml`'s bundle job builds it with the same script.
- The bundler signs every nested sidecar with the hardened runtime and no
  entitlements (`tauri.macos.conf.json` names no entitlements file). So
  `scripts/seal-gjc-in-app.sh` re-signs `Contents/MacOS/gjc` with
  `scripts/gjc-entitlements.plist` and re-seals the parent, after the
  bundler and before the metallib placement and the verify walk, in all
  three lanes (release.yml, shell.yml, the signing lane).
- The verify walk demands gjc where the record names it, demands exactly
  the gjc entitlement set on it, and refuses any of those keys on every
  other Mach-O.

**The posture this breaks, for gjc only.** gjc runs unsandboxed, with JIT,
unsigned executable memory, DYLD environment variables and library
validation off. Every other sidecar keeps the signature the bundler gives
it, and `Entitlements-sidecar.plist` and `Entitlements.plist` are
unchanged. The App Store lane excludes gjc: `scripts/release-app-store.sh`
removes `Contents/MacOS/gjc` before its nested re-sign and refuses if it is
still there; `tauri.appstore.conf.json` does not name it.

**What was measured and what was not.** On a small test app built around
the real gjc binary, the seal step left `allow-jit` on gjc, none on the
main executable, and a parent seal that verifies; `gjc --version` ran from
inside the bundle. The unsealed gjc also ran `--version` under an ad-hoc
signature, so the JIT failure without the entitlements is not measured
here. The need for them rests on Bun's documentation for compiled
executables. The Developer ID and notarized run is owed (section 5).

## 5. Owed to the operator

- The Linux and x64 builds of gjc on their runners: the post-build
  allowance for `packages/natives/native/diagnostic-artifact.json` was
  measured on darwin-arm64 only; another platform may rewrite another
  tracked file and refuse by name.
- The release workflow dry-run (`gh workflow run release.yml --ref
  <branch>`): this stage does not run it. It is the first real run of
  `build-gjc` on the four runners.
- The first Developer ID signing run with gjc in the set (the quarantine
  exec probe answers for the JIT entitlements).
- A first real app build with gjc inside (`shell.yml`'s bundle job or the
  release dry-run), and the first Developer ID signing run of that app.
