import { spawnSync } from 'node:child_process';
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { delimiter, dirname, join } from 'node:path';
import { afterAll, expect, test } from 'vitest';
import { shellRoot } from './fixtures';

type PackageManifest = {
	version?: string;
	scripts: Record<string, string>;
	engines?: Record<string, string>;
};

const packageText = readFileSync(join(shellRoot, 'package.json'), 'utf8');
const manifest = JSON.parse(packageText) as PackageManifest;
const workflow = readFileSync(
	join(shellRoot, '..', '.github', 'workflows', 'shell.yml'),
	'utf8'
);
const readme = readFileSync(join(shellRoot, 'README.md'), 'utf8');
const playwrightConfig = readFileSync(join(shellRoot, 'playwright.config.ts'), 'utf8');

test('shell_ci_contract_is_fail_closed_clean_runner_and_e2e_gated', () => {
	expect(manifest.engines?.['node']).toBe('>=24 <27');
	expect(manifest.scripts['gen:api']).toBe(
		'openapi-typescript ../openapi.yaml -o src/lib/api/schema.d.ts'
	);
	expect(manifest.scripts['test']).toBe('vitest run');
	expect(manifest.scripts).not.toHaveProperty('pretest');

	for (const path of [
		'shell/**',
		'openapi.yaml',
		'plugin/fixtures/invisible-classes.json',
		'.github/workflows/shell.yml'
	]) {
		expect(workflow).toContain(`- '${path}'`);
	}
	expect(workflow).toContain('permissions:\n  contents: read');
	expect(workflow).toMatch(/timeout-minutes:\s*60/);
	expect(workflow).toContain('pnpm install --frozen-lockfile');
	expect(workflow).toContain('pnpm lint');
	expect(workflow).toContain('pnpm check');
	expect(workflow).toContain('pnpm test');
	expect(workflow).toContain('pnpm build');
	expect(workflow).toContain('pnpm audit --prod --audit-level high');
	expect(workflow).toContain('cargo build --offline --locked --bin brain-server');
	// The Rust core's pins must RUN in this lane. `src-tauri` had clippy and a
	// build but no `cargo test`, so behavioral pins in the core compiled in CI
	// and never executed — the exact shape of a guard that does not exist.
	// Red-proofed 2026-10-18 by removing this step: every core pin still passed
	// locally and the lane stayed green, because nothing in it ran them.
	expect(workflow).toContain(
		'cargo test --manifest-path src-tauri/Cargo.toml --locked --offline'
	);
	expect(workflow).toContain('pnpm exec openapi-typescript ../openapi.yaml -o "$generated"');
	expect(workflow).toContain('cmp src/lib/api/schema.d.ts "$generated"');
	expect(workflow).toContain('pnpm exec playwright install --with-deps chromium webkit');
	// 1.100, matching the toolchain the server binaries build with AND the
	// one the committed Cargo.lock was written by (the 1.29.45 decision:
	// the lockfile is the local toolchain's artifact; an old pin against a
	// new lock reds the lane at `cargo fetch --locked`). The pin itself is
	// still required — the lane must not float to `stable`.
	expect(workflow).toContain('toolchain: 1.100');
	expect(workflow).not.toContain('toolchain: stable');
	expect(workflow).toContain('E2E_KERNEL_PORT: 8799');
	expect(workflow).toContain('pnpm test:e2e --workers=1');
	expect(workflow).toContain('pnpm tauri build --no-bundle');
	expect(workflow).toContain('cargo install cargo-audit --version 0.22.2 --locked');
	expect(workflow).not.toContain('|| true');

	for (const action of [
		'actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1',
		'pnpm/action-setup@73e46992e05b19abd31f2f3c20e0e7370d762115', // v6.1.1
		'actions/setup-node@949feb2413d6458794dcd2491c4babbbce0c15c1',
		'Swatinem/rust-cache@d1527c8f67ef9af357290475d4af4b0fab8f12e0', // v2.9.3
		'dtolnay/rust-toolchain@6bed0761d98439e5a578e2877258200ad565ba87'
	]) {
		expect(workflow).toContain(action);
	}
	for (const line of workflow.split('\n')) {
		const match = line.match(/uses:\s*(\S+)/);
		const reference = match?.[1];
		if (reference === undefined || reference.startsWith('./')) continue;
		expect(reference).toMatch(/@[0-9a-f]{40}$/);
	}
	expect(workflow).toContain('libwebkit2gtk-4.1-dev');
	expect(workflow).toContain('uses: ./.github/actions/huggingface-prefetch');
	expect(workflow).toContain('shell/src-tauri');
	expect(workflow).toContain('workspaces: shell/src-tauri');

	expect(playwrightConfig).toContain("workers: process.env['CI'] ? 1 : undefined");
	expect(playwrightConfig).toContain("name: 'webkit'");
	expect(playwrightConfig).toContain('bypassCSP: false');
	expect(readme).toContain('>=24 <27');
	expect(readme).toContain('Node 24');
});

test('the_e2e_run_leaves_the_folder_a_kernel_serves_alone', () => {
	const ignored = readFileSync(join(shellRoot, '.gitignore'), 'utf8').split('\n');
	const viteConfig = readFileSync(join(shellRoot, 'vite.config.ts'), 'utf8');
	expect(ignored).toEqual(expect.arrayContaining(['build-e2e/', 'build-test/']));
	expect(playwrightConfig).toContain("SHELL_BUILD_DIR: 'build-e2e'");
	expect(playwrightConfig).toContain('vite preview --config e2e/preview.config.ts');
	expect(viteConfig).toContain("pages: process.env.SHELL_BUILD_DIR || 'build'");

	const root = mkdtempSync(join(tmpdir(), 'shell-policy-'));
	try {
		const page = (folder: string) => join(root, folder, 'index.html');
		const inject = (folder: string) => {
			const { status } = spawnSync('node', [join(shellRoot, 'scripts/inject-csp.mjs')], {
				cwd: root,
				env: { ...process.env, SHELL_BUILD_DIR: folder }
			});
			expect(status).toBe(0);
		};
		const carriesPolicy = (folder: string) =>
			readFileSync(page(folder), 'utf8').includes('Content-Security-Policy');
		for (const folder of ['build', 'build-e2e']) {
			mkdirSync(join(root, folder));
			writeFileSync(page(folder), '<html><head></head></html>');
		}
		inject('build-e2e');
		expect([carriesPolicy('build-e2e'), carriesPolicy('build')]).toEqual([true, false]);
		inject('');
		expect(carriesPolicy('build')).toBe(true);
	} finally {
		rmSync(root, { recursive: true, force: true });
	}
});

/**
 * III-1 — the cert-free macOS bundle lane: stage both kernel arches, build
 * the universal app, WALK every Mach-O, and plant an unsigned helper that
 * must make the walk FAIL. No secrets, so it may run on the public mirror.
 * Its first real execution is OWED until the next mirror push; the register
 * row says so rather than claiming a run nobody has observed.
 */
test('the_macos_bundle_lane_stages_builds_and_walks', () => {
	expect(workflow).toContain('bundle-macos:');
	// The lane stages the sidecar, and staging builds brain-afm — a macOS 27
	// FoundationModels surface. The xcode-27 label is the same one the Swift
	// package's own lane gates on; macos-latest's newest Xcode cannot compile
	// the stage step.
	expect(workflow).toContain('runs-on: xcode-27');
	expect(workflow).toContain('node shell/scripts/sidecar.mjs stage');
	// ARM64-ONLY (III-5, the operator's 2026-10-29 decision): the lane
	// mirrors the shipped shape, and APPLE_SIGNING_IDENTITY overrides the
	// overlay's Developer ID pin back to ad-hoc — the public Actions hold
	// no certificate and must never sign (D6; the measured red that taught
	// this: the first push carrying the overlay failed in 2m13s trying to
	// sign with an identity the runner does not hold).
	expect(workflow).toContain('pnpm tauri build --bundles app --target aarch64-apple-darwin');
	expect(workflow).toContain('APPLE_SIGNING_IDENTITY: "-"');
	expect(workflow).toContain('node shell/scripts/sidecar.mjs verify');
	expect(workflow).toContain('targets: aarch64-apple-darwin,x86_64-apple-darwin');
	expect(workflow).toContain('codesign --remove-signature');
	expect(workflow).toContain('planted-helper');
	// The lane is deliberately secret-free: ad-hoc signing needs no keychain.
	const bundleJob = workflow.slice(workflow.indexOf('bundle-macos:'));
	expect(bundleJob).not.toContain('secrets.');
	expect(bundleJob).toContain('Contents/MacOS/brain-server" --version');
});

/**
 * III-4 prep — the shell's version is written in FOUR places, and the one the
 * UPDATER compares is the runtime one (`tauri.conf.json` → the bundle's
 * Info.plist). A release that bumps three of them ships an app that believes
 * it is 0.1.0 while the manifest announces 0.1.1: the updater then offers the
 * same build forever, and the npm package and the crate carry a number nobody
 * diffed against a measurement. Nothing else in this tree holds these four
 * together, so the four are held together here.
 */
test('the_shell_version_is_one_number_in_every_place_it_is_written', () => {
	const tauriConf = JSON.parse(
		readFileSync(join(shellRoot, 'src-tauri', 'tauri.conf.json'), 'utf8')
	) as { version?: string };
	const cargoToml = readFileSync(join(shellRoot, 'src-tauri', 'Cargo.toml'), 'utf8');
	const cargoLock = readFileSync(join(shellRoot, 'src-tauri', 'Cargo.lock'), 'utf8');

	const packageVersion = manifest.version;
	// The `[package]` section is first, so the first line-anchored `version =`
	// is the crate's own.
	const cargoVersion = /^version = "([^"]+)"/m.exec(cargoToml)?.[1];
	const lockVersion = /\nname = "brain-shell"\nversion = "([^"]+)"\n/.exec(cargoLock)?.[1];

	expect(packageVersion, 'package.json carries no version').toBeTruthy();
	expect(cargoVersion, 'src-tauri/Cargo.toml carries no package version').toBeTruthy();
	expect(lockVersion, 'the lockfile carries no brain-shell version').toBeTruthy();
	expect(tauriConf.version, 'tauri.conf.json carries no version').toBeTruthy();

	// The runtime version is the one the updater compares, so it leads.
	expect(
		tauriConf.version,
		'the runtime version (tauri.conf.json) must equal the package version'
	).toBe(packageVersion);
	expect(cargoVersion, 'Cargo.toml must carry the package version').toBe(packageVersion);
	expect(lockVersion, 'the lockfile must carry the package version').toBe(packageVersion);

	// And it is a version, not a label.
	expect(packageVersion).toMatch(/^\d+\.\d+\.\d+$/);
});

/**
 * III-2 — the keychain dependency is target-gated, and the mock seam stays
 * portable. `keyring-core` is pure Rust and must build on the Ubuntu lane so
 * the mock-store pins compile there; only the Apple store is macOS-gated. The
 * v1 `keyring` wrapper is declined by name (no injection point).
 */
test('the_keychain_dependencies_are_target_gated_and_use_keyring_core', () => {
	const cargoToml = readFileSync(join(shellRoot, 'src-tauri', 'Cargo.toml'), 'utf8');
	const cargoLock = readFileSync(join(shellRoot, 'src-tauri', 'Cargo.lock'), 'utf8');

	const table = (header: string): string => {
		const at = cargoToml.indexOf(header);
		expect(at, `Cargo.toml lost ${header}`).toBeGreaterThanOrEqual(0);
		const rest = cargoToml.slice(at + header.length);
		const end = rest.search(/^\[/m);
		return end === -1 ? rest : rest.slice(0, end);
	};

	const dependencies = table('[dependencies]');
	const macDependencies = table(`[target.'cfg(target_os = "macos")'.dependencies]`);

	// Portable: the mock-store tests run on Linux.
	expect(dependencies).toMatch(/^keyring-core\s*=\s*"1\.0\.1"$/m);
	// Apple-only: Linux must never build the platform store.
	expect(macDependencies).toMatch(
		/^apple-native-keyring-store\s*=\s*\{[^}]*version\s*=\s*"1\.0\.2"[^}]*\}$/m
	);
	expect(macDependencies).toContain('features = ["keychain"]');
	expect(dependencies).not.toContain('apple-native-keyring-store');

	// The v1 meta-crate is declined: it hard-wires the platform store in a
	// process-global default, which makes the mock seam impossible.
	expect(cargoToml).not.toMatch(/^keyring\s*=/m);

	// The lock resolves the two real crates and no `keyring` package (the
	// exact line, not the `keyring-core` substring).
	expect(cargoLock).toContain('\nname = "keyring-core"\n');
	expect(cargoLock).toContain('\nname = "apple-native-keyring-store"\n');
	expect(cargoLock).not.toContain('\nname = "keyring"\n');

	// C10, amended by the launch round (2026-12-10): the shell lane now
	// fetches its own registry explicitly, before the offline test. The
	// fetch populates the cache the offline test resolves from; clippy
	// stays online and the test stays `--locked --offline`.
	expect(workflow).toContain(
		'cargo fetch --locked --manifest-path shell/src-tauri/Cargo.toml'
	);
	expect(workflow).toContain(
		'cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings'
	);
	expect(workflow).toContain(
		'cargo test --manifest-path src-tauri/Cargo.toml --locked --offline'
	);
});

test('the_macos_lane_names_the_native_kit_it_compiled', () => {
	const lane = readFileSync(
		join(shellRoot, '..', '.github', 'workflows', 'shell-macos.yml'),
		'utf8'
	);
	expect(lane).toMatch(
		/^ {4}env:\n {6}DEVELOPER_DIR: \/Applications\/Xcode_27\.3\.app\/Contents\/Developer$/m
	);
	const steps = lane.split(/^ {6}- name: /m);
	const at = (name: string): number => steps.findIndex((step) => step.startsWith(`${name}\n`));
	const kit = at('Native kit target');
	expect(kit).toBeGreaterThan(at('Assert the macOS 27 SDK is present'));
	expect(kit).toBeLessThan(at('Compile the FoundationModels bridge'));

	const script = (steps[kit] ?? '').split(/^ {8}run: \|\n/m)[1] ?? '';
	const bin = mkdtempSync(join(tmpdir(), 'ci-gates-'));
	const handedOn = join(bin, 'env');
	const answer = (sdk: string) => {
		writeFileSync(join(bin, 'xcrun'), `#!/bin/sh\necho "${sdk}"\n`, { mode: 0o755 });
		return spawnSync('/bin/bash', ['-c', script], {
			encoding: 'utf8',
			cwd: join(shellRoot, '..'),
			env: { ...process.env, PATH: `${bin}:${process.env.PATH}`, GITHUB_ENV: handedOn }
		});
	};
	for (const [sdk, said] of [
		['27.3', 'native-kit: real'],
		['27.10', 'native-kit: real'],
		['28.0', 'native-kit: real'],
		['27.2', 'native-kit: stub'],
		['26.5', 'native-kit: stub']
	] as const) {
		const ran = answer(sdk);
		expect(ran.status, `${sdk} ${ran.stderr}`).toBe(0);
		expect(ran.stdout.trim().split('\n').at(-1), sdk).toBe(said);
		expect(readFileSync(handedOn, 'utf8').trim().split('\n').at(-1), sdk).toBe(
			said.replace('native-kit: ', 'SHELL_NATIVE_KIT=')
		);
	}
	expect(answer('').status).not.toBe(0);
	rmSync(bin, { recursive: true });
});

test('the_store_lane_carries_exactly_the_two_file_keys', () => {
	const plistPath = join(shellRoot, 'src-tauri', 'Entitlements.plist');
	const plist = readFileSync(plistPath, 'utf8');
	const granted = plist.replace(/<!--[\s\S]*?-->/g, '');
	const fileKeys = [...granted.matchAll(/<key>(com\.apple\.security\.files\.[^<]+)<\/key>/g)]
		.map((found) => found[1])
		.sort();
	expect(fileKeys).toEqual([
		'com.apple.security.files.bookmarks.app-scope',
		'com.apple.security.files.user-selected.read-write'
	]);
	expect(granted).not.toContain('com.apple.security.files.user-selected.read-only');

	const lane = readFileSync(join(shellRoot, '..', 'scripts', 'release-app-store.sh'), 'utf8').split('\n');
	const at = lane.findIndex((line) => line.startsWith('STORE_FILE_KEYS='));
	expect(at, 'the lane names the store file keys').toBeGreaterThan(-1);
	const check = lane.slice(at, at + 4).join('\n');
	expect(check).toContain('|| fail ');
	const scratch = mkdtempSync(join(tmpdir(), 'store-file-keys-'));
	try {
		const run = (entitlements: string) => {
			writeFileSync(join(scratch, 'Entitlements.plist'), entitlements);
			const script = [
				'set -euo pipefail',
				`codesign() { cat "${join(scratch, 'Entitlements.plist')}"; }`,
				'fail() { echo "$1" >&2; exit 1; }',
				'APP=/nowhere',
				check
			].join('\n');
			return spawnSync('bash', ['-c', script], { encoding: 'utf8' }).status;
		};
		expect(run(plist)).toBe(0);
		const readOnly = plist.replace(
			'<key>com.apple.security.files.user-selected.read-write</key>',
			'<key>com.apple.security.files.user-selected.read-only</key>'
		);
		expect(run(readOnly)).toBe(1);
		const third = plist.replace(
			'<key>com.apple.security.files.bookmarks.app-scope</key>',
			'<key>com.apple.security.files.bookmarks.app-scope</key>\n\t<true/>\n\t<key>com.apple.security.files.downloads.read-write</key>'
		);
		expect(run(third)).toBe(1);
		expect(run(plist.replace(/<key>com\.apple\.security\.files\.bookmarks\.app-scope<\/key>\s*<true\/>/, ''))).toBe(1);
	} finally {
		rmSync(scratch, { recursive: true, force: true });
	}
});

test('both bundles open a Markdown file as a viewer that never asks to be the default', () => {
	for (const lane of ['tauri.macos.conf.json', 'tauri.appstore.conf.json']) {
		const conf = JSON.parse(readFileSync(join(shellRoot, 'src-tauri', lane), 'utf8')) as {
			bundle: { fileAssociations?: unknown };
		};
		expect(conf.bundle.fileAssociations, lane).toEqual([
			{ ext: ['md'], role: 'Viewer', rank: 'Alternate', contentTypes: ['net.daringfireball.markdown'] }
		]);
	}
	const lib = readFileSync(join(shellRoot, 'src-tauri', 'src', 'deep_link.rs'), 'utf8');
	expect(lib).toContain('if link.scheme() == "file" {');
	expect(lib).toContain('crate::mirror::opened(app, link)');
});

const HARDENED = 'com.apple.security.hardened-process';
const KEYS = {
	[HARDENED]: true,
	[`${HARDENED}.enhanced-security-version-string`]: '2',
	[`${HARDENED}.platform-restrictions-string`]: '2',
	[`${HARDENED}.dyld-ro`]: true
};
const PLACES: Record<string, string> = {
	'brain-shell': 'Contents/MacOS/brain-shell',
	'brain-server': 'Contents/MacOS/brain-server',
	'brain-afm': 'Contents/Helpers/brain-afm.app/Contents/MacOS/brain-afm',
	'shell-vision': 'Contents/MacOS/shell-vision',
	'shell-talk': 'Contents/MacOS/shell-talk'
};
const PROVENANCE = 'Contents/Resources/binaries/SIDECAR_PROVENANCE.json';
const EVIDENCE = join(shellRoot, '..', 'docs', 'MACOS_27_ENHANCED_SECURITY_EVIDENCE.md');
const HEAD =
	'| Program | Time without | Time with | Ratio | Memory without | Memory with | Ratio | Date | Commit | Verdict |\n|---|---|---|---|---|---|---|---|---|---|\n';
const scratches: string[] = [];
afterAll(() => {
	for (const folder of scratches) rmSync(folder, { recursive: true, force: true });
});

const toolsOf = (programs: Record<string, string>): string => {
	const folder = mkdtempSync(join(tmpdir(), 'enhanced-security-tools-'));
	scratches.push(folder);
	for (const [name, text] of Object.entries(programs)) writeFileSync(join(folder, name), text, { mode: 0o755 });
	return folder;
};
const SIGNING = toolsOf({
	codesign: `#!/bin/bash
for last; do :; done
on="$last"
[ -d "$last" ] && case "$last" in *brain-afm.app) on="$last/Contents/MacOS/brain-afm" ;; *) on="$last/Contents/MacOS/brain-shell" ;; esac
[ "$1" = -d ] && { [ -f "$on.ents" ] || exit 1; printf '%s\\n' "$(<"$on.ents")"; exit; }
while [ "$1" != --entitlements ]; do shift; done
printf '%s\\n' "$(<"$2")" > "$on.ents"
printf '%s\\n' "\${last#"$SCRATCH/"}" >> "$SCRATCH/signed.log"
`
});
const HOSTED = toolsOf({
	cc: '#!/bin/bash\nwhile [ $# -gt 0 ]; do [ "$1" = -o ] && : > "$2"; shift; done\n',
	codesign: '#!/bin/bash\nexit 0\n',
	scp: '#!/bin/bash\nexit 0\n',
	ssh: `#!/bin/bash
asked="$*"
case "$asked" in
  *mktemp*) echo /tmp/sm-es.abc; exit ;;
  *"rm -rf"*) echo "$asked" >> "$SCRATCH/removed"; exit ;;
  *DiagnosticReports*) echo '{"app_name":"x"}'
    echo '{"faultingThread":0,"threads":[{"frames":[{"imageIndex":0,"symbol":"guard_object_check","imageOffset":9}]}],"usedImages":[{"name":"libsystem_malloc.dylib"}]}'
    exit ;;
esac
printf '%s\\n' "$(</dev/stdin)" > "$SCRATCH/task-\${asked##*/}"
side=baseline; case "$asked" in */variant/*) side=variant ;; esac
mapfile() { lines=(); while IFS= read -r line; do lines+=("$line"); done < "$1"; }
mapfile "$SCRATCH/$side"
printf '%s\\n' "\${lines[@]:1}" "\${lines[0]}" | { rest=(); while IFS= read -r line; do [ -n "$line" ] && rest+=("$line"); done; printf '%s\\n' "\${rest[@]}" > "$SCRATCH/$side"; }
[ "\${lines[0]}" = died ] && exit 1
set -- \${lines[0]}
printf '        %s real         0.10 user         0.05 sys\\n            %s  peak memory footprint\\n' "$1" "$2"
`
});

const plistOf = (keys: Record<string, unknown>): string =>
	`<?xml version="1.0" encoding="UTF-8"?>\n<plist version="1.0"><dict>${Object.entries(keys)
		.map(([key, value]) => {
			const written = value === true ? '<true/>' : typeof value === 'number' ? `<integer>${value}</integer>` : `<string>${String(value)}</string>`;
			return `<key>${key}</key>${written}`;
		})
		.join('')}</dict></plist>\n`;

function rowOf(program: string, cells: { time?: [string, string]; memory?: [string, string]; verdict: string }): string {
	const [t1, t2] = cells.time ?? ['-', '-'];
	const [m1, m2] = cells.memory ?? ['-', '-'];
	return `| ${program} | ${t1} | ${t2} | - | ${m1} | ${m2} | - | 2026-12-24 | abc1234 | ${cells.verdict} |\n`;
}
const KEPT = { time: ['10.00', '10.40'] as [string, string], memory: ['100.0', '110.0'] as [string, string], verdict: 'keeps' };
const REFUSED = { time: ['10.00', '11.50'] as [string, string], memory: ['100.0', '110.0'] as [string, string], verdict: 'left out: time 1.150, memory 1.100' };

function hardened(carried: Record<string, Record<string, unknown>>, rows = '', extra: string[] = []) {
	const root = mkdtempSync(join(tmpdir(), 'enhanced-security-'));
	scratches.push(root);
	const app = join(root, 'StewardMem.app');
	const put = (path: string, text: string, mode = 0o644): string => {
		mkdirSync(dirname(path), { recursive: true });
		writeFileSync(path, text);
		chmodSync(path, mode);
		return path;
	};
	for (const place of [...Object.values(PLACES), ...extra]) {
		put(join(app, place), 'program', 0o755);
		put(join(app, `${place}.ents`), plistOf({ 'com.apple.security.app-sandbox': true }));
	}
	for (const [place, keys] of Object.entries(carried)) {
		put(join(app, `${PLACES[place] ?? place}.ents`), plistOf({ 'com.apple.security.app-sandbox': true, ...keys }));
	}
	put(join(app, PROVENANCE), JSON.stringify({ kernel_commit: 'abc1234def5678900000' }));
	const evidence = put(join(root, 'evidence.md'), `# Evidence\n\n${HEAD}${rows}\nAfter.\n`);
	const signed = join(root, 'signed.log');
	const run = (args: string[], tools = SIGNING) =>
		spawnSync('bash', [join(shellRoot, '..', 'scripts', 'enhanced-security.sh'), ...args], {
			encoding: 'utf8',
			env: { ...process.env, SCRATCH: root, PATH: `${tools}${delimiter}${process.env['PATH'] ?? ''}` }
		});
	return {
		app,
		root,
		put,
		run,
		evidence,
		signed: () => (existsSync(signed) ? readFileSync(signed, 'utf8').trim().split('\n') : []),
		carries: (program: string) => readFileSync(join(app, `${PLACES[program] ?? program}.ents`), 'utf8'),
		check: () => run(['entitlements', '--app', app, '--evidence', evidence])
	};
}

test('the_enhanced_security_keys_match_the_verdict', () => {
	const none = hardened({});
	expect(none.check().status, none.check().stderr).toBe(0);

	const kept = hardened({ 'brain-server': KEYS }, rowOf('brain-server', KEPT));
	const said = kept.check();
	expect(said.status, said.stderr).toBe(0);
	expect(said.stdout).toContain('brain-server: ');
	for (const key of Object.keys(KEYS)) expect(said.stdout).toContain(key);
	expect(said.stdout).toContain('brain-afm: none of the keys');

	const wrong: [string, ReturnType<typeof hardened>][] = [
		['no row', hardened({ 'brain-server': KEYS })],
		["another program's row", hardened({ 'shell-talk': KEYS }, rowOf('brain-server', KEPT))],
		['refused keys', hardened({ 'brain-server': KEYS }, rowOf('brain-server', REFUSED))],
		['a verdict without a number', hardened({ 'brain-server': KEYS }, rowOf('brain-server', { verdict: 'keeps' }))],
		[
			'a verdict its numbers do not give',
			hardened({ 'brain-server': KEYS }, rowOf('brain-server', { ...REFUSED, verdict: 'keeps' }))
		],
		['one key of four', hardened({ 'brain-server': { [HARDENED]: true } }, rowOf('brain-server', KEPT))],
		[
			'the spelling Xcode calls superseded',
			hardened(
				{ 'brain-server': { ...KEYS, [`${HARDENED}.enhanced-security-version`]: 2 } },
				rowOf('brain-server', KEPT)
			)
		],
		[
			'the key that turns guard objects off',
			hardened({ 'brain-server': { ...KEYS, [`${HARDENED}.no-guard-objects`]: true } }, rowOf('brain-server', KEPT))
		],
		['a kept verdict the build ignored', hardened({}, rowOf('brain-server', KEPT))]
	];
	for (const [why, bundle] of wrong) {
		const { status, stderr } = bundle.check();
		expect(status, why).toBe(1);
		expect(stderr, why).toContain('enhanced_security_unmeasured');
	}
	const jobs = 'Contents/PlugIns/StewardMemJobs.appex/Contents/MacOS/StewardMemJobs';
	const extension = hardened({ [jobs]: KEYS }, '', [jobs]).check();
	expect(extension.status).toBe(1);
	expect(extension.stderr).toContain('enhanced_security_unmeasured: StewardMemJobs');
}, 30_000);

test('the_verdict_comes_from_the_numbers', () => {
	const cases: [Parameters<typeof rowOf>[1], string][] = [
		[{ time: ['10.00', '11.00'], memory: ['100.0', '125.0'], verdict: '-' }, 'keeps'],
		[{ time: ['10.00', '9.00'], memory: ['100.0', '90.0'], verdict: '-' }, 'keeps'],
		[{ time: ['10.00', '11.01'], memory: ['100.0', '100.0'], verdict: 'keeps' }, 'left out: time 1.101, memory 1.000'],
		[{ time: ['10.00', '10.00'], memory: ['100.0', '125.1'], verdict: 'keeps' }, 'left out: time 1.000, memory 1.251'],
		[{ time: ['10.00', 'died: free (libsystem)'], memory: ['100.0', '-'], verdict: 'keeps' }, 'left out: died: free (libsystem)'],
		[{ verdict: 'keeps' }, 'not measured'],
		[{ time: ['0', '1.00'], memory: ['100.0', '100.0'], verdict: 'keeps' }, 'not measured']
	];
	for (const [cells, verdict] of cases) {
		const bundle = hardened({}, rowOf('brain-server', cells) + rowOf('shell-talk', KEPT));
		const ran = bundle.run(['verdict', '--evidence', bundle.evidence]);
		expect(ran.status, ran.stderr).toBe(0);
		const text = readFileSync(bundle.evidence, 'utf8');
		expect(text).toContain(rowOf('brain-server', { ...cells, verdict }));
		expect(text).toContain(rowOf('shell-talk', KEPT));
		expect(text.startsWith('# Evidence\n')).toBe(true);
		expect(text.endsWith('\nAfter.\n')).toBe(true);
	}
});

test('a_normal_build_is_signed_as_before_and_a_measuring_build_is_never_packaged', () => {
	const today = hardened({}, readFileSync(EVIDENCE, 'utf8').split('\n').filter((line) => /^\| [a-z]+-[a-z]+ \|/.test(line)).join('\n') + '\n');
	const apply = (bundle: ReturnType<typeof hardened>, ...more: string[]) =>
		bundle.run(['apply', '--app', bundle.app, '--sign', 'Test Identity', '--evidence', bundle.evidence, ...more]);
	expect(apply(today).status).toBe(0);
	expect(today.signed()).toEqual([]);

	const one = hardened({}, rowOf('shell-vision', KEPT) + rowOf('brain-server', REFUSED));
	expect(apply(one).status).toBe(0);
	expect(one.signed()).toEqual(['StewardMem.app/Contents/MacOS/shell-vision', 'StewardMem.app']);
	expect(one.carries('brain-server')).not.toContain(HARDENED);
	expect(one.carries('brain-shell')).not.toContain(HARDENED);
	expect(one.check().status).toBe(0);

	const all = hardened({});
	expect(apply(all, '--measuring').status).toBe(0);
	expect(all.signed()).toEqual([
		'StewardMem.app/Contents/MacOS/brain-server',
		'StewardMem.app/Contents/Helpers/brain-afm.app',
		'StewardMem.app/Contents/MacOS/shell-vision',
		'StewardMem.app/Contents/MacOS/shell-talk',
		'StewardMem.app'
	]);
	for (const program of Object.keys(PLACES)) {
		for (const key of Object.keys(KEYS)) expect(all.carries(program), program).toContain(`<key>${key}</key>`);
		expect(all.carries(program), program).toContain('com.apple.security.app-sandbox');
		expect(all.carries(program), program).not.toContain('no-guard-objects');
	}
	expect(all.check().status).toBe(1);

	const lane = readFileSync(join(shellRoot, '..', 'scripts', 'release-app-store.sh'), 'utf8');
	const at = (text: string): number => {
		expect(lane.split(text), text).toHaveLength(2);
		return lane.indexOf(text);
	};
	expect(lane).toContain('--enhanced-security) ENHANCED_SECURITY=1; shift ;;');
	const applied = at('\nscripts/enhanced-security.sh apply --app "$APP" --sign "$IDENTITY_NAME" ${MEASURING[@]+"${MEASURING[@]}"} \\\n  --evidence docs/MACOS_27_ENHANCED_SECURITY_EVIDENCE.md \\\n  || fail ');
	const checked = at('\nscripts/enhanced-security.sh entitlements --app "$APP" --evidence docs/MACOS_27_ENHANCED_SECURITY_EVIDENCE.md \\\n  || fail ');
	const stopped = at('\nif [[ "$ENHANCED_SECURITY" == "1" ]]; then\n');
	expect(applied).toBeGreaterThan(lane.lastIndexOf('\ncodesign --force'));
	expect(applied).toBeLessThan(lane.indexOf('\nnode shell/scripts/privacy-manifest.mjs scan'));
	expect(stopped).toBeGreaterThan(applied);
	expect(lane.slice(stopped, checked)).toMatch(/\n {2}exit 0\nfi$/);
	expect(checked).toBeLessThan(lane.indexOf('\nproductbuild --component'));
});

test('the_evidence_rows_name_all_five_binaries', () => {
	const text = readFileSync(EVIDENCE, 'utf8');
	const rows = text.split('\n').filter((line) => /^\| [a-z]+-[a-z]+ \|/.test(line));
	const store = JSON.parse(readFileSync(join(shellRoot, 'src-tauri', 'tauri.appstore.conf.json'), 'utf8')) as {
		bundle: { externalBin: string[] };
	};
	const shipped = ['brain-shell', ...store.bundle.externalBin.map((bin) => bin.replace(/^.*\//, ''))];
	expect(rows.map((row) => row.split(' | ')[0]?.replace('| ', ''))).toEqual(shipped);
	expect(Object.keys(PLACES).sort()).toEqual([...shipped].sort());
	expect(text).toContain(HEAD);
	for (const file of ['Entitlements', 'Entitlements-sidecar', 'Entitlements-afm-helper', 'Entitlements-extension']) {
		expect(readFileSync(join(shellRoot, 'src-tauri', `${file}.plist`), 'utf8')).not.toContain(`<key>${HARDENED}`);
	}
	const measured = rows.filter((row) => !row.endsWith('| not measured |'));
	if (measured.length === 0) expect(text).toContain('No program has been measured yet.');
	for (const program of shipped) expect(text).toContain(`- \`${program}\`: `);
	const again = hardened({}, `${rows.join('\n')}\n`);
	expect(again.run(['verdict', '--evidence', again.evidence]).status).toBe(0);
	expect(readFileSync(again.evidence, 'utf8')).toContain(rows.join('\n'));
});

test('a_measurement_writes_what_the_host_answered', () => {
	const measure = (answers: { baseline: string[]; variant: string[] }, ...only: string[]) => {
		const bundle = hardened({}, Object.keys(PLACES).map((program) => rowOf(program, { verdict: 'not measured' })).join(''));
		const { root, put } = bundle;
		for (const side of ['baseline', 'variant'] as const) put(join(root, side), `${answers[side].join('\n')}\n`);
		const ran = bundle.run(['measure', '--baseline', bundle.app, '--variant', bundle.app, '--host', 'person@192.0.2.7', '--out', bundle.evidence, ...only], HOSTED);
		return { ...ran, root, text: readFileSync(bundle.evidence, 'utf8'), removed: existsSync(join(root, 'removed')) };
	};
	const good = measure({ baseline: ['10.00 104857600'], variant: ['10.50 110100480'] });
	expect(good.status, good.stderr).toBe(0);
	for (const program of Object.keys(PLACES)) {
		expect(good.text).toMatch(
			new RegExp(`\\| ${program} \\| 10\\.00 \\| 10\\.50 \\| 1\\.050 \\| 100\\.0 \\| 105\\.0 \\| 1\\.050 \\| \\d{4}-\\d\\d-\\d\\d \\| abc1234d \\| not judged \\|`)
		);
	}
	expect(good.removed).toBe(true);
	for (const program of Object.keys(PLACES)) {
		const task = join(good.root, `task-${program}`);
		expect(spawnSync('bash', ['-n', task], { encoding: 'utf8' }).stderr, program).toBe('');
		expect(readFileSync(task, 'utf8'), program).not.toMatch(/capabilities|8765\b(?<!18765|28765|38765)/);
	}

	const dies = measure({ baseline: ['10.00 104857600'], variant: ['died'] }, '--program', 'brain-server');
	expect(dies.status, dies.stderr).toBe(0);
	expect(dies.text).toContain(rowOf('shell-talk', { verdict: 'not measured' }));
	expect(dies.text).toContain('| brain-server | 10.00 | died: guard_object_check (libsystem_malloc.dylib) | - | 100.0 | - | - |');

	const late = measure({ baseline: ['10.00 104857600', '10.00 104857600', '10.00 104857600', '10.00 104857600', 'died'], variant: ['10.00 104857600'] }, '--program', 'brain-shell');
	expect(late.status).toBe(1);
	expect(late.stderr).toContain('enhanced_security_baseline_died: brain-shell');
	const unsteady = measure({ baseline: ['10.00 104857600', '10.60 104857600'], variant: ['10.00 104857600'] }, '--program', 'brain-shell');
	expect(unsteady.status).toBe(1);
	expect(unsteady.stderr).toContain('enhanced_security_unsteady: brain-shell');
	const broken = measure({ baseline: ['died'], variant: ['10.00 104857600'] }, '--program', 'brain-shell');
	expect(broken.status).toBe(1);
	expect(broken.stderr).toContain('enhanced_security_baseline_died: brain-shell');
	for (const refused of [unsteady, broken, late]) {
		expect(refused.text).not.toContain('10.00');
		expect(refused.removed).toBe(true);
	}
	const bundle = hardened({});
	const later = hardened({});
	later.put(join(later.app, PROVENANCE), JSON.stringify({ kernel_commit: 'fff1234def5678900000' }));
	const mixed = bundle.run(['measure', '--baseline', bundle.app, '--variant', later.app, '--host', 'person@192.0.2.7', '--out', bundle.evidence]);
	expect(mixed.status).toBe(1);
	expect(mixed.stderr).toContain('enhanced_security_argument_invalid: the two apps are of two commits');
	for (const host of ['person@host; touch x', '-oProxyCommand=x@y', 'nohost']) {
		const ran = bundle.run(['measure', '--baseline', bundle.app, '--variant', bundle.app, '--host', host, '--out', bundle.evidence]);
		expect(ran.status, host).toBe(1);
		expect(ran.stderr, host).toContain('enhanced_security_argument_invalid');
	}
	const unknown = bundle.run(['measure', '--program', 'gjc']);
	expect(unknown.stderr).toContain('enhanced_security_argument_invalid: no program gjc');
}, 30_000);

type Json = { [key: string]: unknown };
const isJson = (value: unknown): value is Json => typeof value === 'object' && value !== null && !Array.isArray(value);
function merged(base: Json, patch: Json): Json {
	const out: Json = { ...base };
	for (const [key, value] of Object.entries(patch)) {
		const held = out[key];
		if (value === null) delete out[key];
		else out[key] = isJson(value) ? merged(isJson(held) ? held : {}, value) : value;
	}
	return out;
}
const native = (path: string): string => readFileSync(join(shellRoot, 'src-tauri', path), 'utf8');
const storeConfig = (): Json =>
	merged(JSON.parse(native('tauri.conf.json')) as Json, JSON.parse(native('tauri.appstore.conf.json')) as Json);

test('the_store_csp_names_only_the_owned_ports', () => {
	const store = storeConfig() as { app: { security: { csp: Record<string, string> } }; build: { beforeBuildCommand: string } };
	const { 'connect-src': connect, ...others } = store.app.security.csp;
	const ports = /SHELL_KERNEL_PORTS=([\d,]+) /.exec(store.build.beforeBuildCommand)?.[1]?.split(',') ?? [];
	expect(ports).toHaveLength(3);
	expect(connect?.split(' ')).toEqual(["'self'", 'ipc:', 'http://ipc.localhost', ...ports.map((port) => `http://127.0.0.1:${port}`)]);
	for (const [name, sources] of Object.entries(others)) expect(sources, name).toMatch(/^('self'|'none')( data:)?$/);
});

test('the_store_edition_names_no_remote_host', () => {
	const { $schema: _schema, ...store } = storeConfig();
	expect(store).not.toHaveProperty('plugins');
	expect(Object.keys((JSON.parse(native('tauri.conf.json')) as { plugins: Json }).plugins)).toEqual(['updater']);
	const named = JSON.stringify(store).match(/https?:\/\/[^/\s"':]+/g) ?? [];
	expect(new Set(named)).toEqual(new Set(['http://localhost', 'http://ipc.localhost', 'http://127.0.0.1']));
	expect(native('src/lib.rs')).toMatch(/\n#\[cfg\(not\(feature = "mas"\)\)\]\npub mod rerank;\n/);
	expect(native('src/lib.rs').match(/\bmod rerank;/g)).toHaveLength(1);
});

test('the_chain_check_names_the_missing_certificate', () => {
	const root = mkdtempSync(join(tmpdir(), 'tls-chain-'));
	scratches.push(root);
	const openssl = (...args: string[]) => {
		const ran = spawnSync('openssl', args, { cwd: root, encoding: 'utf8' });
		expect(ran.status, `${args.join(' ')}\n${ran.stderr}`).toBe(0);
	};
	const issue = (name: string, by: string | null, extensions: string, days = '30') => {
		writeFileSync(join(root, `${name}.ext`), extensions);
		openssl('req', '-new', '-newkey', 'rsa:2048', '-nodes', '-keyout', `${name}.key`, '-out', `${name}.csr`, '-subj', `/CN=${name}`);
		const signer = by ? ['-CA', `${by}.pem`, '-CAkey', `${by}.key`, '-CAcreateserial'] : ['-signkey', `${name}.key`];
		openssl('x509', '-req', '-in', `${name}.csr`, ...signer, '-days', days, '-extfile', `${name}.ext`, '-out', `${name}.pem`);
		return readFileSync(join(root, `${name}.pem`), 'utf8');
	};
	const authority = 'basicConstraints=critical,CA:TRUE\nkeyUsage=critical,keyCertSign\n';
	const leafOf = 'basicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\nsubjectAltName=DNS:host.example\n';
	const top = issue('Test Root', null, authority);
	const upper = issue('Upper Authority', 'Test Root', authority);
	const lower = issue('Lower Authority', 'Upper Authority', authority);
	const leaf = issue('host.example', 'Lower Authority', leafOf);
	const stranger = issue('Another Root', null, authority);
	const check = (host: string, sent: string[], roots = 'Test Root.pem') => {
		writeFileSync(join(root, 'sent.txt'), `CONNECTED(00000003)\n---\nCertificate chain\n${sent.join(' 1 s:x\n')}---\nServer certificate\n`);
		return spawnSync(
			'bash',
			[join(shellRoot, '..', 'scripts', 'tls-chain-check.sh'), host, '--from', join(root, 'sent.txt'), '--roots', join(root, roots)],
			{ encoding: 'utf8' }
		);
	};
	const whole = check('host.example', [leaf, lower, upper]);
	expect(whole.status, whole.stderr).toBe(0);
	expect(check('host.example', [leaf, upper, lower]).status).toBe(0);
	expect(check('host.example', [leaf, lower, upper, top]).status).toBe(0);
	const halves: [string[], string][] = [
		[[leaf], 'CN=Lower Authority'],
		[[leaf, lower], 'CN=Upper Authority'],
		[[leaf, upper], 'CN=Lower Authority'],
		[[leaf, stranger], 'CN=Lower Authority']
	];
	for (const [sent, missing] of halves) {
		const half = check('host.example', sent);
		expect(half.status, missing).toBe(1);
		expect(half.stderr.trim()).toBe(`tls_chain_incomplete: host.example did not send ${missing}`);
	}
	expect(check('host.example', []).stderr).toContain('tls_chain_incomplete: host.example sent no certificate');
	expect(check('host.example; id', [leaf, lower, upper]).status).toBe(2);

	const hosts = spawnSync('bash', [join(shellRoot, '..', 'scripts', 'tls-chain-check.sh'), 'hosts'], { encoding: 'utf8' });
	expect(hosts.stdout.trim().split('\n')).toEqual(['github.com', 'huggingface.co']);
	const lane = readFileSync(join(shellRoot, '..', 'scripts', 'release-app-sign.sh'), 'utf8');
	const asked = lane.indexOf('tls-chain-check.sh" "$host" --from ');
	expect(asked).toBeGreaterThan(lane.indexOf('tls-chain-check.sh" hosts)'));
	expect(lane.slice(asked)).toMatch(/^[^\n]*\\\n\t+\|\| die /);
	expect(asked).toBeLessThan(lane.indexOf('\ngh release upload'));
}, 30_000);

test('the_store_lane_reads_the_plist_its_overlays_built', () => {
	const lane = readFileSync(join(shellRoot, '..', 'scripts', 'release-app-store.sh'), 'utf8');
	const at = lane.indexOf("for wanted in 'NSMicrophoneUsageDescription ");
	expect(at).toBeGreaterThan(lane.indexOf('LSRequiresNativeExecution raw'));
	expect(at).toBeLessThan(lane.indexOf('\nproductbuild --component'));
	const check = lane.slice(at, lane.indexOf('\ndone', at) + 5);
	const root = mkdtempSync(join(tmpdir(), 'store-plist-'));
	scratches.push(root);
	mkdirSync(join(root, 'Contents'));
	const run = (plist: string) => {
		writeFileSync(join(root, 'Contents', 'Info.plist'), `<?xml version="1.0" encoding="UTF-8"?>\n<plist version="1.0"><dict>${plist}</dict></plist>\n`);
		const script = `set -euo pipefail
fail() { echo "$1" >&2; exit 1; }
plutil() { python3 -I -c 'import plistlib, sys; plistlib.dump(plistlib.load(open(sys.argv[2], "rb"))[sys.argv[1]], sys.stdout.buffer)' "$2" "$6"; }
APP="${root}"
${check}`;
		return spawnSync('bash', ['-c', script], { encoding: 'utf8' });
	};
	const mic = '<key>NSMicrophoneUsageDescription</key><string>So you can talk to it.</string>';
	const links = '<key>CFBundleURLTypes</key><array><dict><key>CFBundleURLSchemes</key><array><string>stewardmem</string></array></dict></array>';
	const files = '<key>CFBundleDocumentTypes</key><array><dict><key>CFBundleTypeExtensions</key><array><string>md</string></array></dict></array>';
	const all = run(mic + links + files);
	expect(all.status, all.stderr).toBe(0);
	const wrong: [string, string][] = [
		[links + files, 'NSMicrophoneUsageDescription'],
		[mic.replace('So you can talk to it.', '') + links + files, 'NSMicrophoneUsageDescription'],
		[mic + files, 'CFBundleURLTypes'],
		[mic + links.replace('stewardmem', 'other') + files, 'CFBundleURLTypes'],
		[mic + links, 'CFBundleDocumentTypes'],
		[mic + links + files.replace('md', 'txt'), 'CFBundleDocumentTypes']
	];
	for (const [plist, key] of wrong) {
		const ran = run(plist);
		expect(ran.status, key).toBe(1);
		expect(ran.stderr).toContain(`info_plist_key_missing: ${key}`);
	}
});
