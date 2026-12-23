import {
	execFileSync,
	spawnSync,
	type SpawnSyncOptionsWithStringEncoding,
	type SpawnSyncReturns
} from 'node:child_process';
import { createHash } from 'node:crypto';
import {
	chmodSync,
	cpSync,
	existsSync,
	mkdirSync,
	mkdtempSync,
	readFileSync,
	rmSync,
	writeFileSync,
	type PathLike
} from 'node:fs';
import { tmpdir } from 'node:os';
import { delimiter, join } from 'node:path';
import { afterAll, afterEach, expect, test } from 'vitest';
import { kernelRoot, shellRoot } from './fixtures';
import {
	checkProvenance,
	clearStaleCryptexCaches,
	machoArchs,
	provenanceFor,
	readVersions,
	stageBuildArgs,
	stagedFreshnessFailures,
	GJC_ENTITLEMENT_KEYS,
	TALK_ENTITLEMENT_KEYS,
	gjcPins,
	gjcRecordFailures,
	grantedEntitlements
} from '../scripts/sidecar.mjs';

/**
 * III-1 — the sidecar ships INSIDE the universal bundle, and the walker FINDS
 * every Mach-O by PATH. The measured traps these pins exist for:
 *
 *  - `find … -exec file {} \; | grep -c Mach-O` counts LINES: a fat binary
 *    prints one line per slice plus a summary, so two fat files report six.
 *    The census is a SET of paths (pin 1).
 *  - `codesign -dv` exits 0 on LINKER-SIGNED Rust binaries, so "it succeeded"
 *    is vacuous. The runtime flag is the discriminator, and a per-file verify
 *    inside a broken bundle must use `--ignore-resources` or every file
 *    reports the bundle's seal error (pin 2).
 *  - the staged and bundled sidecars are NOT byte-identical — Tauri signs the
 *    copy — so provenance hashes the staged artifacts and the bundle is
 *    identified by signature + embedded version stamp + arch parity (C5).
 *
 * Everything here is executable on Ubuntu: the fixture is synthesized Mach-O
 * headers (32 bytes for thin, a fat header with real offset/size entries for
 * universal), and `codesign` is a stub prepended to PATH. The walker never
 * executes the sidecar.
 */

type Artifact = {
	name: string;
	target: string;
	sha256: string;
	size: number;
	archs: string[];
};

type ProvenanceRecord = {
	schema: number;
	kernel_commit: string;
	kernel_describe: string;
	kernel_version: string;
	x_api_version: string;
	source_dirty: boolean;
	built_at: string;
	artifacts: Artifact[];
};

type Versions = { kernelVersion: string; xApiVersion: string };

const CPU = { arm64: 0x0100000c, x86_64: 0x01000007 } as const;
type Arch = keyof typeof CPU;

const scriptPath = join(shellRoot, 'scripts', 'sidecar.mjs');

const scratch: string[] = [];

function tempDir(prefix = 'brain-sidecar-'): string {
	const directory = mkdtempSync(join(tmpdir(), prefix));
	scratch.push(directory);
	return directory;
}

afterEach(() => {
	for (const directory of scratch.splice(0)) {
		rmSync(directory, { recursive: true, force: true });
	}
});

/** A 32-byte thin Mach-O header, padded so the fixture is a real file. */
function thin(arch: Arch, payload = ''): Buffer {
	const header = Buffer.alloc(32);
	header.writeUInt32LE(0xfeedfacf, 0);
	header.writeUInt32LE(CPU[arch], 4);
	header.writeUInt32LE(0, 8); // cpusubtype
	header.writeUInt32LE(2, 12); // MH_EXECUTE
	return Buffer.concat([header, Buffer.from(payload)]);
}

/**
 * A fat Mach-O: big-endian arch table, one real thin slice per entry at the
 * declared offsets. `file` reports three lines for this on both macOS and
 * Ubuntu — which is exactly the line-count trap the census does not use.
 */
function fat(archs: Arch[], payload = ''): Buffer {
	const slices = archs.map((arch) => thin(arch, payload));
	const headerSize = 8 + 20 * slices.length;
	const firstOffset = 4096;
	const header = Buffer.alloc(headerSize);
	header.writeUInt32BE(0xcafebabe, 0);
	header.writeUInt32BE(slices.length, 4);
	let offset = firstOffset;
	slices.forEach((slice, index) => {
		const arch = archs[index];
		if (arch === undefined) throw new Error('fixture fat arch missing');
		const at = 8 + index * 20;
		header.writeUInt32BE(CPU[arch], at);
		header.writeUInt32BE(3, at + 4);
		header.writeUInt32BE(offset, at + 8);
		header.writeUInt32BE(slice.length, at + 12);
		header.writeUInt32BE(12, at + 16);
		offset += slice.length;
	});
	return Buffer.concat([header, Buffer.alloc(firstOffset - headerSize), ...slices]);
}

/**
 * The stub codesign. `PATH` decides which one the module finds, and env vars
 * decide which file fails — so one arm can red while every other arm stays
 * green, which is what "one arm reds, not the run" requires.
 */
const stubDirectory = mkdtempSync(join(tmpdir(), 'brain-codesign-'));
const stubCodesign = join(stubDirectory, 'codesign');
writeFileSync(
	stubCodesign,
	`#!/bin/sh
target=""
mode=""
for arg in "$@"; do
	case "$arg" in
		-dv|--display) mode="display" ;;
		--entitlements) mode="entitlements" ;;
		--verify) mode="verify" ;;
		-*) ;;
		*) target="$arg" ;;
	esac
done
unsigned="\${STUB_UNSIGNED:-}"
if [ -n "$unsigned" ]; then
	case "$target" in
		*"$unsigned"*)
			echo "$target: code object is not signed at all" >&2
			exit 1
			;;
	esac
fi
if [ "$mode" = "entitlements" ]; then
	# The entitlements display (rp8-replan W6): the gjc JIT set for files
	# whose path matches STUB_JIT_FOR (a space-separated list), none otherwise.
	for want in \${STUB_JIT_FOR:-}; do
		case "$target" in
			*"$want")
				printf '%s' '<?xml version="1.0"?><plist><dict><key>com.apple.security.cs.allow-dyld-environment-variables</key><true/><key>com.apple.security.cs.allow-jit</key><true/><key>com.apple.security.cs.allow-unsigned-executable-memory</key><true/><key>com.apple.security.cs.disable-executable-page-protection</key><true/><key>com.apple.security.cs.disable-library-validation</key><true/></dict></plist>'
				exit 0
				;;
		esac
	done
	# The microphone key for files matching STUB_MIC_FOR; unset, the app's
	# main executable has it, as scripts/seal-talk-in-app.sh leaves it (the
	# form without the colon: an empty value means no file has it).
	for want in \${STUB_MIC_FOR-MacOS/brain-shell}; do
		case "$target" in
			*"$want")
				printf '%s' '<?xml version="1.0"?><plist><dict><key>com.apple.security.device.audio-input</key><true/></dict></plist>'
				exit 0
				;;
		esac
	done
	exit 0
fi
if [ "$mode" = "display" ]; then
	linker="\${STUB_LINKER_SIGNED:-}"
	if [ -n "$linker" ]; then
		case "$target" in
			*"$linker"*)
				echo "CodeDirectory v=20500 flags=0x20002(adhoc,linker-signed)" >&2
				exit 0
				;;
		esac
	fi
	# The display the identity expectation reads, in the shape MEASURED on the
	# real toolchain (2026-10-29): the first Authority line is the signing
	# certificate; a Developer ID signature carries a Timestamp= line (secure
	# timestamping is the codesign default on this toolchain, and absent only
	# under --timestamp=none); a self-signed identity has NO timestamp line;
	# ad-hoc has no Authority line at all.
	# NOTE the parameter expansions WITHOUT the colon: a bash expansion of the
	# form VAR-default falls back only when the variable is UNSET, so an env
	# var set to the empty string means "emit no line" — the ad-hoc and
	# missing-timestamp postures are produced exactly that way (the colon form
	# would silently restore the default and the refusal arms would quietly
	# pass against a green posture).
	flags="\${STUB_FLAGS-0x10002(adhoc,runtime)}"
	echo "CodeDirectory v=20500 size=241 flags=$flags" >&2
	authority="\${STUB_AUTHORITY-Developer ID Application: Mark Fietje (JHB4UNPL3G)}"
	if [ -n "$authority" ]; then
		echo "Authority=$authority" >&2
	fi
	timestamp="\${STUB_TIMESTAMP-29 Oct 2026 at 19:55:41}"
	if [ -n "$timestamp" ]; then
		echo "Timestamp=$timestamp" >&2
	fi
	exit 0
fi
if [ -n "\${STUB_BUNDLE_INVALID:-}" ]; then
	case "$target" in
		*.app)
			echo "$target: a sealed resource is missing or invalid" >&2
			exit 1
			;;
	esac
fi
exit 0
`
);
chmodSync(stubCodesign, 0o755);
afterAll(() => {
	rmSync(stubDirectory, { recursive: true, force: true });
});

const stubEnv: NodeJS.ProcessEnv = {
	PATH: `${stubDirectory}${delimiter}${process.env.PATH ?? ''}`
};

type Fixture = {
	root: string;
	bundle: string;
	staged: string;
	recordPath: string;
	main: string;
	sidecar: string;
	record: ProvenanceRecord;
};

function gitHead(): string {
	return execFileSync('git', ['rev-parse', 'HEAD'], { cwd: kernelRoot, encoding: 'utf8' }).trim();
}

function writeRecord(fixture: Fixture, record: ProvenanceRecord): void {
	fixture.record = record;
	writeFileSync(fixture.recordPath, `${JSON.stringify(record, null, 2)}\n`);
}

function makeFixture(): Fixture {
	const root = tempDir();
	const bundle = join(root, 'StewardMem.app');
	const macos = join(bundle, 'Contents', 'MacOS');
	const binaries = join(bundle, 'Contents', 'Resources', 'binaries');
	const staged = join(root, 'staged');
	mkdirSync(macos, { recursive: true });
	mkdirSync(binaries, { recursive: true });
	mkdirSync(staged, { recursive: true });

	const versions = readVersions(kernelRoot) as Versions;
	const main = join(macos, 'brain-shell');
	const sidecar = join(macos, 'brain-server');
	writeFileSync(main, fat(['x86_64', 'arm64'], 'brain-shell'));
	writeFileSync(sidecar, fat(['x86_64', 'arm64'], `brain-server/${versions.kernelVersion}`));
	chmodSync(main, 0o755);
	chmodSync(sidecar, 0o755);

	// Not Mach-O: an executable script, a plist, a text file. A census that
	// counted them (or counted `file` lines) would over-report.
	const script = join(macos, 'run.sh');
	writeFileSync(script, '#!/bin/sh\necho not a Mach-O\n');
	chmodSync(script, 0o755);
	writeFileSync(
		join(bundle, 'Contents', 'Info.plist'),
		'<?xml version="1.0" encoding="UTF-8"?>\n<plist version="1.0"><dict><key>CFBundleExecutable</key><string>brain-shell</string></dict></plist>\n'
	);
	writeFileSync(join(bundle, 'Contents', 'Resources', 'note.txt'), 'not a Mach-O either\n');
	const metadata = join(bundle, 'Contents', 'Resources', 'Metadata.appintents');
	mkdirSync(metadata);
	const actions = ['AddJournalRecordIntent', 'FindNoteIntent', 'OpenAppIntent', 'OpenRecordIntent', 'SaveNoteIntent'];
	writeFileSync(
		join(metadata, 'extract.actionsdata'),
		JSON.stringify({ actions: Object.fromEntries(actions.map((name) => [name, {}])) })
	);

	const specs: Array<{ name: string; target: string; bytes: Buffer }> = [
		{ name: 'brain-server-aarch64-apple-darwin', target: 'aarch64-apple-darwin', bytes: thin('arm64') },
		{ name: 'brain-server-x86_64-apple-darwin', target: 'x86_64-apple-darwin', bytes: thin('x86_64') },
		{
			name: 'brain-server-universal-apple-darwin',
			target: 'universal-apple-darwin',
			bytes: fat(['x86_64', 'arm64'], `brain-server/${versions.kernelVersion}`)
		}
	];
	for (const spec of specs) writeFileSync(join(staged, spec.name), spec.bytes);

	const record = provenanceFor({
		root: kernelRoot,
		artifacts: specs.map((spec) => ({
			name: spec.name,
			target: spec.target,
			path: join(staged, spec.name)
		}))
	}) as ProvenanceRecord;
	// This fixture simulates a record written by `stage` on a CLEAN tree. The
	// test itself runs before the round's commit, so the live tree is dirty.
	record.source_dirty = false;
	const recordPath = join(binaries, 'SIDECAR_PROVENANCE.json');
	writeFileSync(recordPath, `${JSON.stringify(record, null, 2)}\n`);

	return { root, bundle, staged, recordPath, main, sidecar, record };
}

function verify(
	bundle: string,
	staged: string | null,
	env: NodeJS.ProcessEnv = {},
	extraArgs: string[] = []
): SpawnSyncReturns<string> {
	const args = [scriptPath, 'verify', bundle, ...extraArgs];
	if (staged !== null) args.push('--staged', staged);
	const options: SpawnSyncOptionsWithStringEncoding = {
		cwd: kernelRoot,
		encoding: 'utf8',
		env: { ...process.env, ...stubEnv, ...env }
	};
	return spawnSync(process.execPath, args, options);
}

/** The lane's posture: the walker runs WITH the identity expectation (III-5). */
function verifyWithIdentity(
	bundle: string,
	staged: string | null,
	env: NodeJS.ProcessEnv = {}
): SpawnSyncReturns<string> {
	return verify(bundle, staged, env, ['--expect-identity', DEVELOPER_ID]);
}

const DEVELOPER_ID = 'Developer ID Application: Mark Fietje (JHB4UNPL3G)';

function output(result: SpawnSyncReturns<string>): string {
	return `${result.stdout ?? ''}${result.stderr ?? ''}`;
}

test('the_walker_finds_every_mach_o_by_path_not_by_line', () => {
	const fixture = makeFixture();

	// The trap, measured: macOS `file` prints a summary plus one line per slice,
	// so two fat files produce SIX Mach-O lines. Ubuntu's `file` prints one line
	// per fat file (two), and the census below -- not the platform's prose -- is
	// the contract. The line-count arm is therefore macOS-only; the walker and
	// the SET assertions still run on both.
	const lines = execFileSync('file', [fixture.main, fixture.sidecar], { encoding: 'utf8' })
		.split('\n')
		.filter((line) => line.includes('Mach-O'));
	if (process.platform === 'darwin') {
		expect(lines).toHaveLength(6);
	} else {
		expect(lines.length).toBeGreaterThan(0);
	}

	const result = verify(fixture.bundle, fixture.staged);
	expect(result.status).toBe(0);
	const text = output(result);
	expect(text).toContain('mach-o files: 2');
	expect(text).toContain('  Contents/MacOS/brain-server [x86_64 arm64]');
	expect(text).toContain('  Contents/MacOS/brain-shell [x86_64 arm64]');
	expect(text).not.toContain('run.sh');
	// The census is a SET: exactly the two Mach-O paths, no line duplicates.
	const census = text.split('\n').filter((line) => line.startsWith('  Contents/'));
	expect(new Set(census)).toEqual(
		new Set([
			'  Contents/MacOS/brain-server [x86_64 arm64]',
			'  Contents/MacOS/brain-shell [x86_64 arm64]'
		])
	);
	expect(census).toHaveLength(2);
	expect(text).toContain('ok — bundle seal, 2 Mach-O files');
});

test('the_walker_names_every_action_the_bundle_lost', () => {
	const fixture = makeFixture();
	const metadata = join(fixture.bundle, 'Contents/Resources/Metadata.appintents/extract.actionsdata');
	writeFileSync(metadata, JSON.stringify({ actions: { FindNoteIntent: {}, OpenRecordIntent: {} } }));
	const short = verify(fixture.bundle, fixture.staged);
	expect(short.status).toBe(1);
	for (const name of ['AddJournalRecordIntent', 'OpenAppIntent', 'SaveNoteIntent']) {
		expect(output(short)).toContain(`FAIL siri_intent_missing ${name}`);
	}
	rmSync(metadata);
	const without = verify(fixture.bundle, fixture.staged);
	expect(without.status).toBe(1);
	expect(output(without)).toContain('FAIL siri_intents_unreadable');
});

test('the_walker_names_the_unsigned_mach_o_and_reds', () => {
	const fixture = makeFixture();
	const unsigned = verify(fixture.bundle, fixture.staged, { STUB_UNSIGNED: 'brain-server' });
	expect(unsigned.status).toBe(1);
	const text = output(unsigned);
	expect(text).toContain('FAIL signature Contents/MacOS/brain-server');
	expect(text).toContain('code object is not signed at all');
	// The other Mach-O passes, and the provenance arm is green: one arm reds.
	expect(text).not.toContain('FAIL signature Contents/MacOS/brain-shell');
	expect(text).not.toContain('FAIL provenance');

	// A LINKER-SIGNED binary passes `codesign -dv`, so the runtime flag is
	// the discriminator. This is the arm that makes P2's `-dv` tooth real.
	const linker = verify(fixture.bundle, fixture.staged, {
		STUB_LINKER_SIGNED: 'brain-shell'
	});
	expect(linker.status).toBe(1);
	const linkerText = output(linker);
	expect(linkerText).toContain('FAIL runtime Contents/MacOS/brain-shell');
	expect(linkerText).toContain('flags=0x20002(adhoc,linker-signed)');
	expect(linkerText).not.toContain('FAIL signature Contents/MacOS/brain-shell');
});

/**
 * III-5 — the lane's posture: the walker runs WITH the identity expectation,
 * and every Mach-O must carry the Developer ID signature WITH its secure
 * timestamp. The measured discriminators (2026-10-29, real toolchain): the
 * FIRST `Authority=` line names the signing certificate — a self-signed
 * identity is refused BY NAME — and the `Timestamp=` line exists on every
 * Developer ID signature (secure timestamping is this codesign's default;
 * its absence is the `--timestamp=none` posture, refused). Ad-hoc has no
 * Authority line at all. The expectation is opt-in so the public CI's
 * ad-hoc PROOF build keeps its own weaker pin: CI never signs (D6), and the
 * identity gate lives where the identity lives — the signing lane.
 */
test('the_walker_demands_the_developer_id_identity_and_timestamp_when_expected', () => {
	const fixture = makeFixture();
	const posture = { STUB_FLAGS: '0x10000(runtime)' };

	// GREEN — the posture the lane ships: Developer ID + secure timestamp.
	const green = verifyWithIdentity(fixture.bundle, fixture.staged, posture);
	expect(green.status).toBe(0);
	expect(output(green)).toContain(DEVELOPER_ID);
	expect(output(green)).toContain('identity+timestamp');

	// RED ① — the OLD self-signed identity, refused BY NAME. The lane must
	// never again sign a release with it (READ FIRST ②).
	const selfSigned = verifyWithIdentity(fixture.bundle, fixture.staged, {
		...posture,
		STUB_AUTHORITY: 'brain-server self-signed',
		STUB_TIMESTAMP: ''
	});
	expect(selfSigned.status).toBe(1);
	expect(output(selfSigned)).toContain('FAIL identity Contents/MacOS/brain-server');
	expect(output(selfSigned)).toContain('brain-server self-signed');

	// RED ② — ad-hoc: no Authority line at all (`Signature=adhoc`), the D5
	// posture the lane once shipped as STRUCTURE and now refuses.
	const adhoc = verifyWithIdentity(fixture.bundle, fixture.staged, {
		...posture,
		STUB_AUTHORITY: '',
		STUB_TIMESTAMP: ''
	});
	expect(adhoc.status).toBe(1);
	expect(output(adhoc)).toContain('FAIL identity');
	expect(output(adhoc)).toContain('no Authority line');

	// RED ③ — Developer ID WITHOUT the secure timestamp: the debt every
	// round since III-1 recorded as owed. The absence is refused, never
	// accepted because the identity is right.
	const unstamped = verifyWithIdentity(fixture.bundle, fixture.staged, {
		...posture,
		STUB_TIMESTAMP: ''
	});
	expect(unstamped.status).toBe(1);
	expect(output(unstamped)).toContain('FAIL timestamp Contents/MacOS/brain-server');
});

test('the_walker_refuses_an_empty_walk_and_a_missing_sidecar', () => {
	const emptyRoot = tempDir();
	const empty = join(emptyRoot, 'Empty.app');
	mkdirSync(join(empty, 'Contents', 'MacOS'), { recursive: true });
	writeFileSync(join(empty, 'Contents', 'MacOS', 'readme.txt'), 'no Mach-O here\n');
	const emptyRun = verify(empty, null);
	expect(emptyRun.status).toBe(2);
	expect(output(emptyRun)).toContain('no Mach-O');

	const fixture = makeFixture();
	const missing = join(fixture.root, 'Sidecarless.app');
	cpSync(fixture.bundle, missing, { recursive: true });
	rmSync(join(missing, 'Contents', 'MacOS', 'brain-server'));
	const missingRun = verify(missing, fixture.staged);
	expect(missingRun.status).toBe(1);
	const text = output(missingRun);
	expect(text).toContain('FAIL membership floor');
	expect(text).toContain('Contents/MacOS/brain-server');
	expect(text).toContain('census floor');
});

test('the_walker_refuses_an_unrecorded_or_stale_sidecar', () => {
	const unrecorded = makeFixture();
	rmSync(unrecorded.recordPath);
	const missingRecord = verify(unrecorded.bundle, unrecorded.staged);
	expect(missingRecord.status).toBe(1);
	expect(output(missingRecord)).toContain('unrecorded');

	const foreignCommit = makeFixture();
	const zero = '0'.repeat(40);
	writeRecord(foreignCommit, { ...foreignCommit.record, kernel_commit: zero });
	const commitRun = verify(foreignCommit.bundle, foreignCommit.staged);
	expect(commitRun.status).toBe(1);
	const commitText = output(commitRun);
	expect(commitText).toContain('FAIL provenance kernel_commit');
	expect(commitText).toContain(zero);
	expect(commitText).toContain(gitHead());

	const staleVersion = makeFixture();
	writeRecord(staleVersion, { ...staleVersion.record, kernel_version: '9.9.9' });
	const versionRun = verify(staleVersion.bundle, staleVersion.staged);
	expect(versionRun.status).toBe(1);
	const versionText = output(versionRun);
	expect(versionText).toContain('FAIL provenance kernel_version');
	expect(versionText).toContain('9.9.9');
	expect(versionText).toContain((readVersions(kernelRoot) as Versions).kernelVersion);

	const tampered = makeFixture();
	const artifact = join(tampered.staged, 'brain-server-aarch64-apple-darwin');
	writeFileSync(artifact, Buffer.concat([readFileSync(artifact), Buffer.from('tamper')]));
	const tamperedRun = verify(tampered.bundle, tampered.staged);
	expect(tamperedRun.status).toBe(1);
	expect(output(tamperedRun)).toContain(
		'FAIL staged brain-server-aarch64-apple-darwin: sha256'
	);
});

test('the_staging_record_carries_the_kernel_commit_version_and_api', () => {
	const root = tempDir();
	const aarch64 = join(root, 'brain-server-aarch64-apple-darwin');
	const x86 = join(root, 'brain-server-x86_64-apple-darwin');
	const universal = join(root, 'brain-server-universal-apple-darwin');
	writeFileSync(aarch64, thin('arm64'));
	writeFileSync(x86, thin('x86_64'));
	writeFileSync(universal, fat(['x86_64', 'arm64'], `brain-server/${(readVersions(kernelRoot) as Versions).kernelVersion}`));

	const record = provenanceFor({
		root: kernelRoot,
		artifacts: [
			{ name: 'brain-server-aarch64-apple-darwin', target: 'aarch64-apple-darwin', path: aarch64 },
			{ name: 'brain-server-x86_64-apple-darwin', target: 'x86_64-apple-darwin', path: x86 },
			{
				name: 'brain-server-universal-apple-darwin',
				target: 'universal-apple-darwin',
				path: universal
			}
		]
	}) as ProvenanceRecord;
	const versions = readVersions(kernelRoot) as Versions;

	expect(record.schema).toBe(1);
	expect(record.kernel_commit).toBe(gitHead());
	expect(record.kernel_version).toBe(versions.kernelVersion);
	expect(record.x_api_version).toBe(versions.xApiVersion);
	expect(record.artifacts[0]?.sha256).toBe(
		createHash('sha256').update(readFileSync(aarch64)).digest('hex')
	);
	expect(record.artifacts[0]?.size).toBe(readFileSync(aarch64).length);
	expect(record.artifacts[0]?.archs).toEqual(['arm64']);
	expect(record.artifacts[1]?.archs).toEqual(['x86_64']);
	expect(machoArchs(aarch64)).toEqual(['arm64']);

	const written = join(root, 'SIDECAR_PROVENANCE.json');
	writeFileSync(written, `${JSON.stringify(record, null, 2)}\n`);
	expect(JSON.parse(readFileSync(written, 'utf8'))).toEqual(record);

	// checkProvenance is the reader of the record `provenanceFor` writes.
	// Against a bundle that carries the stamp, a clean record passes; the
	// missing-sidecar arm is the negative control.
	const bundle = join(root, 'Stamp.app');
	const macos = join(bundle, 'Contents', 'MacOS');
	mkdirSync(macos, { recursive: true });
	writeFileSync(join(macos, 'brain-server'), thin('arm64', `brain-server/${versions.kernelVersion}`));
	const accepted = checkProvenance({
		record: { ...record, source_dirty: false },
		recordPath: written,
		bundle
	});
	expect(accepted).toEqual([]);
});

test('the_staged_kernel_compiles_the_shipped_feature_set', () => {
	// The bundled sidecar's `--import` — the workspace import's engine —
	// lives behind the kernel's `migrate` feature, and the shipped feature
	// set everywhere else is `bench,migrate,rerank-tier` (release.yml's
	// Linux build, the bench lane, the migrate suite; CG-12's ship-set
	// decision added the rerank tier to the set the app's choice can act
	// on). A stage that compiled the DEFAULT features would ship a sidecar
	// that silently ignores `--import` and falls through to the server
	// boot — the stale-binary near-miss shape, one release away from the
	// operator's store. The argv carries the feature set BY NAME, per
	// triple, and stays locked.
	for (const target of ['aarch64-apple-darwin', 'x86_64-apple-darwin']) {
		const args = stageBuildArgs(target) as string[];
		expect(args).toContain('--locked');
		expect(args).toContain('--features');
		const features = args[args.indexOf('--features') + 1] ?? '';
		expect(features.split(',')).toEqual(expect.arrayContaining(['bench', 'migrate']));
		// The CG-12 ship-set: the rerank tier rides by name where the
		// runtime ships a prebuilt for the arch — arm64 only. ort-sys
		// carries no x86_64-apple-darwin prebuilt (its dist.tsv has no
		// such row), so the x86_64 leg building with the tier fails at
		// the ort build script; the tier compiles OFF there instead,
		// which is a valid posture (the health echo reads `off`).
		if (target.startsWith('x86_64')) {
			expect(features.split(',')).not.toContain('rerank-tier');
		} else {
			expect(features.split(','), 'the CG-12 ship-set: the rerank tier rides by name').toContain(
				'rerank-tier'
			);
		}
		expect(args[args.indexOf('--bin') + 1]).toBe('brain-server');
		expect(args[args.indexOf('--target') + 1]).toBe(target);
	}
});

test('the_swift_sidecars_build_and_stage_arm64_only', () => {
	// The named act: the Swift sidecars (brain-afm, shell-vision) left the
	// kernel's three-file law. Every app lane builds aarch64, the Tools set
	// installs the aarch64 slice, and no consumer anywhere names a Swift
	// Intel or universal slice (measured: zero references) — while the x86_64
	// leg of each universal Swift build paid full compile time and printed
	// the SDK's deprecation warning on every stage. The pins hold the law
	// structurally: the swift argv carries exactly one --arch, the kernel's
	// universal expectation is untouched, and lipo serves the KERNEL
	// universal alone (the Swift product of a single-arch build is already
	// thin — copied, never thinned).
	const source = readFileSync(scriptPath, 'utf8');
	expect(source, 'the Swift build must not request an x86_64 slice').not.toContain("'--arch', 'x86_64'");
	expect(source).toMatch(/\['build', '-c', 'release', '--arch', 'arm64'\]/);
	expect(source, 'the KERNEL keeps the universal three-file law').toContain(
		"const expectedArchs = ['arm64', 'x86_64'];"
	);
	expect(source).toContain('const SWIFT_TARGET = ');
	const lipoCallSites = source.match(/run\('lipo'/g) ?? [];
	expect(
		lipoCallSites,
		'lipo serves the kernel universal alone — the Swift sidecars copy a thin product'
	).toHaveLength(1);
	// The stale-shape law: a stage that no longer writes the universal and
	// Intel slices must not leave a prior stage's copies behind — the staged
	// set is exactly what this run's record names.
	expect(source).toContain("for (const staleShape of [UNIVERSAL_TRIPLE, 'x86_64-apple-darwin'])");
});

test('the_cryptex_guard_clears_stale_mount_references_and_spares_live_ones', () => {
	// The OS rotates its asset cryptexes under OS updates; SwiftPM's cached
	// build plan and the Metal dep files keep naming the OLD mount, and the
	// next swift build dies spawning `metal` from a dead path — the failure
	// that reads like a toolchain break and has killed staging twice. The
	// guard clears the poisoned caches (the XCBuildData plan cache
	// wholesale + every cache file naming a dead mount) and spares live
	// references, clean files, and the checkouts/ sources.
	const root = tempDir('brain-cryptex-');
	const macosDir = join(root, 'shell-macos');
	const xcData = join(macosDir, '.build', 'out', 'Intermediates.noindex', 'XCBuildData');
	const metalDir = join(macosDir, '.build', 'out', 'Intermediates.noindex', 'mlx-swift_Cmlx-b.build', 'Metal');
	const checkouts = join(macosDir, '.build', 'checkouts', 'mlx-swift');
	mkdirSync(xcData, { recursive: true });
	mkdirSync(metalDir, { recursive: true });
	mkdirSync(checkouts, { recursive: true });
	const dead = '/var/run/com.apple.security.cryptexd/mnt/com.apple.MobileAsset.MetalToolchain-v27.2.47.0.deadM0unt';
	const live = '/var/run/com.apple.security.cryptexd/mnt/com.apple.MobileAsset.MetalToolchain-v27.2.47.0.liveM0unt';
	writeFileSync(join(xcData, 'build.db'), `plan names ${dead}/Metal.xctoolchain/usr/bin/metal`);
	writeFileSync(join(metalDir, 'random.dat'), `${dead}/usr/bin/metal random.metal\n`);
	writeFileSync(join(metalDir, 'live.dat'), `${live}/usr/bin/metal live.metal\n`);
	writeFileSync(join(metalDir, 'clean.dat'), 'no mount references at all');
	writeFileSync(join(checkouts, 'Generated.c'), `// ${dead}/header`); // sources are not caches

	const liveMounts = new Set([live]);
	// The probe parameter is the SEAM the guard calls through — typed as
	// node's own `existsSync` shape (PathLike), so the test's stand-in must
	// accept exactly what the guard may hand it (never a narrower string).
	const report = clearStaleCryptexCaches(
		macosDir,
		(p: PathLike) => liveMounts.has(String(p)) || existsSync(p)
	);

	expect(report.staleMounts).toEqual([dead]);
	expect(report.removedPaths).toContain(join(metalDir, 'random.dat'));
	expect(report.removedPaths).toContain(xcData);
	expect(existsSync(join(metalDir, 'random.dat'))).toBe(false);
	expect(existsSync(join(metalDir, 'live.dat'))).toBe(true);
	expect(existsSync(join(metalDir, 'clean.dat'))).toBe(true);
	expect(existsSync(join(checkouts, 'Generated.c'))).toBe(true);
});

test('the_cryptex_guard_is_a_noop_on_clean_and_absent_build_trees', () => {
	// A guard that fires on a clean tree would be churn; a guard that fires
	// without scanning (probe hostile, tree empty) would be a false clear.
	// Both arms must be no-ops that touch nothing.
	const absent = clearStaleCryptexCaches(join(tempDir('brain-cryptex-'), 'nope'), () => false);
	expect(absent.staleMounts).toEqual([]);
	expect(absent.removedPaths).toEqual([]);

	const root = tempDir('brain-cryptex-');
	const out = join(root, '.build', 'out');
	mkdirSync(out, { recursive: true });
	writeFileSync(join(out, 'build.db'), 'references no mount');
	const clean = clearStaleCryptexCaches(root, () => false);
	expect(clean.staleMounts).toEqual([]);
	expect(clean.removedPaths).toEqual([]);
	expect(existsSync(join(out, 'build.db'))).toBe(true);
});

test('the_macos_window_hides_its_native_title_and_keeps_the_accessible_one', () => {
	// UI2 S1 — the overlay titlebar still draws the window TITLE centered on
	// macOS (measured on the built app: "StewardMem" painted over the first
	// session row), because `titleBarStyle: "Overlay"` extends content under
	// the bar but does not, by itself, stop the title text. WindowConfig's
	// `hiddenTitle` ("If true, sets the window title to be hidden on macOS",
	// Tauri v2 reference) removes exactly that. The `title` value STAYS:
	// Mission Control, ⌘Tab and the accessibility tree read it — only the
	// painted text goes. The pin holds both facts: the flag is true, and the
	// title is non-empty (an empty title would trade a collision for an
	// unnamed window).
	const overlay = JSON.parse(
		readFileSync(join(shellRoot, 'src-tauri', 'tauri.macos.conf.json'), 'utf8')
	) as { app: { windows: Array<Record<string, unknown>> } };
	const main = overlay.app.windows.find((w) => w['label'] === 'main');
	expect(main, 'the main window block exists in the macOS overlay').toBeDefined();
	expect(
		main?.['hiddenTitle'],
		'the macOS window must set hiddenTitle: true — without it the overlay ' +
			'titlebar still paints the centered native title over the first session row'
	).toBe(true);
	expect(
		typeof main?.['title'] === 'string' && (main?.['title'] as string).length > 0,
		'the window title must stay non-empty: Mission Control and the ' +
			'accessibility tree read it even while hiddenTitle stops the paint'
	).toBe(true);
	expect(main?.['titleBarStyle']).toBe('Overlay');
});

test('the_sidecar_is_wired_macos_only_and_its_artifacts_are_ignored', () => {
	const base = JSON.parse(
		readFileSync(join(shellRoot, 'src-tauri', 'tauri.conf.json'), 'utf8')
	) as Record<string, unknown>;
	expect(JSON.stringify(base)).not.toContain('externalBin');
	expect(JSON.stringify(base)).not.toContain('SIDECAR_PROVENANCE');

	const overlay = JSON.parse(
		readFileSync(join(shellRoot, 'src-tauri', 'tauri.macos.conf.json'), 'utf8')
	) as {
		app: { windows: Array<{ windowEffects?: { effects: string[] } }> };
		bundle: {
			externalBin: string[];
			resources: string[];
			macOS: {
				minimumSystemVersion: string;
				hardenedRuntime: boolean;
				signingIdentity: string;
				infoPlist: string;
				files: Record<string, string>;
			};
		};
	};
	// brain-afm joins the overlay's externalBin (the chat spine, v1.29.32):
	// the AFM bridge ships beside the kernel; the base config stays clean.
	// shell-vision joins them (the OCR sidecar, IMPROVE05) — one bundle
	// list, three sidecars, all resolved beside the kernel at runtime.
	expect(overlay.bundle.externalBin).toEqual([
		'binaries/brain-server',
		'binaries/brain-afm',
		'binaries/shell-vision',
		// shell-talk (2026-12-17): Talk's listener, the app's own helper.
		'binaries/shell-talk',
		// gjc (rp8-replan W6, the operator's decision B): the governed
		// second coding body, Developer ID lane only, its own entitlements.
		'binaries/gjc'
	]);
	expect(overlay.bundle.resources).toEqual(['binaries/SIDECAR_PROVENANCE.json']);
	expect(overlay.bundle.macOS).toEqual({
		minimumSystemVersion: '15.0',
		hardenedRuntime: true,
		signingIdentity: 'Developer ID Application: Mark Fietje (JHB4UNPL3G)',
		// The platform-keys overlay (round 18 S-E): the bundler's sanctioned
		// infoPlist hook merges CFBundleSupportedPlatforms=[MacOSX] +
		// DTPlatformName=macosx LAST, so System Information reads the app as
		// Apple Silicon (arch_arm) instead of the iOS-kind fall-through.
		infoPlist: './macos-info.plist'
	});
	// THE METALLIB BUNDLE LAW (round 21) — measured, Posture L 2026-11-15:
	// the placement must NOT ride the tauri conf's macOS.files map. The
	// bundler's own seal refuses an unsigned nested bundle in Contents/
	// MacOS (`In subcomponent: mlx-swift_Cmlx.bundle … failed to sign app`)
	// and offers no hook to sign one; the placement lives in
	// scripts/stage-metallib-bundle.sh, called by the release lane (CI),
	// the Developer-ID lane, and the MAS lane (whose nested-exec sweep
	// signs the bundle with the reduced entitlements). The pin keeps the
	// conf clean; a future files-mapping attempt would re-break the seal.
	expect(overlay.bundle.macOS.files).toBeUndefined();
	// The placement's wired legs: the helper exists, and the release lane
	// calls it BEFORE the verify walk (whose metallib check is the law's
	// CI-level proof). The MAS and Developer-ID lanes carry the same call
	// in their own scripts (release-app-store.sh / release-app-sign.sh).
	const helper = readFileSync(
		join(kernelRoot, 'scripts', 'stage-metallib-bundle.sh'),
		'utf8'
	);
	expect(helper).toContain('mlx-swift_Cmlx.bundle');
	expect(helper).toContain('default.metallib');
	// THE RE-SEAL'S RUNTIME FLAG IS UNCONDITIONAL (v1.29.46's first public
	// lane run, 2026-11-18): the walker demands `runtime` on EVERY Mach-O
	// — ad-hoc lane included — and the bundler's own seal carries it on
	// both lanes, so a re-seal without `--options runtime` STRIPS the flag
	// the build just set (the live red: brain-shell re-sealed to
	// flags=0x2(adhoc), the walk refused the bundle). The identity-gated
	// branch below must gate ONLY the timestamp (a secure timestamp needs
	// a real identity; the runtime bit does not) — asserted structurally:
	// the runtime option rides the UNCONDITIONAL argument lists, and the
	// `[ "$SIGN" != "-" ]` branch carries no `--options` of its own.
	expect(
		helper,
		'the re-seal must apply --options runtime unconditionally (both lanes)'
	).toMatch(/RESEAL_ARGS=\(--force --sign "\$SIGN" --options runtime\)/);
	expect(
			helper,
		'the Cmlx bundle signing must apply --options runtime unconditionally (both lanes)'
		).toMatch(/SIGN_ARGS=\(--force\)/); // followed by --sign + runtime outside the identity branch
	const unconditionalRuntime = /SIGN_ARGS=\(--force\)\n\s*if \[ -n "\$SIGN" \]; then\n\s*SIGN_ARGS\+=\(--sign "\$SIGN" --options runtime\)/.test(
		helper
	);
	expect(
		unconditionalRuntime,
		'the Cmlx signing assembles --options runtime BEFORE the identity branch (adhoc keeps it)'
	).toBe(true);
	const timestampBranchHasNoOptions = !/\[ "\$SIGN" != "-" \][^\n]*\n[^\n]*--options/.test(helper);
	expect(
		timestampBranchHasNoOptions,
		'the identity branch must gate only the timestamp — a --options inside it strips runtime from the adhoc lane'
	).toBe(true);
	const releaseWorkflow = readFileSync(
		join(kernelRoot, '.github', 'workflows', 'release.yml'),
		'utf8'
	);
	expect(releaseWorkflow).toContain('scripts/stage-metallib-bundle.sh');
	// The window is opaque (2026-12-18): no sidebar material behind the page.
	expect(overlay.app.windows[0]?.windowEffects).toBeUndefined();

	expect(() =>
		execFileSync('git', ['check-ignore', '-q', 'shell/src-tauri/binaries/'], { cwd: kernelRoot })
	).not.toThrow();
	expect(
		execFileSync('git', ['ls-files', 'shell/src-tauri/binaries'], {
			cwd: kernelRoot,
			encoding: 'utf8'
		}).trim()
	).toBe('');
});


// ── gjc inside the Developer ID app (rp8-replan W6, decision B) ────────────

/**
 * The gjc entitlements file is pinned EXACTLY: the Bun JIT set, every key
 * true, and nothing else — no app-sandbox, no identity keys. gjc breaks the
 * app-sandbox posture on purpose and for itself only.
 */
test('gjc-entitlements.plist is exactly the Bun JIT set, no sandbox', () => {
	const plist = readFileSync(join(kernelRoot, 'scripts', 'gjc-entitlements.plist'), 'utf8');
	const body = plist.replace(/<!--[\s\S]*?-->/g, '');
	const keys = [...body.matchAll(/<key>([^<]+)<\/key>/g)].map((m) => m[1]).sort();
	expect(keys).toEqual([...GJC_ENTITLEMENT_KEYS].sort());
	expect(grantedEntitlements(body)).toEqual([...GJC_ENTITLEMENT_KEYS].sort());
	expect(body).not.toContain('<false');
	expect(body).not.toContain('app-sandbox');
});

/**
 * No other sidecar uses gjc's entitlements: the sidecar entitlements file
 * carries none of the JIT keys, and the only scripts that name the gjc file
 * are gjc's own (the build, the in-app seal, the Tools signing pass).
 */
test('no other sidecar uses the gjc entitlements', () => {
	const sidecar = readFileSync(join(shellRoot, 'src-tauri', 'Entitlements-sidecar.plist'), 'utf8');
	const app = readFileSync(join(shellRoot, 'src-tauri', 'Entitlements.plist'), 'utf8');
	for (const key of GJC_ENTITLEMENT_KEYS) {
		expect(sidecar).not.toContain(key);
		expect(app).not.toContain(key);
	}
	const seal = readFileSync(join(kernelRoot, 'scripts', 'seal-gjc-in-app.sh'), 'utf8');
	expect(seal).toContain('GJC="$APP/Contents/MacOS/gjc"');
	expect(seal).toContain('--entitlements "$ENTITLEMENTS" "$GJC"');
	// The gjc parent re-seal carries no entitlements: it runs BEFORE the Talk
	// seal, which gives the app its one key (the next pins hold the order).
	expect(seal).toMatch(/codesign --force --sign "\$SIGN" --options runtime \$\{TS\[@\]\+"\$\{TS\[@\]\}"\} "\$APP"/);
	const sign = readFileSync(join(kernelRoot, 'scripts', 'release-app-sign.sh'), 'utf8');
	expect(sign).toContain('gjc-*) sign_ents=(--entitlements "$REPO_ROOT/scripts/gjc-entitlements.plist") ;;');
	expect(sign).toContain('scripts/seal-gjc-in-app.sh');
	// The App Store lane removes gjc and never names its entitlements.
	const mas = readFileSync(join(kernelRoot, 'scripts', 'release-app-store.sh'), 'utf8');
	expect(mas).not.toContain('gjc-entitlements.plist');
	expect(mas).toContain('rm -f "$APP/Contents/MacOS/gjc"');
	const masConf = readFileSync(join(shellRoot, 'src-tauri', 'tauri.appstore.conf.json'), 'utf8');
	expect(masConf).not.toContain('gjc');
});

/**
 * The App Store helpers inherit the app's sandbox: app-sandbox + inherit,
 * and NOTHING else. Any OTHER sandbox key (network, files) or an identity key
 * makes the system abort the child, or ITMS-90885 refuse the upload.
 * Measured 2026-12-14: without inherit the kernel died at launch with
 * SIGTRAP. The PCC key does NOT ride here (2026-12-15): a bare nested
 * executable that claims it is killed at launch, so it belongs to the
 * wrapped brain-afm helper alone (the next pin).
 */
test('the mas sidecar entitlements are sandbox+inherit, no pcc key', () => {
	const plist = readFileSync(join(shellRoot, 'src-tauri', 'Entitlements-sidecar.plist'), 'utf8');
	const body = plist.replace(/<!--[\s\S]*?-->/g, '');
	const keys = [...body.matchAll(/<key>([^<]+)<\/key>/g)].map((m) => m[1]).sort();
	expect(keys).toEqual(['com.apple.security.app-sandbox', 'com.apple.security.inherit']);
	expect(body).not.toContain('<false');
	expect(body).not.toContain('application-identifier');
	expect(body).not.toContain('team-identifier');
	expect(body).not.toContain('private-cloud-compute');
	const mas = readFileSync(join(kernelRoot, 'scripts', 'release-app-store.sh'), 'utf8');
	expect(mas).toContain("grep 'com.apple.security.inherit'");
	// The metallib placement follows brain-afm into the helper app, and
	// re-seals whichever bundle holds the bundle.
	const metallib = readFileSync(
		join(kernelRoot, 'scripts', 'stage-metallib-bundle.sh'),
		'utf8'
	);
	expect(metallib).toContain('HELPER_DIR="$APP/Contents/Helpers/brain-afm.app/Contents/MacOS"');
	expect(metallib).toContain('OWNER="$APP/Contents/Helpers/brain-afm.app"');
	expect(metallib).toContain('codesign "${RESEAL_ARGS[@]}" "$OWNER"');
});

/**
 * The brain-afm HELPER APP is the one place the private-cloud-compute key
 * lives (operator measurements, 2026-12-15): a bare executable claiming the
 * key is killed at launch (exit 137), a helper without inherit dies with
 * SIGTRAP, and a network key beside inherit kills it too. So the helper is
 * app-sandbox + inherit + the PCC key + its own identity, under its own
 * profile, and the lane checks that profile for the key and the App ID
 * before it builds, then the signed bytes afterwards.
 */
test('the brain-afm helper carries the pcc key under its own profile', () => {
	const plist = readFileSync(
		join(shellRoot, 'src-tauri', 'Entitlements-afm-helper.plist'),
		'utf8'
	);
	const body = plist.replace(/<!--[\s\S]*?-->/g, '');
	const keys = [...body.matchAll(/<key>([^<]+)<\/key>/g)].map((m) => m[1]).sort();
	expect(keys).toEqual([
		'com.apple.application-identifier',
		'com.apple.developer.private-cloud-compute',
		'com.apple.developer.team-identifier',
		'com.apple.security.app-sandbox',
		'com.apple.security.inherit'
	]);
	expect(body).toContain('<string>JHB4UNPL3G.com.stewardmem.shell.mas.afm</string>');
	expect(body).toContain('<string>JHB4UNPL3G</string>');
	expect(body).not.toContain('com.apple.security.network');
	expect(body).not.toContain('<false');

	const mas = readFileSync(join(kernelRoot, 'scripts', 'release-app-store.sh'), 'utf8');
	// The wrap: brain-afm leaves Contents/MacOS for the helper app, with
	// its profile embedded, before the nested sweep.
	expect(mas).toContain('HELPER="$APP/Contents/Helpers/brain-afm.app"');
	expect(mas).toContain(
		'mv "$APP/Contents/MacOS/brain-afm" "$HELPER_MACOS/brain-afm"'
	);
	expect(mas).toContain('cp "$HELPER_PROFILE" "$HELPER/Contents/embedded.provisionprofile"');
	// ITMS-91009 (2026-12-15): the copy carried the download's quarantine
	// attribute into the helper, and Apple refused the upload. The embedded
	// copy is stripped, and the finished bundle is walked for the attribute.
	const copy = mas.indexOf('cp "$HELPER_PROFILE" "$HELPER/Contents/embedded.provisionprofile"');
	const strip = mas.indexOf('xattr -c "$HELPER/Contents/embedded.provisionprofile"');
	const sweep = mas.indexOf("grep -c 'com.apple.quarantine'");
	expect(strip).toBeGreaterThan(copy);
	expect(sweep).toBeGreaterThan(strip);
	// The helper is signed with its own set, inside-out (the resource bundle
	// first), before the main app is re-sealed.
	const bundleSign = mas.indexOf('"$HELPER_MACOS/mlx-swift_Cmlx.bundle"');
	const helperSign = mas.indexOf('--entitlements "$HELPER_ENTITLEMENTS"');
	const mainSeal = mas.indexOf('--entitlements shell/src-tauri/Entitlements.plist');
	expect(bundleSign).toBeGreaterThan(-1);
	expect(helperSign).toBeGreaterThan(bundleSign);
	expect(mainSeal).toBeGreaterThan(helperSign);
	// The profile is checked for the key AND the helper's App ID before the
	// build, and the embedded copy is re-read afterwards.
	expect(mas).toContain('HELPER_APP_ID="JHB4UNPL3G.$HELPER_BUNDLE_ID"');
	expect(mas).toContain("grep -A 1 \"$PCC_KEY\" <<<\"$HELPER_XML\" | tail -1 | grep '<true'");
	expect(mas).toContain("grep 'com.apple.security.network' <<<\"$HELPER_ENTS\"");
	expect(mas).toContain("the helper's EMBEDDED profile does not grant $PCC_KEY");
	// The sweep's others must not carry the key.
	expect(mas).toContain('carries the PCC key — a bare nested executable claiming it');
});

/**
 * The App Store lane removes the compiled-out detector: stewardmem-detect's
 * module is `#[cfg]`-gated out of the mas shell, but the bundler
 * auto-bundles every cargo bin under src/bin/, so the binary still lands in
 * Contents/MacOS — dead weight a reviewer can see (the 2026-12-14 drill's
 * finding). The lane must remove it on the bytes, named, like gjc.
 */
test('the App Store lane removes stewardmem-detect from the bundle', () => {
	const mas = readFileSync(join(kernelRoot, 'scripts', 'release-app-store.sh'), 'utf8');
	expect(mas).toContain('rm -f "$APP/Contents/MacOS/stewardmem-detect"');
	expect(mas).toContain(
		'stewardmem-detect is still in the MAS bundle — the App Store lane excludes it'
	);
});

/**
 * The App Store lane packs the staged files without rebuilding them, and on
 * 2026-12-15 it packed the day before's kernel. Run against real throwaway
 * repositories: a text or docs change keeps the stage, a source change
 * refuses it whether committed, uncommitted or untracked.
 */
test('a stage older than its sources is refused, a text change is not', () => {
	const root = tempDir('brain-fresh-');
	const stagedDir = tempDir('brain-fresh-staged-');
	const sh = (...args: string[]) =>
		execFileSync(
			'git',
			['-c', 'user.name=t', '-c', 'user.email=t@example.invalid', '-c', 'commit.gpgsign=false', ...args],
			{ cwd: root, encoding: 'utf8' }
		).trim();
	const put = (path: string, text: string) => {
		mkdirSync(join(root, path, '..'), { recursive: true });
		writeFileSync(join(root, path), text);
	};
	const check = (): string => stagedFreshnessFailures({ root, stagedDir }).join('\n');

	sh('init', '-q');
	put('src/lib.rs', 'one');
	put('shell/src/en.json', 'one');
	sh('add', '-A');
	sh('commit', '-qm', 'one');
	expect(check()).toContain('no staging record');

	const name = 'brain-server-aarch64-apple-darwin';
	const bytes = thin('arm64');
	writeFileSync(join(stagedDir, name), bytes);
	const record = {
		kernel_commit: sh('rev-parse', 'HEAD'),
		source_dirty: false,
		artifacts: [
			{ name, sha256: createHash('sha256').update(bytes).digest('hex'), size: bytes.length }
		]
	};
	const write = (value: object) =>
		writeFileSync(join(stagedDir, 'SIDECAR_PROVENANCE.json'), JSON.stringify(value));
	write(record);
	expect(check()).toBe('');

	put('shell/src/en.json', 'two');
	put('docs/new.md', 'new');
	sh('add', '-A');
	sh('commit', '-qm', 'text only');
	expect(check()).toBe('');

	put('src/new.rs', 'untracked');
	expect(check()).toContain('src/new.rs');
	rmSync(join(root, 'src/new.rs'));
	put('src/lib.rs', 'two');
	expect(check()).toContain('src/lib.rs');
	sh('commit', '-qam', 'source');
	expect(check()).toContain('src/lib.rs');

	write({ ...record, kernel_commit: sh('rev-parse', 'HEAD') });
	expect(check()).toBe('');
	write({ ...record, kernel_commit: sh('rev-parse', 'HEAD'), source_dirty: true });
	expect(check()).toContain('dirty tree');
	write({ ...record, kernel_commit: '0'.repeat(40) });
	expect(check()).toContain('cannot compare');
	write({ ...record, kernel_commit: sh('rev-parse', 'HEAD') });
	writeFileSync(join(stagedDir, name), 'tampered');
	expect(check()).toContain('sha256');

	// The lane asks before it builds, and before a dry run says green.
	const mas = readFileSync(join(kernelRoot, 'scripts', 'release-app-store.sh'), 'utf8');
	const asked = mas.indexOf('node shell/scripts/sidecar.mjs check-staged');
	expect(asked).toBeGreaterThan(-1);
	expect(mas.indexOf('if [[ "$DRY_RUN" == "1" ]]')).toBeGreaterThan(asked);
});

// ── shell-talk: the one process that records from the microphone ──────────

/**
 * Talk's entitlements file is the microphone key and nothing else; no other
 * file of the app or its helpers grants it, and the store edition gets it on
 * the app (its helpers inherit the app's sandbox).
 */
test('Entitlements-talk.plist is exactly the microphone key, and only shell-talk and the app get it', () => {
	const plist = readFileSync(join(shellRoot, 'src-tauri', 'Entitlements-talk.plist'), 'utf8');
	const body = plist.replace(/<!--[\s\S]*?-->/g, '');
	expect(grantedEntitlements(body)).toEqual([...TALK_ENTITLEMENT_KEYS]);
	expect([...body.matchAll(/<key>([^<]+)<\/key>/g)].map((m) => m[1])).toEqual([...TALK_ENTITLEMENT_KEYS]);
	for (const other of ['Entitlements-sidecar.plist', 'Entitlements-afm-helper.plist']) {
		const text = readFileSync(join(shellRoot, 'src-tauri', other), 'utf8').replace(/<!--[\s\S]*?-->/g, '');
		expect(text, other).not.toContain('audio-input');
	}
	expect(readFileSync(join(kernelRoot, 'scripts', 'gjc-entitlements.plist'), 'utf8')).not.toContain('audio-input');
	const store = readFileSync(join(shellRoot, 'src-tauri', 'Entitlements.plist'), 'utf8').replace(/<!--[\s\S]*?-->/g, '');
	expect(grantedEntitlements(store)).toContain('com.apple.security.device.audio-input');
	// macOS refuses the microphone to an app that does not say why.
	const info = readFileSync(join(shellRoot, 'src-tauri', 'Info.plist'), 'utf8');
	expect(info).toMatch(/<key>NSMicrophoneUsageDescription<\/key>\s*<string>[^<]{10,}<\/string>/);
});

/**
 * TCC reads the microphone key on the RESPONSIBLE process: the app that
 * launched shell-talk. Measured 2026-12-18 with the key on shell-talk alone:
 * tccd logged "requires entitlement com.apple.security.device.audio-input but
 * it is missing for responsible=... brain-shell", refused without a prompt,
 * and the app never appeared in Privacy & Security > Microphone. So the seal
 * gives the app the same key, checks it, and every later re-seal keeps it.
 */
test('the Talk seal signs shell-talk and re-seals the parent with the microphone key', () => {
	const seal = readFileSync(join(kernelRoot, 'scripts', 'seal-talk-in-app.sh'), 'utf8');
	expect(seal).toContain('ENTITLEMENTS="$REPO/shell/src-tauri/Entitlements-talk.plist"');
	expect(seal).toContain('TALK="$APP/Contents/MacOS/shell-talk"');
	expect(seal).toContain('--entitlements "$ENTITLEMENTS" "$TALK"');
	expect(seal).toContain('--entitlements "$ENTITLEMENTS" "$APP"');
	expect(seal).toContain('codesign -d --entitlements - "$APP" 2>/dev/null | grep -q "com.apple.security.device.audio-input"');
	// The metallib step re-seals the app after this one; it keeps the key.
	const metallib = readFileSync(join(kernelRoot, 'scripts', 'stage-metallib-bundle.sh'), 'utf8');
	expect(metallib).toContain('RESEAL_ARGS+=(--preserve-metadata=entitlements)');
	// The gjc seal re-seals the app bare, so it must come first in every lane.
	for (const lane of ['release-app-sign.sh', 'install-service.sh']) {
		const text = readFileSync(join(kernelRoot, 'scripts', lane), 'utf8');
		expect(text, lane).toContain('scripts/seal-talk-in-app.sh');
		expect(text.indexOf('scripts/seal-gjc-in-app.sh" '), lane).toBeGreaterThan(-1);
		expect(text.indexOf('scripts/seal-gjc-in-app.sh" '), lane).toBeLessThan(text.indexOf('scripts/seal-talk-in-app.sh" '));
	}
	// The App Store lane never runs it, and checks the helper is bundled.
	const mas = readFileSync(join(kernelRoot, 'scripts', 'release-app-store.sh'), 'utf8');
	expect(mas).not.toContain('seal-talk-in-app.sh');
	expect(mas).toContain('for b in brain-server brain-afm shell-vision shell-talk; do');
	const masConf = readFileSync(join(shellRoot, 'src-tauri', 'tauri.appstore.conf.json'), 'utf8');
	expect(masConf).toContain('binaries/shell-talk');
	expect(readFileSync(scriptPath, 'utf8')).toContain("const swiftSidecars = ['brain-afm', 'shell-vision', TALK_NAME];");
});

/** Both CI app lanes seal shell-talk before the verify walk. */
test('the CI app lanes seal shell-talk before the verify walk', () => {
	for (const workflow of ['release.yml', 'shell.yml']) {
		const yml = readFileSync(join(kernelRoot, '.github', 'workflows', workflow), 'utf8');
		const seal = yml.indexOf('scripts/seal-talk-in-app.sh');
		expect(seal, workflow).toBeGreaterThan(-1);
		expect(seal, workflow).toBeLessThan(yml.indexOf('node shell/scripts/sidecar.mjs verify'));
		// After the gjc seal, whose bare re-seal would drop the app's key.
		expect(yml.indexOf('scripts/seal-gjc-in-app.sh'), workflow).toBeLessThan(seal);
	}
});

/** Both CI app lanes seal gjc BEFORE the metallib placement and the verify walk. */
test('the CI app lanes seal gjc before the verify walk', () => {
	for (const workflow of ['release.yml', 'shell.yml']) {
		const yml = readFileSync(join(kernelRoot, '.github', 'workflows', workflow), 'utf8');
		const seal = yml.indexOf('scripts/seal-gjc-in-app.sh');
		const metallib = yml.indexOf('scripts/stage-metallib-bundle.sh');
		const verify = yml.indexOf('node shell/scripts/sidecar.mjs verify');
		expect(seal, workflow).toBeGreaterThan(-1);
		expect(seal, workflow).toBeLessThan(metallib);
		expect(seal, workflow).toBeLessThan(verify);
	}
});

/** The stage's gjc law: record names the pins, the target, and the bytes. */
test('gjc stages only when its record names the pins and the bytes', () => {
	const pins = gjcPins(readFileSync(join(kernelRoot, 'scripts', 'gjc-sidecar.sh'), 'utf8'));
	expect(pins.version).toMatch(/^\d+\.\d+\.\d+$/);
	expect(pins.commit).toMatch(/^[0-9a-f]{40}$/);
	const good = { version: pins.version, source_commit: pins.commit, target: 'darwin-arm64', sha256: 'ab' };
	expect(gjcRecordFailures(good, pins, 'ab')).toEqual([]);
	expect(gjcRecordFailures({ ...good, version: '0.0.1' }, pins, 'ab')[0]).toContain('version 0.0.1');
	expect(gjcRecordFailures({ ...good, source_commit: 'x' }, pins, 'ab')[0]).toContain('commit x');
	expect(gjcRecordFailures({ ...good, target: 'linux-x64' }, pins, 'ab')[0]).toContain('target linux-x64');
	expect(gjcRecordFailures(good, pins, 'cd')[0]).toContain('hash to cd');
	expect(gjcRecordFailures(null, pins, 'ab')).toEqual(['gjc: no provenance record']);
});

/** The entitlements display parse reads only granted (true) keys. */
test('grantedEntitlements reads true keys only', () => {
	const xml =
		'<plist><dict><key>a.b</key><true/><key>c.d</key><false/><key>e.f</key>\n  <true />' +
		'<key>g.h</key><string>x</string></dict></plist>';
	expect(grantedEntitlements(xml)).toEqual(['a.b', 'e.f']);
	expect(grantedEntitlements('')).toEqual([]);
});


/**
 * The verify walk's gjc law on a fixture (decision B): a record that names
 * the staged gjc demands Contents/MacOS/gjc carrying exactly the gjc set;
 * gjc without it reds; the set on any OTHER Mach-O reds.
 */
test('the walker demands gjc with its own entitlements and refuses them elsewhere', () => {
	const fixture = makeFixture();
	const versions = readVersions(kernelRoot) as Versions;
	const gjcBundled = join(fixture.bundle, 'Contents', 'MacOS', 'gjc');
	writeFileSync(gjcBundled, fat(['x86_64', 'arm64'], 'gjc/0.22.3'));
	chmodSync(gjcBundled, 0o755);
	const gjcStaged = join(fixture.staged, 'gjc-aarch64-apple-darwin');
	writeFileSync(gjcStaged, thin('arm64', 'gjc'));
	const specs = [
		...fixture.record.artifacts.map((a) => ({
			name: a.name,
			target: a.target,
			path: join(fixture.staged, a.name)
		})),
		{ name: 'gjc-aarch64-apple-darwin', target: 'aarch64-apple-darwin', path: gjcStaged }
	];
	const record = provenanceFor({ root: kernelRoot, artifacts: specs }) as ProvenanceRecord;
	record.source_dirty = false;
	writeRecord(fixture, record);
	expect(versions.kernelVersion).toBeTruthy();

	const green = verify(fixture.bundle, fixture.staged, { STUB_JIT_FOR: 'MacOS/gjc' });
	expect(output(green)).not.toContain('FAIL');
	expect(green.status).toBe(0);

	const bare = verify(fixture.bundle, fixture.staged, { STUB_JIT_FOR: '' });
	expect(bare.status).toBe(1);
	expect(output(bare)).toContain('FAIL entitlements Contents/MacOS/gjc');

	const leaked = verify(fixture.bundle, fixture.staged, {
		STUB_JIT_FOR: 'MacOS/gjc MacOS/brain-server'
	});
	expect(leaked.status).toBe(1);
	expect(output(leaked)).toContain("FAIL entitlements Contents/MacOS/brain-server: carries gjc's JIT entitlements");

	rmSync(gjcBundled);
	const lost = verify(fixture.bundle, fixture.staged, { STUB_JIT_FOR: 'MacOS/gjc' });
	expect(lost.status).toBe(1);
	expect(output(lost)).toContain('FAIL membership: Contents/MacOS/gjc');
});

/**
 * The app's main executable carries the microphone key (TCC checks the app
 * that launched shell-talk, and the system's dictation asks as the app);
 * without it macOS refuses Talk and Dictate without asking. No sidecar but
 * shell-talk may carry it.
 */
test('the walker demands the microphone key on the app and refuses it on the kernel', () => {
	const fixture = makeFixture();
	const green = verify(fixture.bundle, fixture.staged);
	expect(output(green)).not.toContain('FAIL');
	expect(green.status).toBe(0);

	const bare = verify(fixture.bundle, fixture.staged, { STUB_MIC_FOR: '' });
	expect(bare.status).toBe(1);
	expect(output(bare)).toContain('FAIL entitlements Contents/MacOS/brain-shell: [] is not the Talk set');

	const leaked = verify(fixture.bundle, fixture.staged, { STUB_MIC_FOR: 'MacOS/brain-shell MacOS/brain-server' });
	expect(leaked.status).toBe(1);
	expect(output(leaked)).toContain('FAIL entitlements Contents/MacOS/brain-server: carries the microphone key');
});
