#!/usr/bin/env node
// @ts-nocheck — this is a Node-builtins CLI, executed by Node and DRIVEN by
// shell/tests/sidecar-bundle.test.ts. The test imports its pure exports; the
// module's own types are inferred through `allowJs`, but it is not a
// type-checked library and `checkJs` would demand annotations on every
// internal helper without proving anything the behavioral pins do not.
/**
 * III-1 — the kernel sidecar that ships INSIDE the StewardMem.app bundle.
 *
 * One module, builtins only, three subcommands:
 *
 *   stage   Build the kernel for both Apple silicon and Intel, lipo a
 *           universal binary, stage every file Tauri requires — per KERNEL
 *           binary: the two thin slices each compile step resolves plus
 *           the universal the bundle copy takes — and write
 *           SIDECAR_PROVENANCE.json. The SWIFT sidecars (brain-afm,
 *           shell-vision) stage arm64-only, one thin file each: every app
 *           lane builds aarch64, the Tools set installs the aarch64 slice
 *           beside the kernel, and no consumer anywhere names their Intel
 *           or universal slices (measured: zero references). Refuses a
 *           dirty tree: a build record names a commit, and a dirty tree
 *           has no truthful one.
 *
 *   verify  Walk a real bundle, FIND every Mach-O by PATH (never by the
 *           line count `file` emits — a fat binary prints one line per
 *           slice plus a summary), verify the bundle seal, then each file
 *           in isolation with `--verify --strict --ignore-resources`, and
 *           require the hardened-runtime flag. With `--expect-identity
 *           "<identity>"` (the SIGNING LANE's posture, III-5) every Mach-O
 *           AND the bundle itself must additionally carry that identity as
 *           their first `Authority=` line — a self-signed identity is
 *           refused BY NAME, an ad-hoc signature is refused for having no
 *           Authority line at all — plus a `Timestamp=` line, the secure
 *           timestamp every round since III-1 recorded as owed. Exit 2 =
 *           cannot verify; exit 1 = verified and failed, every failure
 *           named.
 *
 *   check-staged
 *           Refuse when the staged files are not what this tree would build:
 *           no record, changed bytes, or a build input that moved since the
 *           recorded commit. The App Store lane packs the staged files without
 *           rebuilding them, and on 2026-12-15 it packed the day before's
 *           kernel that way. Exit 1 names every failure.
 *
 * Why the shapes below are what they are (all measured 2026-10-19):
 *
 *  - `externalBin: ["binaries/brain-server"]` resolves the FULL target
 *    triple. A universal build needs `-aarch64-apple-darwin`,
 *    `-x86_64-apple-darwin` (both compile steps) AND
 *    `-universal-apple-darwin` (the bundle copy step). Only the universal
 *    file present fails with `resource path ... doesn't exist`.
 *  - The wiring lives in `tauri.macos.conf.json`, never the base config:
 *    the base is read on Linux too, where the files do not exist.
 *  - Every Rust binary is LINKER-SIGNED. `codesign -dv` exits 0 on the
 *    unsigned bundle's internals, so `-dv` succeeding proves nothing. The
 *    discriminator is the runtime flag (`flags=…runtime`), and the per-file
 *    verify must use `--ignore-resources`: inside a broken bundle every
 *    nested file otherwise reports the BUNDLE's seal error.
 *  - Tauri re-signs the copied sidecar, so the staged and bundled bytes
 *    differ. Provenance hashes the STAGED artifacts; the bundled sidecar is
 *    identified by signature + the embedded `brain-server/<version>` stamp +
 *    arch parity. A sha equality pin there would be false.
 *  - An ad-hoc signature has no timestamp and `spctl` rejects it. Hardened
 *    runtime is pinned; the secure timestamp was OWED to III-5 and lands
 *    there: with the Developer ID identity, `--expect-identity` reads the
 *    `Timestamp=` line (measured 2026-10-29: this toolchain timestamps a
 *    Developer ID signature BY DEFAULT, and `--timestamp=none` is the only
 *    way to produce its absence — which is exactly the posture refused).
 *  - MEASURED display shapes (2026-10-29, real codesign): the FIRST
 *    `Authority=` line names the signing certificate; a self-signed
 *    identity carries that name and NO timestamp line; ad-hoc carries
 *    `Signature=adhoc` and no Authority line at all. The expectation reads
 *    those lines, never the exit status (`-dv` exits 0 on everything).
 */
import { createHash } from 'node:crypto';
import { spawnSync } from 'node:child_process';
import {
	accessSync,
	chmodSync,
	constants as fsConstants,
	copyFileSync,
	cpSync,
	existsSync,
	mkdirSync,
	readFileSync,
	rmSync,
	readdirSync,
	statSync,
	writeFileSync
} from 'node:fs';
import { delimiter, dirname, join, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

export const REPO_ROOT = join(dirname(fileURLToPath(import.meta.url)), '..', '..');

const STAGED_DIR = join(REPO_ROOT, 'shell', 'src-tauri', 'binaries');
const PROVENANCE_NAME = 'SIDECAR_PROVENANCE.json';
const PROVENANCE_RESOURCE = ['Contents', 'Resources', 'binaries', PROVENANCE_NAME];
const SIDECAR_IN_BUNDLE = ['Contents', 'MacOS', 'brain-server'];
// THE METALLIB BUNDLE (round 21, witnessed live 2026-11-15): brain-afm's MLX
// compile path loads `mlx-swift_Cmlx.bundle` from the directory of the
// INVOKED path (measured: a symlink-invoked child ignores the bundle beside
// the real file; a symlinked bundle beside the link satisfies the loader).
// A brain-afm without it dies at first MLX use — `Failed to load the default
// metallib … library not found`, exit 255 — which killed both serving-kernel
// writer turns on 2026-11-15. The bundle travels WITH the sidecar: staged
// beside it, bundled beside it (both tauri lanes), installed beside it.
const MLX_BUNDLE_NAME = 'mlx-swift_Cmlx.bundle';
const MLX_METALLIB_IN_BUNDLE = ['Contents', 'Resources', 'default.metallib'];
const UNIVERSAL_TRIPLE = 'universal-apple-darwin';
const TARGETS = [
	{ triple: 'aarch64-apple-darwin', arch: 'arm64' },
	{ triple: 'x86_64-apple-darwin', arch: 'x86_64' }
];

// The Swift sidecars' staging law: ONE thin arm64 file each. The desktop app
// is arm64-only on every lane, the Tools set installs the aarch64 slice
// beside the kernel, and nothing consumes a Swift Intel or universal slice
// (measured: zero consumers) — while the KERNEL keeps the full three-file
// shape, because headless Intel deployments run the kernel binary directly
// from the release assets.
const SWIFT_TARGET = { triple: 'aarch64-apple-darwin', arch: 'arm64' };

// gjc (rp8-replan W6, the operator's decision B, 2026-12-03): the governed
// second coding body rides INSIDE the Developer ID app beside the kernel. It
// is not built here: `scripts/gjc-sidecar.sh` builds it from its pinned
// source into target/gjc/ with a provenance record (CI downloads the
// build-gjc artifact there). The stage checks the record against the pins
// and the bytes, then stages ONE thin arm64 file like the Swift sidecars.
// In the bundle gjc carries its OWN entitlements (scripts/gjc-entitlements
// .plist, applied by scripts/seal-gjc-in-app.sh: the Bun JIT set, no
// sandbox); the verify walk below demands them on gjc and refuses them on
// every other Mach-O.
const GJC_NAME = 'gjc';
const GJC_BUILT = join(REPO_ROOT, 'target', 'gjc', 'gjc-darwin-arm64');
const GJC_SCRIPT = join(REPO_ROOT, 'scripts', 'gjc-sidecar.sh');
export const GJC_ENTITLEMENT_KEYS = [
	'com.apple.security.cs.allow-dyld-environment-variables',
	'com.apple.security.cs.allow-jit',
	'com.apple.security.cs.allow-unsigned-executable-memory',
	'com.apple.security.cs.disable-executable-page-protection',
	'com.apple.security.cs.disable-library-validation'
];

// shell-talk (2026-12-17): Talk's listener, the one process that records
// from the microphone. In the Developer ID app it and the app's main
// executable carry this set (TCC checks the app that launched shell-talk),
// applied by scripts/seal-talk-in-app.sh from shell/src-tauri/Entitlements-
// talk.plist; the verify walk demands it on both and refuses it on every
// other Mach-O. In the App Store app it inherits the app's sandbox instead.
const TALK_NAME = 'shell-talk';
export const TALK_ENTITLEMENT_KEYS = ['com.apple.security.device.audio-input'];

/** The gjc pins (`GJC_VERSION`, `GJC_SOURCE_COMMIT`) from the sidecar script's text. */
export function gjcPins(scriptText) {
	const pin = (key) => new RegExp(`^${key}="([^"]*)"$`, 'm').exec(scriptText)?.[1] ?? null;
	return { version: pin('GJC_VERSION'), commit: pin('GJC_SOURCE_COMMIT') };
}

/**
 * Why a built gjc may not be staged: the record must name the pins and the
 * bytes must hash to it. Pure over its inputs, so the law is pinned by test.
 */
export function gjcRecordFailures(record, pins, sha256) {
	const failures = [];
	if (record === null || typeof record !== 'object') return ['gjc: no provenance record'];
	if (record.version !== pins.version) {
		failures.push(`gjc: the record names version ${String(record.version)}, the pin is ${String(pins.version)}`);
	}
	if (record.source_commit !== pins.commit) {
		failures.push(`gjc: the record names commit ${String(record.source_commit)}, the pin is ${String(pins.commit)}`);
	}
	if (record.target !== 'darwin-arm64') {
		failures.push(`gjc: the record names target ${String(record.target)}, the app stages darwin-arm64`);
	}
	if (record.sha256 !== sha256) {
		failures.push(`gjc: the bytes hash to ${sha256}, the record says ${String(record.sha256)}`);
	}
	return failures;
}

/**
 * The `<key>` entries a codesign entitlements display grants as `<true/>`.
 * Pure: the display is passed in, so the parse is pinned by test.
 */
export function grantedEntitlements(displayXml) {
	const granted = [];
	const re = /<key>([^<]+)<\/key>\s*<true\s*\/>/g;
	let match;
	while ((match = re.exec(displayXml)) !== null) granted.push(match[1]);
	return granted.sort();
}

/** cputype -> the spelling `file`/`lipo` use. */
const CPU_ARCH = new Map([
	[0x01000007, 'x86_64'],
	[0x0100000c, 'arm64'],
	[0x0200000c, 'arm64_32'],
	[0x00000007, 'i386'],
	[0x0000000c, 'arm'],
	[0x00000012, 'ppc'],
	[0x01000012, 'ppc64']
]);

function archName(cputype) {
	const name = CPU_ARCH.get(cputype >>> 0);
	return name ?? `cpu-0x${(cputype >>> 0).toString(16)}`;
}

/**
 * The cryptex-mount staleness guard. The OS rotates its asset cryptexes
 * (`/var/run/com.apple.security.cryptexd/mnt/<id>`) under OS updates, but
 * SwiftPM's cached build plan (XCBuildData) and the Metal dep files keep
 * naming the OLD mount — the next `swift build` then dies spawning `metal`
 * from a path that no longer exists ("unable to spawn process ... No such
 * file or directory"), a failure that reads like a toolchain break and has
 * killed staging twice. The guard runs BEFORE the Swift build: it scans
 * `.build` for cached references to cryptex mounts that no longer resolve
 * and clears the poisoned caches — the XCBuildData plan cache wholesale (a
 * partially-cleared plan is its own hazard) plus every cache/dep file that
 * names a dead mount. Sources under `checkouts/` are not caches and are
 * never touched; files above the size cap are skipped (object files run to
 * tens of MB and never carry toolchain paths; the caches that do are
 * small). A concurrent `swift build` holding `build.db` is NOT killed by
 * this guard — that remains the operator's call, named here.
 */
export function clearStaleCryptexCaches(swiftDir, probeExists = existsSync) {
	const buildRoot = join(swiftDir, '.build');
	const report = { staleMounts: [], removedPaths: [] };
	if (!existsSync(buildRoot)) return report;
	const mountPattern = /\/var\/run\/com\.apple\.security\.cryptexd\/mnt\/([A-Za-z0-9._-]+)/g;
	const mountBase = '/var/run/com.apple.security.cryptexd/mnt';
	const referenced = new Map();
	const xcBuildDataDirs = [];
	const walk = (dir, inCheckouts) => {
		let entries;
		try {
			entries = readdirSync(dir, { withFileTypes: true });
		} catch {
			return;
		}
		for (const entry of entries) {
			const path = join(dir, entry.name);
			if (entry.isDirectory()) {
				if (entry.name === 'XCBuildData') xcBuildDataDirs.push(path);
				walk(path, inCheckouts || entry.name === 'checkouts');
			} else if (entry.isFile() && !inCheckouts) {
				let size;
				try {
					size = statSync(path).size;
				} catch {
					continue;
				}
				if (size > 16 * 1024 * 1024) continue;
				let text;
				try {
					text = readFileSync(path, 'utf8');
				} catch {
					continue;
				}
				for (const match of text.matchAll(mountPattern)) {
					const id = match[1];
					const list = referenced.get(id) ?? [];
					list.push(path);
					referenced.set(id, list);
				}
			}
		}
	};
	walk(buildRoot, false);
	const staleIds = [];
	for (const id of referenced.keys()) {
		if (!probeExists(join(mountBase, id))) staleIds.push(id);
	}
	if (staleIds.length === 0) return report;
	console.log(
		`[cryptex guard] ${staleIds.length} referenced OS asset mount(s) no longer resolve — the OS rotated a cryptex under SwiftPM's cached build plan; clearing the poisoned caches:`
	);
	for (const dir of xcBuildDataDirs) {
		rmSync(dir, { recursive: true, force: true });
		report.removedPaths.push(dir);
		console.log(`[cryptex guard] removed the build-plan cache ${dir}`);
	}
	const staleSet = new Set(staleIds);
	for (const [id, files] of referenced) {
		if (!staleSet.has(id)) continue;
		for (const file of files) {
			if (!existsSync(file)) continue; // already gone with its XCBuildData dir
			rmSync(file, { force: true });
			report.removedPaths.push(file);
			console.log(`[cryptex guard] removed ${file} (names the dead mount)`);
		}
	}
	report.staleMounts = staleIds.map((id) => join(mountBase, id));
	return report;
}

/**
 * Read the arch set out of a thin or fat Mach-O header. Pure Node — the
 * verifier must not depend on `lipo`, which exists only on macOS.
 */
/**
 * The stage build's cargo argv, per target triple. The feature set is the
 * SHIPPED one (`bench,migrate,rerank-tier` — the same set release.yml
 * compiles for the Linux binaries; CG-12's ship-set decision): the bundled
 * sidecar's `--import` lives behind the kernel's `migrate` feature, and a
 * default-feature build would silently ignore the app's import argv and
 * fall through to the server boot. The rerank tier joins for the same
 * reason — a staged sidecar without it cannot honor the app's rerank
 * choice (the tier compiles OFF, which is a valid posture, but the SET the
 * choice can act on is this one). Staged without the feature set is staged
 * wrong; the pin in `tests/sidecar-bundle.test.ts` carries this argv's
 * shape.
 */
export function stageBuildArgs(triple) {
	// Per-arch feature set. The rerank tier's runtime (`ort-sys`) ships
	// prebuilt binaries for aarch64-apple-darwin but NOT for
	// x86_64-apple-darwin (its dist.tsv carries no x86_64 mac row) —
	// the x86_64 leg building with `rerank-tier` fails deterministically
	// at the ort build script. The tier compiles OFF on x86_64, which is
	// a valid posture (the health echo reads `off` forever on a
	// feature-less kernel); arm64 carries the full shipped set.
	const features = triple.startsWith('x86_64') ? 'bench,migrate' : 'bench,migrate,rerank-tier';
	return [
		'build',
		'--release',
		'--locked',
		'--features',
		features,
		'--bin',
		'brain-server',
		'--target',
		triple
	];
}

export function machoArchs(path) {
	const buf = readFileSync(path);
	if (buf.length < 8) return [];

	const magicLE = buf.readUInt32LE(0);
	const magicBE = buf.readUInt32BE(0);

	// Thin: MH_MAGIC/MH_MAGIC_64 (0xfeedface/0xfeedfacf) in either byte order.
	if (magicLE === 0xfeedface || magicLE === 0xfeedfacf) {
		return [archName(buf.readUInt32LE(4))];
	}
	if (magicBE === 0xfeedface || magicBE === 0xfeedfacf) {
		return [archName(buf.readUInt32BE(4))];
	}

	// Fat: FAT_MAGIC/FAT_MAGIC_64 (0xcafebabe/0xcafebabf) in either byte order.
	const fat = (read, is64) => {
		const count = read(4);
		const stride = is64 ? 32 : 20;
		const archs = [];
		for (let index = 0; index < count; index += 1) {
			const at = 8 + index * stride;
			if (at + stride > buf.length) break;
			archs.push(archName(read(at)));
		}
		return archs;
	};
	if (magicLE === 0xcafebabe || magicLE === 0xcafebabf) {
		return fat((offset) => buf.readUInt32LE(offset), magicLE === 0xcafebabf);
	}
	if (magicBE === 0xcafebabe || magicBE === 0xcafebabf) {
		return fat((offset) => buf.readUInt32BE(offset), magicBE === 0xcafebabf);
	}
	return [];
}

/**
 * The TWO versions the provenance record carries, read from the tree.
 * The kernel pins them equal (`readme_badges_and_openapi_version_are_derived_not_hand_typed`);
 * a divergence here means a bad checkout, so `stage` refuses it.
 */
export function readVersions(root = REPO_ROOT) {
	const cargo = readFileSync(join(root, 'Cargo.toml'), 'utf8');
	const packageBlock = /^\[package\][\s\S]*?^version\s*=\s*"([^"]+)"/m.exec(cargo);
	if (packageBlock === null) {
		throw new Error('Cargo.toml has no [package] version');
	}
	const openapi = readFileSync(join(root, 'openapi.yaml'), 'utf8');
	const apiVersion = /^\s{2}x-api-version:\s*"([^"]+)"\s*$/m.exec(openapi);
	if (apiVersion === null) {
		throw new Error('openapi.yaml has no info.x-api-version line');
	}
	return {
		kernelVersion: packageBlock[1],
		xApiVersion: apiVersion[1]
	};
}

export function run(command, args, options = {}) {
	const result = spawnSync(command, args, {
		encoding: 'utf8',
		maxBuffer: 64 * 1024 * 1024,
		...options
	});
	return {
		status: result.status,
		signal: result.signal,
		stdout: result.stdout ?? '',
		stderr: result.stderr ?? '',
		error: result.error
	};
}

export function output(result) {
	return `${result.stdout}${result.stderr}`.trim();
}

function git(root, args) {
	const result = run('git', ['-C', root, ...args]);
	if (result.status !== 0) {
		throw new Error(`git ${args.join(' ')} failed: ${output(result) || 'no output'}`);
	}
	return result.stdout.trim();
}

function kernelState(root = REPO_ROOT) {
	return {
		commit: git(root, ['rev-parse', 'HEAD']),
		describe: git(root, ['describe', '--tags', '--always']),
		dirty: git(root, ['status', '--porcelain']).length > 0
	};
}

export function sha256File(path) {
	return createHash('sha256').update(readFileSync(path)).digest('hex');
}

/**
 * The record `stage` writes. `built_at` is UTC ISO-8601; the artifacts are
 * the STAGED files, because those are the bytes the bundler copies.
 */
export function provenanceFor({ root = REPO_ROOT, artifacts, now = new Date() }) {
	const versions = readVersions(root);
	if (versions.kernelVersion !== versions.xApiVersion) {
		throw new Error(
			`version lockstep broken: Cargo.toml ${versions.kernelVersion} != openapi.yaml ${versions.xApiVersion}`
		);
	}
	const state = kernelState(root);
	return {
		schema: 1,
		kernel_commit: state.commit,
		kernel_describe: state.describe,
		kernel_version: versions.kernelVersion,
		x_api_version: versions.xApiVersion,
		source_dirty: state.dirty,
		built_at: now.toISOString(),
		artifacts: artifacts.map((artifact) => {
			const bytes = readFileSync(artifact.path);
			return {
				name: artifact.name,
				target: artifact.target,
				sha256: createHash('sha256').update(bytes).digest('hex'),
				size: bytes.length,
				archs: machoArchs(artifact.path)
			};
		})
	};
}

/**
 * The provenance law, read from the record SEALED inside the bundle. Returns
 * one message per violation; an empty array is the only pass.
 */
export function checkProvenance({ record, recordPath, bundle, root = REPO_ROOT }) {
	const failures = [];
	if (record === null || typeof record !== 'object') {
		failures.push(`provenance unrecorded: ${recordPath}`);
		return failures;
	}
	if (record.schema !== 1) {
		failures.push(`provenance schema: record ${String(record.schema)} != 1`);
	}
	if (record.source_dirty !== false) {
		failures.push(
			`provenance source_dirty: record ${String(record.source_dirty)} — a dirty tree cannot produce a truthful record`
		);
	}

	let versions;
	let state;
	try {
		versions = readVersions(root);
		state = kernelState(root);
	} catch (error) {
		failures.push(`provenance tree: ${error instanceof Error ? error.message : String(error)}`);
		return failures;
	}

	if (record.kernel_commit !== state.commit) {
		failures.push(
			`provenance kernel_commit: record ${String(record.kernel_commit)} != tree ${state.commit}`
		);
	}
	if (record.kernel_version !== versions.kernelVersion) {
		failures.push(
			`provenance kernel_version: record ${String(record.kernel_version)} != Cargo.toml ${versions.kernelVersion}`
		);
	}
	if (record.x_api_version !== versions.xApiVersion) {
		failures.push(
			`provenance x_api_version: record ${String(record.x_api_version)} != openapi.yaml ${versions.xApiVersion}`
		);
	}

	const artifacts = Array.isArray(record.artifacts) ? record.artifacts : [];
	const universal = artifacts.find(
		(artifact) =>
			artifact !== null &&
			typeof artifact === 'object' &&
			artifact.target === UNIVERSAL_TRIPLE &&
			artifact.name === `brain-server-${UNIVERSAL_TRIPLE}`
	);
	if (universal === undefined) {
		failures.push(`provenance universal: no brain-server-${UNIVERSAL_TRIPLE} artifact is recorded`);
	}

	// The bundled copy is NOT byte-identical to the staged one (Tauri signs
	// it). Identity is signature + embedded version stamp + arch parity.
	const sidecar = join(bundle, ...SIDECAR_IN_BUNDLE);
	if (!existsSync(sidecar)) {
		failures.push(`provenance sidecar: ${SIDECAR_IN_BUNDLE.join('/')} is absent from the bundle`);
	} else {
		const stamp = Buffer.from(`brain-server/${versions.kernelVersion}`);
		if (!readFileSync(sidecar).includes(stamp)) {
			failures.push(
				`provenance sidecar: bundled bytes carry no brain-server/${versions.kernelVersion} stamp`
			);
		}
	}
	return failures;
}

function stagedFailures(record, stagedDir) {
	const failures = [];
	const artifacts = Array.isArray(record?.artifacts) ? record.artifacts : [];
	for (const artifact of artifacts) {
		if (artifact === null || typeof artifact !== 'object' || typeof artifact.name !== 'string') {
			failures.push('staged record: an artifact entry carries no name');
			continue;
		}
		const path = join(stagedDir, artifact.name);
		if (!existsSync(path)) {
			failures.push(`staged ${artifact.name}: absent from ${stagedDir}`);
			continue;
		}
		const sha256 = sha256File(path);
		if (sha256 !== artifact.sha256) {
			failures.push(`staged ${artifact.name}: sha256 ${sha256} != record ${String(artifact.sha256)}`);
		}
		const size = statSync(path).size;
		if (size !== artifact.size) {
			failures.push(`staged ${artifact.name}: size ${size} != record ${String(artifact.size)}`);
		}
	}
	return failures;
}

/**
 * Top-level paths that cannot change a staged binary. Everything else counts
 * as a build input, so a NEW directory makes the check ask for a restage it may
 * not need, never skip one it does. `shell/scripts/sidecar.mjs` is an input
 * although `shell/` is not: it holds the build flags.
 */
const NOT_BUILD_INPUTS = [
	'.agents/',
	'.claude/',
	'.github/',
	'docs/',
	'scripts/',
	'shell/',
	'shell-macos/Tests/',
	'tests/',
	'AGENTS.md',
	'CHANGELOG.md',
	'README.md'
];
const STAGE_SCRIPT = 'shell/scripts/sidecar.mjs';

export function isBuildInput(path) {
	if (path === STAGE_SCRIPT) return true;
	return !NOT_BUILD_INPUTS.some((entry) =>
		entry.endsWith('/') ? path.startsWith(entry) : path === entry
	);
}

/** Why the staged files are not what `root` would build now; empty = fresh. */
export function stagedFreshnessFailures({ root = REPO_ROOT, stagedDir = STAGED_DIR } = {}) {
	const recordPath = join(stagedDir, PROVENANCE_NAME);
	if (!existsSync(recordPath)) return [`no staging record at ${recordPath}`];
	let record;
	try {
		record = JSON.parse(readFileSync(recordPath, 'utf8'));
	} catch {
		return [`the staging record is not JSON: ${recordPath}`];
	}
	const commit = record?.kernel_commit;
	if (typeof commit !== 'string' || !/^[0-9a-f]{40}$/.test(commit)) {
		return ['the staging record names no commit'];
	}
	const failures = [];
	if (record.source_dirty !== false) failures.push('the files were staged from a dirty tree');
	if (!Array.isArray(record.artifacts) || record.artifacts.length === 0) {
		failures.push('the staging record names no files');
	} else {
		failures.push(...stagedFailures(record, stagedDir));
	}
	try {
		// Against the WORKING tree, not HEAD: an uncommitted edit is missing
		// from the staged binary just the same. `-z` keeps odd names intact, and
		// without rename detection a moved file shows on both sides.
		const listed = [
			git(root, ['diff', '--name-only', '--no-renames', '-z', commit, '--']),
			git(root, ['ls-files', '--others', '--exclude-standard', '-z'])
		];
		const moved = listed
			.flatMap((text) => text.split('\0'))
			.filter((path) => path !== '' && isBuildInput(path));
		if (moved.length > 0) {
			const shown = moved.slice(0, 5).join(', ');
			const rest = moved.length > 5 ? ` and ${moved.length - 5} more` : '';
			failures.push(`changed since ${commit.slice(0, 12)} was staged: ${shown}${rest}`);
		}
	} catch (error) {
		failures.push(
			`cannot compare with the staged commit: ${error instanceof Error ? error.message : String(error)}`
		);
	}
	return failures;
}

function checkStaged() {
	const failures = stagedFreshnessFailures();
	if (failures.length > 0) {
		for (const failure of failures) console.error(`STALE ${failure}`);
		console.error('restage from a clean tree: node shell/scripts/sidecar.mjs stage');
		process.exit(1);
	}
	console.log('ok: the staged kernel and brain-afm match this tree');
}

function findOnPath(name) {
	const path = process.env.PATH ?? '';
	for (const directory of path.split(delimiter)) {
		if (directory.length === 0) continue;
		const candidate = join(directory, name);
		try {
			accessSync(candidate, fsConstants.X_OK);
			return candidate;
		} catch {
			// next PATH entry
		}
	}
	return null;
}

function walk(dir, prefix = '') {
	const found = [];
	let entries;
	try {
		entries = readdirSync(join(dir, prefix), { withFileTypes: true });
	} catch {
		return found;
	}
	for (const entry of entries) {
		const relative = prefix === '' ? entry.name : `${prefix}${sep}${entry.name}`;
		if (entry.isDirectory()) {
			found.push(...walk(dir, relative));
		} else if (entry.isFile() || entry.isSymbolicLink()) {
			found.push(relative.split(sep).join('/'));
		}
	}
	return found;
}

function fileDescription(path) {
	const result = run('file', ['-b', path]);
	const first = result.stdout.split(/\r?\n/)[0] ?? '';
	return first.trim();
}

/** The census: PATH per Mach-O, with its arch set. Never a line count. */
function census(bundle) {
	const found = [];
	for (const relative of walk(bundle).sort()) {
		const description = fileDescription(join(bundle, relative));
		if (!description.includes('Mach-O')) continue;
		found.push({ path: relative, archs: machoArchs(join(bundle, relative)) });
	}
	return found;
}

function mainExecutable(bundle, entries) {
	let executable = null;
	try {
		const plist = readFileSync(join(bundle, 'Contents', 'Info.plist'), 'utf8');
		const match = /<key>CFBundleExecutable<\/key>\s*<string>([^<]+)<\/string>/.exec(plist);
		if (match !== null) executable = match[1];
	} catch {
		// no plist: fall back to the conventional name
	}
	const name = executable ?? 'brain-shell';
	return entries.find((entry) => entry.path === `Contents/MacOS/${name}`);
}

function sameArchSet(left, right) {
	return [...left].sort().join(',') === [...right].sort().join(',');
}

function cannotVerify(reason) {
	console.error(`cannot verify: ${reason}`);
	process.exit(2);
}

/**
 * III-5 — the identity expectation, applied to ONE codesign display. The
 * FIRST `Authority=` line is the signing certificate (the intermediates
 * follow it); anything else — the old self-signed name, or no Authority
 * line at all, which is what ad-hoc produces — is refused, with the found
 * value NAMED so the refusal says what signed the code. The `Timestamp=`
 * line is the secure timestamp: mandatory under the expectation, absent on
 * self-signed and ad-hoc signatures, present-by-default on this toolchain's
 * Developer ID signatures (its forced absence is `--timestamp=none`, and
 * that posture is the debt retired here).
 */
function identityFailures(details, label, expectedIdentity) {
	const failures = [];
	const authority = /^Authority=(.*)$/m.exec(details)?.[1]?.trim() ?? '';
	if (authority === '') {
		const adhoc = /Signature=adhoc/.test(details)
			? ' (ad-hoc: Signature=adhoc, no Authority line)'
			: '';
		failures.push(
			`identity ${label}: no Authority line${adhoc} — expected "${expectedIdentity}"`
		);
	} else if (authority !== expectedIdentity) {
		failures.push(
			`identity ${label}: "${authority}" is not the pinned signing identity "${expectedIdentity}" — the lane refuses any other signer, by name`
		);
	}
	const timestamp = /^Timestamp=(.*)$/m.exec(details)?.[1]?.trim() ?? '';
	if (timestamp === '' || timestamp === 'n/a') {
		failures.push(
			`timestamp ${label}: no secure timestamp — owed since III-1, mandatory under the Developer ID identity, absent here`
		);
	}
	return failures;
}

const INTENTS = ['AddJournalRecordIntent', 'FindNoteIntent', 'OpenAppIntent', 'OpenRecordIntent', 'SaveNoteIntent'];
const NEWEST_INTENT = 'SearchInAppIntent';

export function intentFailures(bundle) {
	const path = join(bundle, 'Contents', 'Resources', 'Metadata.appintents', 'extract.actionsdata');
	let actions;
	try {
		actions = Object.entries(JSON.parse(readFileSync(path, 'utf8')).actions);
	} catch (error) {
		return [`siri_intents_unreadable ${path}: ${error instanceof Error ? error.message : String(error)}`];
	}
	const named = new Set(actions.map(([name]) => name));
	const newest = actions.some(([, { systemProtocols = [] }]) =>
		systemProtocols.some((protocol) => protocol.endsWith('.ToolIntent'))
	);
	return [...INTENTS, ...(newest ? [NEWEST_INTENT] : [])]
		.filter((name) => !named.has(name))
		.map((name) => `siri_intent_missing ${name}`);
}

function verifyBundle(bundleArgument, stagedArgument, expectedIdentity = null) {
	const bundle = resolve(bundleArgument);
	if (!existsSync(bundle) || !statSync(bundle).isDirectory()) {
		cannotVerify(`bundle absent: ${bundle}`);
	}
	if (findOnPath('codesign') === null) cannotVerify('codesign is not on PATH');
	if (findOnPath('file') === null) cannotVerify('file is not on PATH');

	const entries = census(bundle);
	if (entries.length === 0) cannotVerify(`no Mach-O files under ${bundle}`);

	console.log(`mach-o files: ${entries.length}`);
	for (const entry of entries) {
		console.log(`  ${entry.path} [${entry.archs.join(' ') || 'unreadable'}]`);
	}

	const failures = [];
	if (entries.length < 2) {
		failures.push(
			`census floor: ${entries.length} Mach-O file(s) — the main executable and the sidecar are both required`
		);
	}
	const sidecarPath = SIDECAR_IN_BUNDLE.join('/');
	if (!entries.some((entry) => entry.path === sidecarPath)) {
		failures.push(`membership floor: ${sidecarPath} is not among the Mach-O files`);
	}

	const seal = run('codesign', ['--verify', '--strict', bundle]);
	if (seal.status !== 0) {
		failures.push(`signature bundle: ${output(seal) || `codesign exited ${String(seal.status)}`}`);
	}
	if (expectedIdentity !== null) {
		const bundleDisplay = run('codesign', ['-dv', '--verbose=2', bundle]);
		const bundleDetails = `${bundleDisplay.stdout}\n${bundleDisplay.stderr}`;
		failures.push(...identityFailures(bundleDetails, 'bundle', expectedIdentity));
	}

	for (const entry of entries) {
		const file = join(bundle, entry.path);
		if (entry.archs.length === 0) {
			failures.push(`arch ${entry.path}: unreadable Mach-O header`);
		}
		const verify = run('codesign', ['--verify', '--strict', '--ignore-resources', file]);
		if (verify.status !== 0) {
			failures.push(
				`signature ${entry.path}: ${output(verify) || `codesign exited ${String(verify.status)}`}`
			);
		}
		const display = run('codesign', ['-dv', '--verbose=2', file]);
		const details = `${display.stdout}\n${display.stderr}`;
		const flags = /flags=([^\s]+)/.exec(details)?.[1] ?? 'absent';
		if (!details.includes('runtime')) {
			failures.push(
				`runtime ${entry.path}: flags=${flags} — a linker-signed or unsigned Mach-O is not a signed sidecar`
			);
		}
		if (expectedIdentity !== null) {
			failures.push(...identityFailures(details, entry.path, expectedIdentity));
		}
	}

	const plugins = join(bundle, 'Contents', 'PlugIns');
	for (const name of existsSync(plugins) ? readdirSync(plugins) : []) {
		const sealed = run('codesign', ['--verify', '--strict', join(plugins, name)]);
		if (sealed.status !== 0) {
			failures.push(`extension_unsigned Contents/PlugIns/${name}: ${output(sealed)}`);
		}
	}

	failures.push(...intentFailures(bundle));

	const main = mainExecutable(bundle, entries);
	if (main === undefined) {
		failures.push('arch main: CFBundleExecutable is not among the Mach-O files');
	} else {
		for (const entry of entries) {
			if (entry.path === main.path) continue;
			if (!sameArchSet(entry.archs, main.archs)) {
				failures.push(
					`arch ${entry.path}: [${entry.archs.join(' ')}] != main [${main.archs.join(' ')}]`
				);
			}
		}
	}

	const recordPath = join(bundle, ...PROVENANCE_RESOURCE);
	let record = null;
	if (!existsSync(recordPath)) {
		failures.push(`provenance unrecorded: ${recordPath}`);
	} else {
		try {
			record = JSON.parse(readFileSync(recordPath, 'utf8'));
		} catch (error) {
			failures.push(
				`provenance unreadable: ${recordPath} — ${error instanceof Error ? error.message : String(error)}`
			);
		}
	}
	if (record !== null) {
		failures.push(...checkProvenance({ record, recordPath, bundle }));
		const staged = stagedArgument === null ? (existsSync(STAGED_DIR) ? STAGED_DIR : null) : resolve(stagedArgument);
		if (staged !== null) {
			if (!existsSync(staged)) {
				failures.push(`staged directory absent: ${staged}`);
			} else {
				failures.push(...stagedFailures(record, staged));
			}
		}
	}

	// THE gjc ENTITLEMENT LAW (rp8-replan W6, decision B): gjc must be in
	// the bundle carrying EXACTLY the gjc entitlement set (no sandbox), and
	// no other Mach-O may carry any of it — the JIT set is gjc's alone.
	// gjc is demanded where the stage recorded it (the stage always does:
	// it refuses to stage without gjc), so a record naming gjc and a bundle
	// without it is a bundle that lost its second body.
	const gjcPath = `Contents/MacOS/${GJC_NAME}`;
	const gjcRecorded =
		Array.isArray(record?.artifacts) &&
		record.artifacts.some((artifact) => artifact?.name === `${GJC_NAME}-${SWIFT_TARGET.triple}`);
	if (gjcRecorded && !entries.some((entry) => entry.path === gjcPath)) {
		failures.push(`membership: ${gjcPath} is not among the Mach-O files — the Developer ID app ships gjc`);
	}
	// THE TALK ENTITLEMENT LAW: shell-talk and the app's main executable
	// carry exactly the microphone key and nothing else, and no other Mach-O
	// carries it. TCC reads the key on the app that launched shell-talk, and
	// the system's dictation asks as the app (tccd, 2026-12-18).
	const talkPath = `Contents/MacOS/${TALK_NAME}`;
	const talkRecorded =
		Array.isArray(record?.artifacts) &&
		record.artifacts.some((artifact) => artifact?.name === `${TALK_NAME}-${SWIFT_TARGET.triple}`);
	if (talkRecorded && !entries.some((entry) => entry.path === talkPath)) {
		failures.push(`membership: ${talkPath} is not among the Mach-O files — the app ships Talk's listener`);
	}
	const exactly = (path, granted, keys, name, script) => {
		const want = [...keys].sort();
		if (granted.join(',') !== want.join(',')) {
			failures.push(`entitlements ${path}: [${granted.join(' ')}] is not the ${name} set [${want.join(' ')}] — run ${script}`);
		}
	};
	for (const entry of entries) {
		const display = run('codesign', ['-d', '--entitlements', '-', '--xml', join(bundle, entry.path)]);
		const granted = grantedEntitlements(`${display.stdout}`);
		if (entry.path === gjcPath) {
			exactly(entry.path, granted, GJC_ENTITLEMENT_KEYS, 'gjc', 'scripts/seal-gjc-in-app.sh');
		} else {
			const leaked = granted.filter((key) => GJC_ENTITLEMENT_KEYS.includes(key));
			if (leaked.length > 0) {
				failures.push(`entitlements ${entry.path}: carries gjc's JIT entitlements [${leaked.join(' ')}] — they are gjc's alone`);
			}
		}
		if (entry.path === talkPath || entry.path === main?.path) {
			exactly(entry.path, granted, TALK_ENTITLEMENT_KEYS, 'Talk', 'scripts/seal-talk-in-app.sh');
		} else if (granted.some((key) => TALK_ENTITLEMENT_KEYS.includes(key))) {
			failures.push(`entitlements ${entry.path}: carries the microphone key — it is the app's and shell-talk's alone`);
		}
	}

	// THE METALLIB BUNDLE LAW (round 21): a brain-afm in the bundle without
	// mlx-swift_Cmlx.bundle beside it dies at first MLX use — the exact
	// recurrence the deployment layout shipped on 2026-11-15 (both writer
	// turns, exit 255). Structural, named, on every release run.
	const afmInBundle = entries.some((entry) => entry.path === 'Contents/MacOS/brain-afm');
	if (afmInBundle) {
		const bundledMetallib = join(bundle, 'Contents', 'MacOS', MLX_BUNDLE_NAME, ...MLX_METALLIB_IN_BUNDLE);
		if (!existsSync(bundledMetallib)) {
			failures.push(
				`metallib bundle: Contents/MacOS/brain-afm has no ${MLX_BUNDLE_NAME}/Contents/Resources/default.metallib beside it — the writer tier crashes at first MLX use (exit 255)`
			);
		}
	}

	if (failures.length > 0) {
		for (const failure of failures) console.error(`FAIL ${failure}`);
		process.exit(1);
	}
	const version = record?.kernel_version ?? 'unknown';
	const commit = typeof record?.kernel_commit === 'string' ? record.kernel_commit.slice(0, 12) : 'unknown';
	const identityNote =
		expectedIdentity === null ? '' : `, identity+timestamp [${expectedIdentity}]`;
	console.log(
		`ok — bundle seal${identityNote}, ${entries.length} Mach-O files, hardened runtime, arch parity [${main?.archs.join(' ') ?? 'unknown'}], provenance ${version} @ ${commit}`
	);
}

function stage() {
	if (process.platform !== 'darwin') {
		console.error('stage requires macOS: it builds both Apple targets and lipos them');
		process.exit(2);
	}

	const dirty = git(REPO_ROOT, ['status', '--porcelain']);
	if (dirty.length > 0) {
		console.error('refusing to stage: the working tree is dirty (a build record names a commit):');
		for (const line of dirty.split('\n')) console.error(`  ${line}`);
		process.exit(2);
	}

	let versions;
	try {
		versions = readVersions(REPO_ROOT);
	} catch (error) {
		console.error(`refusing to stage: ${error instanceof Error ? error.message : String(error)}`);
		process.exit(2);
	}
	if (versions.kernelVersion !== versions.xApiVersion) {
		console.error(
			`refusing to stage: version lockstep broken — Cargo.toml ${versions.kernelVersion} != openapi.yaml ${versions.xApiVersion}`
		);
		process.exit(2);
	}

	const installed = run('rustup', ['target', 'list', '--installed']);
	if (installed.status !== 0) {
		console.error(`refusing to stage: rustup target list failed — ${output(installed)}`);
		process.exit(2);
	}
	const present = new Set(installed.stdout.split(/\r?\n/).map((line) => line.trim()));
	const missing = TARGETS.filter((target) => !present.has(target.triple));
	if (missing.length > 0) {
		console.error(`refusing to stage: missing Rust target(s) ${missing.map((m) => m.triple).join(', ')}`);
		for (const target of missing) console.error(`  rustup target add ${target.triple}`);
		process.exit(2);
	}

	const started = Date.now();
	for (const target of TARGETS) {
		console.log(`[stage] cargo ${stageBuildArgs(target.triple).join(' ')}`);
		const build = spawnSync('cargo', stageBuildArgs(target.triple), {
			cwd: REPO_ROOT,
			stdio: 'inherit'
		});
		if (build.status !== 0) {
			console.error(`[stage] cargo build failed for ${target.triple}`);
			process.exit(1);
		}
	}

	// The stale-copy guard: an installed 1.29.21 binary must never satisfy a
	// 1.29.22 tree. The native slice runs here; the Intel slice cannot run on
	// an Apple-silicon host (no Rosetta), which is a documented local limit.
	const native = join(REPO_ROOT, 'target', 'aarch64-apple-darwin', 'release', 'brain-server');
	const expected = `brain-server ${versions.kernelVersion}`;
	const reported = run(native, ['--version']);
	const actual = reported.stdout.trim();
	if (reported.status !== 0 || actual !== expected) {
		console.error(
			`[stage] stale-copy guard: ${native} --version printed ${JSON.stringify(actual)}; expected ${JSON.stringify(expected)}`
		);
		process.exit(1);
	}

	mkdirSync(STAGED_DIR, { recursive: true });
	const artifacts = [];
	for (const target of TARGETS) {
		const source = join(REPO_ROOT, 'target', target.triple, 'release', 'brain-server');
		if (!existsSync(source)) {
			console.error(`[stage] build output absent: ${source}`);
			process.exit(1);
		}
		const archs = machoArchs(source);
		if (archs.length !== 1 || archs[0] !== target.arch) {
			console.error(
				`[stage] ${source} carries [${archs.join(' ')}], expected exactly [${target.arch}]`
			);
			process.exit(1);
		}
		const name = `brain-server-${target.triple}`;
		const stagedPath = join(STAGED_DIR, name);
		copyFileSync(source, stagedPath);
		chmodSync(stagedPath, 0o755);
		artifacts.push({ name, target: target.triple, path: stagedPath });
	}

	const universalName = `brain-server-${UNIVERSAL_TRIPLE}`;
	const universalPath = join(STAGED_DIR, universalName);
	// lipo refuses an existing -output (errno 17, measured live 2026-11-02:
	// a previous stage's universal blocked the release cut's own staging
	// and the chain step died on it). The staged file is THIS run's
	// product, never an input — remove it before lipo, like the thin
	// slices above, which copyFileSync overwrites.
	rmSync(universalPath, { force: true });
	const lipo = run('lipo', [
		'-create',
		artifacts[0].path,
		artifacts[1].path,
		'-output',
		universalPath
	]);
	if (lipo.status !== 0) {
		console.error(`[stage] lipo failed: ${output(lipo)}`);
		process.exit(1);
	}
	chmodSync(universalPath, 0o755);
	const universalArchs = machoArchs(universalPath);
	const expectedArchs = ['arm64', 'x86_64'];
	if (!sameArchSet(universalArchs, expectedArchs)) {
		console.error(
			`[stage] universal binary carries [${universalArchs.join(' ')}], expected [${expectedArchs.join(' ')}]`
		);
		process.exit(1);
	}
	artifacts.push({ name: universalName, target: UNIVERSAL_TRIPLE, path: universalPath });

	// The Swift sidecars — brain-afm (the chat spine), shell-vision (the
	// OCR sidecar, IMPROVE05) and shell-talk (Talk's listener, the app's
	// own: the kernel never runs it). Built by ONE SwiftPM arm64 build in
	// shell-macos (both executables live in the package), staged under the
	// same triple convention so the bundler's externalBin places them beside
	// the kernel in Contents/MacOS (the kernel resolves each as
	// current_exe().parent()/<name>). The provenance record below covers
	// them like every other artifact: a reader that finds the record can
	// trust every entry it names. No --version round-trip guard here: the
	// sidecars speak JSONL, not flags, and a capabilities round-trip would
	// boot the model; the arch check + the sealed sha256 + the kernel's own
	// live protocol pins carry the integrity story.
	const swiftDir = join(REPO_ROOT, 'shell-macos');
	// The cryptex guard runs BEFORE the build: a rotated OS asset mount
	// poisons SwiftPM's cached plan and the build dies spawning `metal` from
	// a dead path (two witnessed staging failures). The clear is loud and
	// named; a clean cache tree is untouched.
	clearStaleCryptexCaches(swiftDir);
	const swiftSidecars = ['brain-afm', 'shell-vision', TALK_NAME];
	console.log('[stage] swift build -c release --arch arm64 (brain-afm, shell-vision, shell-talk — arm64-only)');
	const swiftBuild = run('swift', ['build', '-c', 'release', '--arch', 'arm64'], { cwd: swiftDir });
	if (swiftBuild.status !== 0) {
		console.error(`[stage] swift build failed: ${output(swiftBuild)}`);
		process.exit(1);
	}
	// SwiftPM's universal builds land under .build/apple/...; single-arch
	// under .build/out/... — probe both so a toolchain layout change fails
	// loudly here rather than silently skipping a sidecar.
	for (const sidecarName of swiftSidecars) {
		const candidates = [
			join(swiftDir, '.build', 'apple', 'Products', 'Release', sidecarName),
			join(swiftDir, '.build', 'out', 'Products', 'Release', sidecarName),
			join(swiftDir, '.build', 'release', sidecarName)
		];
		const source = candidates.find((candidate) => existsSync(candidate));
		if (!source) {
			console.error(
				`[stage] ${sidecarName} build output absent — probed:\n  ${candidates.join('\n  ')}`
			);
			process.exit(1);
		}
		const archs = machoArchs(source);
		if (archs.length !== 1 || archs[0] !== SWIFT_TARGET.arch) {
			console.error(
				`[stage] ${sidecarName} carries [${archs.join(' ')}], expected exactly [${SWIFT_TARGET.arch}] — the Swift sidecars build arm64-only (every app lane builds aarch64; no consumer names an Intel or universal Swift slice)`
			);
			process.exit(1);
		}
		// ONE thin file per Swift sidecar — the single-file staging law. The
		// shape every consumer resolves is `<name>-aarch64-apple-darwin`: the
		// bundler's externalBin on the aarch64 target, the Tools set's
		// beside-the-kernel install, install-service.sh's bridge refresh. The
		// product of a single-arch build is already thin — copied, arch-checked
		// again, and only then recorded.
		const thinName = `${sidecarName}-${SWIFT_TARGET.triple}`;
		const thinPath = join(STAGED_DIR, thinName);
		copyFileSync(source, thinPath);
		chmodSync(thinPath, 0o755);
		const thinArchs = machoArchs(thinPath);
		if (thinArchs.length !== 1 || thinArchs[0] !== SWIFT_TARGET.arch) {
			console.error(
				`[stage] ${thinPath} carries [${thinArchs.join(' ')}], expected exactly [${SWIFT_TARGET.arch}]`
			);
			process.exit(1);
		}
		artifacts.push({ name: thinName, target: SWIFT_TARGET.triple, path: thinPath });
		// A previous era's stage wrote universal and Intel slices here; this
		// stage no longer produces them, so their lingering copies are removed
		// — the staged set must be exactly what this run's record names (the
		// lipo errno-17 precedent: a prior stage's product must never satisfy
		// the next one).
		for (const staleShape of [UNIVERSAL_TRIPLE, 'x86_64-apple-darwin']) {
			const stalePath = join(STAGED_DIR, `${sidecarName}-${staleShape}`);
			if (existsSync(stalePath)) {
				rmSync(stalePath, { force: true });
				console.log(`[stage] removed a prior stage's ${stalePath} (a shape this stage no longer writes)`);
			}
		}
	}

	// gjc (decision B): checked against its pins and its own record, then
	// staged as one thin arm64 file. Absent or stale, the stage refuses:
	// the Developer ID app ships gjc, and its externalBin needs the file.
	{
		const pins = gjcPins(readFileSync(GJC_SCRIPT, 'utf8'));
		const recordPath = `${GJC_BUILT}.provenance.json`;
		if (!existsSync(GJC_BUILT) || !existsSync(recordPath)) {
			console.error(
				`[stage] gjc is not built: ${GJC_BUILT} (+ .provenance.json) — build it first: scripts/gjc-sidecar.sh`
			);
			process.exit(1);
		}
		// No initialiser: every path assigns before the read, and the catch's
		// null is the fail-closed value gjcRecordFailures refuses by name.
		let gjcRecord;
		try {
			gjcRecord = JSON.parse(readFileSync(recordPath, 'utf8'));
		} catch {
			gjcRecord = null;
		}
		const gjcSha = createHash('sha256').update(readFileSync(GJC_BUILT)).digest('hex');
		const gjcFailures = gjcRecordFailures(gjcRecord, pins, gjcSha);
		if (gjcFailures.length > 0) {
			for (const failure of gjcFailures) console.error(`[stage] ${failure}`);
			process.exit(1);
		}
		const gjcArchs = machoArchs(GJC_BUILT);
		if (gjcArchs.length !== 1 || gjcArchs[0] !== SWIFT_TARGET.arch) {
			console.error(`[stage] gjc carries [${gjcArchs.join(' ')}], expected exactly [${SWIFT_TARGET.arch}]`);
			process.exit(1);
		}
		const gjcThin = join(STAGED_DIR, `${GJC_NAME}-${SWIFT_TARGET.triple}`);
		copyFileSync(GJC_BUILT, gjcThin);
		chmodSync(gjcThin, 0o755);
		artifacts.push({ name: `${GJC_NAME}-${SWIFT_TARGET.triple}`, target: SWIFT_TARGET.triple, path: gjcThin });
		console.log(`[stage] staged gjc ${pins.version} @ ${String(pins.commit).slice(0, 9)} (record and bytes agree)`);
	}

	// The metallib bundle rides the SAME SwiftPM build (same-build-pass law:
	// the resource bundle SwiftPM emits beside the executables, never a
	// hand-copied stranger). The record covers Mach-O sidecars only; the
	// bundle's integrity here is STRUCTURAL — the stage refuses a bundle
	// whose default.metallib is absent, the exact broken shape the
	// deployment layout shipped on 2026-11-15 — and the verify walk below
	// re-checks the bundled copy on every release run.
	const bundleCandidates = [
		join(swiftDir, '.build', 'apple', 'Products', 'Release', MLX_BUNDLE_NAME),
		join(swiftDir, '.build', 'out', 'Products', 'Release', MLX_BUNDLE_NAME),
		join(swiftDir, '.build', 'release', MLX_BUNDLE_NAME)
	];
	const bundleSource = bundleCandidates.find(
		(candidate) => existsSync(candidate) && statSync(candidate).isDirectory()
	);
	if (!bundleSource) {
		console.error(
			`[stage] ${MLX_BUNDLE_NAME} build output absent — brain-afm without it dies at first MLX use (exit 255); probed:\n  ${bundleCandidates.join('\n  ')}`
		);
		process.exit(1);
	}
	const stagedBundle = join(STAGED_DIR, MLX_BUNDLE_NAME);
	rmSync(stagedBundle, { recursive: true, force: true });
	cpSync(bundleSource, stagedBundle, { recursive: true });
	const stagedMetallib = join(stagedBundle, ...MLX_METALLIB_IN_BUNDLE);
	if (!existsSync(stagedMetallib)) {
		console.error(
			`[stage] staged ${MLX_BUNDLE_NAME} carries no ${MLX_METALLIB_IN_BUNDLE.join('/')} — the resource bundle without its metallib is the broken shape; refusing to stage`
		);
		process.exit(1);
	}
	console.log(`[stage] staged ${MLX_BUNDLE_NAME} (metallib present) from ${bundleSource}`);

	// The record is written LAST, after every artifact exists. A reader that
	// finds a record can therefore trust every entry it names.
	const record = provenanceFor({ root: REPO_ROOT, artifacts });
	writeFileSync(join(STAGED_DIR, PROVENANCE_NAME), `${JSON.stringify(record, null, 2)}\n`);

	console.log(`[stage] staged (${((Date.now() - started) / 1000).toFixed(1)}s):`);
	for (const artifact of artifacts) {
		const entry = record.artifacts.find((candidate) => candidate.name === artifact.name);
		console.log(
			`  ${artifact.path}  ${String(entry?.sha256)}  ${String(entry?.size)}B  [${(entry?.archs ?? []).join(' ')}]`
		);
	}
	console.log(`[stage] record: ${join(STAGED_DIR, PROVENANCE_NAME)}`);
	console.log(JSON.stringify(record, null, 2));
}

function usage() {
	console.error('usage:');
	console.error('  node shell/scripts/sidecar.mjs stage');
	console.error('  node shell/scripts/sidecar.mjs check-staged');
	console.error('  node shell/scripts/sidecar.mjs verify <bundle> [--staged <dir>]');
	console.error(
		'  node shell/scripts/sidecar.mjs verify <bundle> [--staged <dir>] \\'
	);
	console.error('        --expect-identity "Developer ID Application: Name (TEAMID)"');
	process.exit(2);
}

function main() {
	const [command, ...rest] = process.argv.slice(2);
	if (command === 'stage') {
		stage();
		return;
	}
	if (command === 'check-staged') {
		checkStaged();
		return;
	}
	if (command === 'verify') {
		const bundle = rest[0];
		if (bundle === undefined) usage();
		let staged = null;
		let expectedIdentity = null;
		for (let index = 1; index < rest.length; index += 1) {
			if (rest[index] === '--staged') {
				staged = rest[index + 1] ?? null;
				if (staged === null) usage();
				index += 1;
			} else if (rest[index] === '--expect-identity') {
				expectedIdentity = rest[index + 1] ?? null;
				if (expectedIdentity === null || expectedIdentity.startsWith('--')) usage();
				index += 1;
			} else {
				usage();
			}
		}
		verifyBundle(bundle, staged, expectedIdentity);
		return;
	}
	usage();
}

if (process.argv[1] !== undefined && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
	main();
}
