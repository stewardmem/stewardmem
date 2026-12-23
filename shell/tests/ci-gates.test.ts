import { spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { expect, test } from 'vitest';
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
