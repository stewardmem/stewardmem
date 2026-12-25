import { execFileSync, spawnSync } from 'node:child_process';
import {
	chmodSync,
	cpSync,
	existsSync,
	mkdirSync,
	mkdtempSync,
	readdirSync,
	readFileSync,
	rmSync,
	writeFileSync
} from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterAll, describe, expect, test, vi } from 'vitest';
import { kernelRoot, shellRoot } from './fixtures';
import { JOBS, editionOf, place, wrap, wrapJobs } from '../scripts/extension.mjs';
import {
	kitTarget,
	mustBeWeak,
	placeAnswers,
	processorArgs,
	siriFailures,
	stage,
	verifyFailures
} from '../scripts/native.mjs';

vi.setConfig({ testTimeout: 60_000 });

const root = mkdtempSync(join(tmpdir(), 'native-stage-'));
afterAll(() => rmSync(root, { recursive: true, force: true }));
const fresh = (name: string): string => mkdtempSync(join(root, `${name}-`));

const refusal = (act: () => unknown): string => {
	try {
		act();
	} catch (error) {
		return (error as { code?: string }).code ?? String(error);
	}
	return 'accepted';
};

const mac =
	process.platform === 'darwin' &&
	spawnSync('xcrun', ['--find', 'appintentsmetadataprocessor']).status === 0;
const sdk = mac ? execFileSync('xcrun', ['--show-sdk-version'], { encoding: 'utf8' }).trim() : '';

describe('the twin', () => {
	test('the SDK decides it, and an unreadable SDK decides nothing', () => {
		for (const real of ['27.3', '27.10', '28.0', '27.3.1']) expect(kitTarget(real)).toBe('real');
		for (const stub of ['27.2', '26.5', '15.0']) expect(kitTarget(stub)).toBe('stub');
		for (const bad of ['', 'macosx', '27']) {
			expect(refusal(() => kitTarget(bad))).toBe('native_sdk_unreadable');
		}
	});
});

test('a framework younger than the oldest Mac we support is never required', () => {
	expect(refusal(() => mustBeWeak(['ActivityKit.framework (weak)', 'Foundation.framework']))).toBe('accepted');
	for (const name of ['ActivityKit', 'GeoToolbox', '_GeoToolbox_AppIntents']) {
		expect(refusal(() => mustBeWeak([`${name}.framework (weak)`])), name).toBe('accepted');
		expect(refusal(() => mustBeWeak([`${name}.framework`])), name).toBe('native_framework_not_weak');
	}
});

describe('the processor', () => {
	test('is handed absolute paths only', () => {
		const paths = {
			toolchain: '/t',
			sdk: '/s',
			output: '/o',
			binary: '/b',
			sourceList: '/l',
			constList: '/c'
		};
		expect(processorArgs(paths, '27C47')).toContain('--compile-time-extraction');
		for (const key of Object.keys(paths)) {
			const bent = { ...paths, [key]: `build/${key}` };
			expect(refusal(() => processorArgs(bent, '27C47')), key).toBe('native_path_not_absolute');
		}
	});

	test.runIf(mac)('writes nothing for a kit that declares nothing, and the stage says so', () => {
		const from = join(fresh('bare'), 'Sources');
		cpSync(join(kernelRoot, 'shell-macos', 'Sources', 'ShellNativeKit27Stub'), join(from, 'ShellNativeKit27Stub'), { recursive: true });
		mkdirSync(join(from, 'ShellNativeKit'));
		writeFileSync(join(from, 'ShellNativeKit', 'native.swift'), 'public let nothing = 1\n');
		const out = fresh('bare-out');
		expect(refusal(() => stage({ sources: from, binaries: out, sdkVersion: '27.2' }))).toBe(
			'native_metadata_missing'
		);
		expect(existsSync(join(out, 'NATIVE_PROVENANCE.json'))).toBe(false);
	});

	test.runIf(mac)('the compiler takes the bare list of names and not the toolchain file', () => {
		const toolchain = join(
			execFileSync('xcode-select', ['-p'], { encoding: 'utf8' }).trim(),
			'Toolchains/XcodeDefault.xctoolchain'
		);
		const own = join(toolchain, 'usr/share/swift/SwiftConstantValues/AppIntents.json');
		const sdkPath = execFileSync('xcrun', ['--show-sdk-path'], { encoding: 'utf8' }).trim();
		const dir = fresh('names');
		const source = join(dir, 'a.swift');
		writeFileSync(source, 'public let nothing = 1\n');
		const bare = join(dir, 'names.json');
		writeFileSync(bare, JSON.stringify(JSON.parse(readFileSync(own, 'utf8')).constValueProtocols));
		const compiled = (list: string) =>
			spawnSync(join(toolchain, 'usr/bin/swiftc'), [
				'-sdk', sdkPath, '-c', '-emit-const-values', '-const-gather-protocols-list', list,
				source, '-o', join(dir, 'a.o')
			], { encoding: 'utf8', cwd: dir });
		expect(compiled(bare).stderr).toBe('');
		expect(compiled(own).stderr).toContain('malformed');
	});
});

describe('what was staged', () => {
	const out = fresh('staged');
	const record = () => JSON.parse(readFileSync(join(out, 'NATIVE_PROVENANCE.json'), 'utf8'));
	const rewrite = (change: object) =>
		writeFileSync(join(out, 'NATIVE_PROVENANCE.json'), JSON.stringify({ ...record(), ...change }));

	test.runIf(mac)('an older SDK stages the stub, and the record says which', () => {
		stage({ binaries: out, sdkVersion: '27.2' });
		expect(record()).toMatchObject({ target: 'stub', sdk: '27.2' });
		expect(record().libraries.join('\n')).not.toContain('ActivityKit');
		expect(existsSync(join(out, 'native/out/Metadata.appintents/extract.actionsdata'))).toBe(true);
		expect(readdirSync(join(out, 'native')).sort()).toEqual(['libShellNativeKit.a', 'out']);
		expect(readdirSync(join(out, 'native/out')).sort()).toEqual([
			'Metadata.appintents',
			...['de', 'en', 'es', 'fr', 'nl'].map((locale) => `${locale}.lproj`)
		]);
		expect(Object.keys(record().artifacts)).toContain('out/nl.lproj/AppShortcuts.strings');
		const told = JSON.parse(
			readFileSync(join(out, 'native/out/Metadata.appintents/extract.actionsdata'), 'utf8')
		) as {
			actions: Record<string, { authenticationPolicy: number; isAuthPolExplicit: boolean }>;
			autoShortcuts: { actionIdentifier: string; phraseTemplates: { key: string }[]; shortTitle: { key: string } }[];
		};
		const phrases = told.autoShortcuts.map((one) => [
			one.actionIdentifier,
			one.shortTitle.key,
			...one.phraseTemplates.map(({ key }) => key)
		]);
		expect(phrases).toEqual([
			['FindNoteIntent', 'Find Note', 'Find my note in ${applicationName}'],
			['SaveNoteIntent', 'Save Note', 'Save this to ${applicationName}'],
			['OpenAppIntent', 'Open StewardMem', 'Open ${applicationName}']
		]);
		const unlocked = Object.entries(told.actions)
			.filter(([, action]) => action.authenticationPolicy === 2 && action.isAuthPolExplicit)
			.map(([name]) => name);
		expect(unlocked.sort()).toEqual(['AddJournalRecordIntent', 'FindNoteIntent', 'SaveNoteIntent']);
		expect(verifyFailures({ binaries: out, sdkVersion: '27.2' })).toEqual([]);
	});

	test.runIf(mac)('the app carries the metadata and the phrases where the system looks for them', () => {
		const app = join(fresh('answers'), 'Shell.app');
		const resources = join(app, 'Contents/Resources');
		mkdirSync(join(resources, 'de.lproj'), { recursive: true });
		writeFileSync(join(resources, 'de.lproj/old.strings'), 'left by an earlier run');
		const names = placeAnswers({ app, binaries: out });
		expect(names).toEqual(readdirSync(join(out, 'native/out')).sort());
		const listed = (dir: string) => readdirSync(dir, { recursive: true }).map(String).sort();
		expect(listed(resources)).toEqual(listed(join(out, 'native/out')));
		expect(refusal(() => placeAnswers({ app, binaries: fresh('none') }))).toBe('native_kit_not_staged');
	});

	test.runIf(mac)('a phrase that does not name the app, or that no shortcut has, is refused', () => {
		const package_ = fresh('phrases');
		cpSync(join(kernelRoot, 'shell-macos/Sources'), join(package_, 'Sources'), { recursive: true });
		const catalog = readFileSync(join(kernelRoot, 'shell-macos/AppShortcuts.xcstrings'), 'utf8');
		for (const [good, bad] of [
			['${applicationName} öffnen', 'Die App öffnen'],
			['"Open ${applicationName}": {', '"Start ${applicationName}": {']
		] as const) {
			expect(catalog).toContain(good);
			writeFileSync(join(package_, 'AppShortcuts.xcstrings'), catalog.replace(good, bad));
			const binaries = fresh('phrases-out');
			const staged = () => stage({ sources: join(package_, 'Sources'), binaries, sdkVersion: '27.2' });
			expect(refusal(staged), bad).toBe('native_phrase_invalid');
			expect(existsSync(join(binaries, 'NATIVE_PROVENANCE.json'))).toBe(false);
		}
	});

	test.runIf(mac)('a record and a kit that disagree are refused', () => {
		const good = record();
		expect(verifyFailures({ binaries: out, sdkVersion: '27.3' }).join()).toContain(
			'native_target_mismatch'
		);
		rewrite({ sdk: '27.3' });
		expect(verifyFailures({ binaries: out, sdkVersion: '27.3' }).join()).toContain(
			'native_target_mismatch'
		);
		rewrite({ ...good, sources: { ...good.sources, 'ShellNativeKit/native.swift': 'old' } });
		expect(verifyFailures({ binaries: out, sdkVersion: '27.2' }).join()).toContain('native_kit_stale');
		rewrite(good);
		writeFileSync(join(out, 'native/libShellNativeKit.a'), 'changed');
		expect(verifyFailures({ binaries: out, sdkVersion: '27.2' }).join()).toContain(
			'native_kit_changed'
		);
		expect(verifyFailures({ binaries: fresh('empty'), sdkVersion: '27.2' }).join()).toContain(
			'native_kit_not_staged'
		);
	});

	test.runIf(mac && kitTarget(sdk || '0.0') === 'real')(
		'the real kit only ever asks for the new frameworks weakly',
		() => {
			const real = fresh('real');
			stage({ binaries: real });
			const { target, libraries } = JSON.parse(
				readFileSync(join(real, 'NATIVE_PROVENANCE.json'), 'utf8')
			);
			expect(target).toBe('real');
			expect(libraries).toContain('ActivityKit.framework (weak)');
			const names = libraries as string[];
			expect(names.filter((name) => /^(\/usr\/local|@|\/opt)/.test(name))).toEqual([]);
		}
	);
});

describe('what Siri reads', () => {
	const clean = JSON.stringify({ summary: { findingCount: 0 }, findings: [], suppressed: [] });
	const said = (stdout: string, status = 0) => () => ({ status, stdout, stderr: '', signal: null, error: undefined });
	const bundle = (name: string) => {
		const app = join(fresh(name), 'Shell.app');
		const metadata = join(app, 'Contents/Resources/Metadata.appintents');
		mkdirSync(metadata, { recursive: true });
		return { app, file: join(metadata, 'extract.actionsdata') };
	};
	const five = ['AddJournalRecordIntent', 'FindNoteIntent', 'OpenAppIntent', 'OpenRecordIntent', 'SaveNoteIntent'];
	const naming = (names: string[], protocols: string[] = []) =>
		JSON.stringify({ actions: Object.fromEntries(names.map((name) => [name, { systemProtocols: protocols }])) });
	const tool = ['com.apple.link.systemProtocol.ToolIntent'];

	test('is every action by name, and the analyzer finished with nothing to say', () => {
		const { app, file } = bundle('names');
		expect(siriFailures(app, said(clean)).join()).toContain('siri_intents_unreadable');
		writeFileSync(file, naming(five));
		expect(siriFailures(app, said(clean))).toEqual([]);
		writeFileSync(file, naming(five.slice(1)));
		expect(siriFailures(app, said(clean))).toEqual(['siri_intent_missing AddJournalRecordIntent']);
		writeFileSync(file, naming(five, tool));
		expect(siriFailures(app, said(clean))).toEqual(['siri_intent_missing SearchInAppIntent']);
		writeFileSync(file, naming([...five, 'SearchInAppIntent'], tool));
		expect(siriFailures(app, said(clean))).toEqual([]);

		const one = { rule: 'SMA202', subject: 'FindNoteIntent.about', message: 'no description' };
		const told = (change: object) => said(JSON.stringify({ ...JSON.parse(clean), ...change }));
		for (const loud of [
			told({ summary: { findingCount: 1 }, findings: [one] }),
			told({ summary: { findingCount: 1 } }),
			told({ findings: [one] }),
			told({ suppressed: [one] }),
			told({ summary: {} }),
			said(clean, 1),
			said('')
		]) {
			expect(siriFailures(app, loud).join()).toContain('siri_findings');
		}
	});

	const analyzer = mac && spawnSync('xcrun', ['--find', 'sirimetadataanalyzer']).status === 0;
	test.runIf(analyzer && kitTarget(sdk || '0.0') === 'real')('a planted finding is refused, and the kit has none', () => {
		const binaries = fresh('siri');
		stage({ binaries });
		const { app, file } = bundle('planted');
		placeAnswers({ app, binaries });
		expect(siriFailures(app)).toEqual([]);
		const told = readFileSync(file, 'utf8');
		const words = 'What the note is about, in a few words.';
		expect(told).toContain(words);
		writeFileSync(file, told.replace(words, ''));
		expect(siriFailures(app).join()).toMatch(/siri_findings: SMA\d+ FindNoteIntent\.about/);
	});
});

describe('an extension', () => {
	const facts = { name: 'Probe', id: 'com.example.app.probe', point: 'com.apple.widgetkit-extension', minimum: '27.3', version: '1.0.0', build: '1' };
	const binary = join(fresh('bin'), 'probe');
	if (mac) cpSync('/usr/bin/true', binary);

	test.runIf(mac)('wraps into the bundle the system reads', () => {
		const made = wrap({ executable: binary, into: fresh('wrap'), ...facts });
		expect(made.endsWith('/Probe.appex')).toBe(true);
		const plist = JSON.parse(
			execFileSync('plutil', ['-convert', 'json', '-o', '-', join(made, 'Contents/Info.plist')], { encoding: 'utf8' })
		);
		expect(plist).toMatchObject({
			CFBundlePackageType: 'XPC!',
			CFBundleExecutable: 'Probe',
			CFBundleDisplayName: 'Probe',
			CFBundleIdentifier: facts.id,
			LSMinimumSystemVersion: '27.3',
			NSExtension: { NSExtensionPointIdentifier: facts.point }
		});
		expect(existsSync(join(made, 'Contents/MacOS/Probe'))).toBe(true);
	});

	test.runIf(mac)('refuses what is not an executable, and a bundle it did not write', () => {
		const text = join(fresh('text'), 'script');
		writeFileSync(text, '#!/bin/sh\n');
		chmodSync(text, 0o755);
		expect(refusal(() => wrap({ executable: text, into: fresh('t'), ...facts }))).toBe('extension_input_not_executable');
		expect(refusal(() => wrap({ executable: '/nothing', into: fresh('t'), ...facts }))).toBe('extension_input_not_executable');
		const held = fresh('held');
		mkdirSync(join(held, 'Probe.appex'));
		writeFileSync(join(held, 'Probe.appex', 'keep'), 'mine');
		expect(refusal(() => wrap({ executable: binary, into: held, ...facts }))).toBe('extension_target_held');
		expect(readFileSync(join(held, 'Probe.appex', 'keep'), 'utf8')).toBe('mine');
		const again = fresh('again');
		wrap({ executable: binary, into: again, ...facts });
		expect(refusal(() => wrap({ executable: binary, into: again, ...facts }))).toBe('accepted');
	});

	test.runIf(mac)('is sealed and sandboxed inside the app, and an unsealed one is refused', () => {
		const app = join(fresh('app'), 'Shell.app');
		mkdirSync(join(app, 'Contents/MacOS'), { recursive: true });
		cpSync('/usr/bin/true', join(app, 'Contents/MacOS/brain-shell'));
		const staged = fresh('staged-ext');
		expect(place({ app, staged, sign: '-' })).toEqual([]);
		expect(existsSync(join(app, 'Contents/PlugIns'))).toBe(false);
		const made = wrap({ executable: binary, into: staged, ...facts });
		execFileSync('xattr', ['-w', 'com.apple.quarantine', '0081;0;Safari;', join(made, 'Contents/MacOS/Probe')]);
		expect(place({ app, staged, sign: '-' })).toEqual(['Probe.appex']);
		const placed = join(app, 'Contents/PlugIns/Probe.appex');
		expect(execFileSync('xattr', ['-lr', placed], { encoding: 'utf8' })).not.toContain('com.apple.quarantine');
		expect(spawnSync('codesign', ['--verify', '--strict', placed]).status).toBe(0);
		const shown = spawnSync('codesign', ['-d', '--entitlements', '-', '--xml', placed], { encoding: 'utf8' });
		expect(shown.stdout).toContain('com.apple.security.app-sandbox');
		const walk = () =>
			spawnSync(process.execPath, [join(shellRoot, 'scripts/sidecar.mjs'), 'verify', app], { encoding: 'utf8' }).stderr;
		expect(walk()).not.toContain('extension_unsigned');
		rmSync(placed, { recursive: true });
		cpSync(join(staged, 'Probe.appex'), placed, { recursive: true });
		expect(walk()).toContain('extension_unsigned Contents/PlugIns/Probe.appex');
	});
});

describe('the status of a running job', () => {
	const read = (path: string) =>
		JSON.parse(execFileSync('plutil', ['-convert', 'json', '-o', '-', path], { encoding: 'utf8' })) as Record<string, unknown>;
	const dir = fresh('jobs-bin');
	const compiled = (name: string, flags: string[]) => {
		writeFileSync(join(dir, 'a.c'), 'int main(void) { return 0; }\n');
		const out = join(dir, name);
		execFileSync('xcrun', ['clang', join(dir, 'a.c'), '-framework', 'Foundation', ...flags, '-o', out]);
		return out;
	};
	const built = { version: '1.0.0', build: '7' };

	test.runIf(mac)('is one extension per edition, and only macOS 27.3 loads it', () => {
		const executable = compiled('starts', ['-Wl,-e,_NSExtensionMain']);
		for (const [channel, id] of [
			['direct', 'com.stewardmem.shell.jobs'],
			['store', 'com.stewardmem.shell.mas.jobs']
		] as const) {
			const made = wrapJobs({ executable, into: fresh('jobs'), channel, ...built });
			expect(made.endsWith('/StewardMemJobs.appex')).toBe(true);
			expect(read(join(made, 'Contents/Info.plist')), channel).toMatchObject({
				CFBundleIdentifier: id,
				CFBundleDisplayName: 'StewardMemJobs',
				CFBundlePackageType: 'XPC!',
				CFBundleVersion: '7',
				LSMinimumSystemVersion: '27.3',
				NSExtension: { NSExtensionPointIdentifier: 'com.apple.widgetkit-extension' },
				NSSupportsLiveActivities: true
			});
		}
		expect(refusal(() => wrapJobs({ executable, into: fresh('jobs'), channel: 'beta', ...built }))).toBe('extension_channel_unknown');
	});

	test.runIf(mac)('takes its edition, version and build from the app it goes into', () => {
		const app = (id: string) => {
			const made = join(fresh('edition'), 'Shell.app');
			mkdirSync(join(made, 'Contents'), { recursive: true });
			const plist = { CFBundleIdentifier: id, CFBundleShortVersionString: '1.2.3', CFBundleVersion: '202612232100' };
			writeFileSync(join(made, 'Contents/Info.plist'), JSON.stringify(plist));
			execFileSync('plutil', ['-convert', 'xml1', join(made, 'Contents/Info.plist')]);
			return made;
		};
		const facts = { version: '1.2.3', build: '202612232100' };
		expect(editionOf(app('com.stewardmem.shell'))).toEqual({ channel: 'direct', ...facts });
		expect(editionOf(app('com.stewardmem.shell.mas'))).toEqual({ channel: 'store', ...facts });
		expect(refusal(() => editionOf(app('com.example.other')))).toBe('extension_channel_unknown');
	});

	test.runIf(mac)('is refused when it does not start where extensions start', () => {
		const executable = compiled('plain', []);
		expect(refusal(() => wrapJobs({ executable, into: fresh('jobs'), channel: 'direct', ...built }))).toBe('extension_entry_missing');
	});

	test.runIf(mac)('says in five languages what the app says', () => {
		const made = wrapJobs({ executable: compiled('words', ['-Wl,-e,_NSExtensionMain']), into: fresh('jobs'), channel: 'direct', ...built });
		const source = readFileSync(join(kernelRoot, 'shell-macos/Sources/JobsWidget/JobsWidget.swift'), 'utf8');
		const asked = [...source.matchAll(/"(jobs\.[\w.]+)"/g)].map(([, key]) => key ?? '');
		expect(asked.length).toBeGreaterThan(1);
		const drawn = source.slice(source.indexOf('private var words'), source.indexOf('var symbol'));
		expect(drawn).toContain('Text(verbatim: phase)');
		expect(drawn).toContain('format: format, phase, content.done, content.total');
		expect(drawn).not.toContain('content.phase');
		for (const locale of ['de', 'en', 'es', 'fr', 'nl']) {
			const said = read(join(made, `Contents/Resources/${locale}.lproj/Localizable.strings`));
			const app = JSON.parse(readFileSync(join(shellRoot, `src/lib/i18n/${locale}.json`), 'utf8')) as Record<string, string>;
			const states = ['running', 'waiting_approval', 'completed', 'failed'].map((state) => `jobs.state.${state}`);
			const phases = Object.keys(app).filter((key) => key.startsWith('jobs.phase.'));
			expect(phases).toHaveLength(6);
			for (const key of ['jobs.kind.coding', 'jobs.kind.import', 'jobs.kind.reindex', 'jobs.stale', ...states, ...phases]) {
				expect(said[key], `${locale} ${key}`).toBe(app[key]);
			}
			expect(said['jobs.progress']).toMatch(/^%1\$@ ?: %2\$lld \p{L}+ %3\$lld$/u);
			for (const key of asked) {
				expect(Object.keys(said).some((known) => known === key || known.startsWith(key)), `${locale} ${key}`).toBe(true);
			}
		}
	});

	test('lends its words to the alert, which looks for it by its own name', () => {
		const kit = readFileSync(join(kernelRoot, 'shell-macos/Sources/ShellNativeKit27/Activity.swift'), 'utf8');
		expect(kit).toContain(`"${JOBS}.appex"`);
		expect(kit).toContain('builtInPlugInsURL');
	});

	test('is allowed by the app itself', () => {
		const plist = readFileSync(join(shellRoot, 'src-tauri/Info.plist'), 'utf8');
		expect(plist).toMatch(/<key>NSSupportsLiveActivities<\/key>\s*<true\/>/);
	});
});

describe('the lanes', () => {
	const read = (path: string) => readFileSync(join(kernelRoot, path), 'utf8');
	test('both release lanes ask the analyzer after the last signature, and none hands it a config', () => {
		for (const [lane, signed] of [
			['scripts/release-app-sign.sh', 'verify "$BUNDLE" --expect-identity "$SIGNING_IDENTITY"'],
			['scripts/release-app-store.sh', '--entitlements shell/src-tauri/Entitlements.plist']
		] as const) {
			const text = read(lane);
			const asked = text.search(/native\.mjs"? siri "\$(BUNDLE|APP)"/);
			expect(asked, lane).toBeGreaterThan(text.lastIndexOf(signed));
			expect(text, lane).not.toContain('sirimetadataanalyzer');
		}
		const calls = [...read('shell/scripts/native.mjs').matchAll(/.*sirimetadataanalyzer.*/g)].map(([line]) => line.trim());
		expect(calls).toEqual(["return run('xcrun', ['sirimetadataanalyzer', '--format', 'json', bundle]);"]);
		expect(read('shell/scripts/native.mjs')).not.toContain('--config');
	});

	test('the extension is built from this tree, and a lane on a runner picks the SDK that has it', () => {
		expect(read('shell/scripts/extension.mjs')).toMatch(/'build', '-c', 'release', '--arch', 'arm64', '--product', 'JobsWidget'/);
		const xcode = /^ {6}DEVELOPER_DIR: \S+$/m.exec(read('.github/workflows/shell-macos.yml'))?.[0] ?? '?';
		for (const [lane, job] of [
			['.github/workflows/shell.yml', 'bundle-macos'],
			['.github/workflows/release.yml', 'build-app-macos']
		] as const) {
			const text = read(lane);
			const start = text.indexOf(`\n  ${job}:\n`);
			const body = text.slice(start, text.indexOf('\n    steps:\n', start));
			expect(start, lane).toBeGreaterThan(0);
			expect(body, lane).toContain(`\n    env:\n${xcode}`);
		}
	});

	test('every lane that bundles the app stages the kit first and places extensions before the re-seal', () => {
		for (const [lane, reseal] of [
			['.github/workflows/shell.yml', 'scripts/seal-gjc-in-app.sh'],
			['.github/workflows/release.yml', 'scripts/seal-gjc-in-app.sh'],
			['scripts/release-app-sign.sh', 'scripts/seal-gjc-in-app.sh" "$BUNDLE"'],
			['scripts/release-app-store.sh', '--entitlements shell/src-tauri/Entitlements.plist']
		] as const) {
			const text = read(lane);
			const staged = text.search(/native\.mjs"? stage/);
			const built = text.lastIndexOf('pnpm tauri build');
			const placed = text.search(/extension\.mjs"? place/);
			const made = text.search(/extension\.mjs"? jobs/);
			expect(made, lane).toBeGreaterThan(built);
			expect(made, lane).toBeLessThan(placed);
			const target = (act: string) =>
				new RegExp(String.raw`extension\.mjs"? ${act}\s+(?:\\\s+)?("[^"]+")`).exec(text)?.[1];
			expect(target('jobs'), lane).toMatch(/BUNDLE|APP|StewardMem\.app/);
			expect(target('jobs'), lane).toBe(target('place'));
			expect(read('shell/scripts/extension.mjs')).toContain('placeAnswers({ app })');
			expect(staged, lane).toBeGreaterThan(0);
			expect(staged, lane).toBeLessThan(built);
			expect(placed, lane).toBeGreaterThan(built);
			expect(placed, lane).toBeLessThan(text.indexOf(reseal, built));
		}
	});
});
