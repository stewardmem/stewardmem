#!/usr/bin/env node
// @ts-nocheck
import {
	copyFileSync,
	existsSync,
	mkdirSync,
	mkdtempSync,
	readdirSync,
	readFileSync,
	renameSync,
	rmSync,
	statSync,
	writeFileSync
} from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, isAbsolute, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { intentFailures, output, REPO_ROOT, run, sha256File } from './sidecar.mjs';

const SOURCES = join(REPO_ROOT, 'shell-macos', 'Sources');
const BINARIES = join(REPO_ROOT, 'shell', 'src-tauri', 'binaries');
const KIT = 'ShellNativeKit';
const TWIN = { real: 'ShellNativeKit27', stub: 'ShellNativeKit27Stub' };
const ARCHIVE = `lib${KIT}.a`;
const RECORD = 'NATIVE_PROVENANCE.json';
const PHRASES = 'AppShortcuts';
const WORDS = 'Localizable';
const LANGUAGES = readdirSync(join(REPO_ROOT, 'shell', 'src', 'lib', 'i18n')).map((file) => basename(file, '.json'));
const FLOOR = '15.0';
const TRIPLE = `arm64-apple-macos${FLOOR}`;
const ONLY_IN_THE_REAL_KIT = 'ActivityKit.framework';
const NEWER_THAN_THE_FLOOR = [
	ONLY_IN_THE_REAL_KIT,
	'GeoToolbox.framework',
	'_GeoToolbox_AppIntents.framework'
];

export class Refusal extends Error {
	constructor(code, detail) {
		super(`${code}: ${detail}`);
		this.code = code;
	}
}

export function must(command, args, options) {
	const result = run(command, args, options);
	if (result.status !== 0) {
		throw new Refusal('native_tool_failed', `${command}: ${output(result) || result.error?.message}`);
	}
	return result.stdout.trim();
}

export const sdkInUse = () => must('xcrun', ['--show-sdk-version']);

export function kitTarget(sdkVersion) {
	const read = /^(\d+)\.(\d+)/.exec(sdkVersion);
	if (read === null) throw new Refusal('native_sdk_unreadable', `"${sdkVersion}"`);
	const [major, minor] = [Number(read[1]), Number(read[2])];
	return major > 27 || (major === 27 && minor >= 3) ? 'real' : 'stub';
}

export function processorArgs(paths, xcode) {
	for (const path of Object.values(paths)) {
		if (!isAbsolute(path)) throw new Refusal('native_path_not_absolute', path);
	}
	return [
		'appintentsmetadataprocessor',
		'--toolchain-dir', paths.toolchain,
		'--module-name', KIT,
		'--sdk-root', paths.sdk,
		'--xcode-version', xcode,
		'--platform-family', 'macOS',
		'--deployment-target', FLOOR,
		'--bundle-identifier', 'com.stewardmem.shell',
		'--output', paths.output,
		'--target-triple', TRIPLE,
		'--binary-file', paths.binary,
		'--source-file-list', paths.sourceList,
		'--swift-const-vals-list', paths.constList,
		'--compile-time-extraction',
		'--deployment-aware-processing'
	];
}

const swiftFiles = (dir) =>
	readdirSync(dir)
		.filter((name) => name.endsWith('.swift'))
		.sort()
		.map((name) => join(dir, name));

const catalogBeside = (sources, table) => join(sources, '..', `${table}.xcstrings`);

function sourceHashes(sources, target) {
	const swift = [KIT, TWIN[target]].flatMap((module) =>
		swiftFiles(join(sources, module)).map((path) => [path.slice(sources.length + 1), sha256File(path)])
	);
	const catalogs = [PHRASES, WORDS].map((table) => catalogBeside(sources, table));
	return Object.fromEntries([...swift, ...catalogs.map((path) => [basename(path), sha256File(path)])]);
}

const filesUnder = (dir) =>
	readdirSync(dir, { recursive: true })
		.map((name) => join(dir, name))
		.filter((path) => statSync(path).isFile())
		.sort();

function askedIn(out) {
	const asked = { [PHRASES]: [], [WORDS]: [] };
	const walk = (value, table) => {
		if (value === null || typeof value !== 'object') return;
		const key = Array.isArray(value.alternatives) ? value.key : value.formatString;
		if (key) asked[table].push(key);
		for (const [name, inner] of Object.entries(value)) walk(inner, name === 'phraseTemplates' ? PHRASES : table);
	};
	const metadata = join(out, 'Metadata.appintents', 'extract.actionsdata');
	if (existsSync(metadata)) walk(JSON.parse(readFileSync(metadata, 'utf8')), WORDS);
	return asked;
}

function saidIn(out, language, table) {
	const path = join(out, `${language}.lproj`, `${table}.strings`);
	return existsSync(path) ? Object.keys(JSON.parse(must('plutil', ['-convert', 'json', '-o', '-', path]))) : [];
}

function missingWords(out, compiled = []) {
	return Object.entries(askedIn(out)).flatMap(([table, asked]) => {
		const said = LANGUAGES.map((language) => saidIn(out, language, table));
		const wanted = new Set([...asked, ...(table === WORDS ? compiled : []), ...said.flat()]);
		return LANGUAGES.flatMap((language, at) => {
			const missing = [...wanted].filter((key) => key !== '%@' && !said[at].includes(key));
			if (missing.length === 0) return [];
			const first = `"${missing[0]}"${missing.length > 1 ? ` and ${missing.length - 1} more` : ''}`;
			return [`${language} has no ${first} in ${table}.strings`];
		});
	});
}

export const wordFailures = (out) => missingWords(out).map((missing) => `native_words_missing: ${missing}`);

const compileCatalog = (catalog, out) =>
	must('xcrun', ['xcstringstool', 'compile', catalog, '--output-directory', out]);

function stagePhrases(catalog, out) {
	compileCatalog(catalog, out);
	for (const path of filesUnder(out).filter((name) => name.endsWith('.strings'))) {
		const checked = run('xcrun', [
			'appshortcutstringsprocessor', '--source-file', path,
			'--input-data-path', join(out, 'Metadata.appintents'),
			'--platform-family', 'macOS', '--deployment-target', FLOOR
		]);
		if (!checked.stdout.startsWith('[')) {
			throw new Refusal('native_tool_failed', `appshortcutstringsprocessor: ${output(checked)}`);
		}
		const wrong = JSON.parse(checked.stdout).filter(({ status }) => status !== 'success');
		if (checked.status !== 0 || wrong.length > 0) {
			const why = wrong.map(({ key, message }) => `${key}: ${message}`).join('; ');
			throw new Refusal('native_phrase_invalid', `${path.slice(out.length + 1)}: ${why}`);
		}
	}
}

function stageWords(catalog, out, compiled) {
	compileCatalog(catalog, out);
	const keys = filesUnder(compiled)
		.filter((name) => name.endsWith('.stringsdata'))
		.flatMap((name) => (JSON.parse(readFileSync(name, 'utf8')).tables[WORDS] ?? []).map(({ key }) => key));
	const missing = missingWords(out, keys);
	if (missing.length > 0) throw new Refusal('native_words_missing', missing.join('; '));
}

function linkedLibraries(archive, build) {
	const scratch = join(build, 'scratch.dylib');
	must('xcrun', [
		'clang', '-dynamiclib', '-target', TRIPLE, `-Wl,-force_load,${archive}`, '-o', scratch
	]);
	const listed = must('otool', ['-L', scratch]).split('\n').slice(2);
	return listed.map((line) => {
		const path = line.trim().split(' (')[0];
		const name = /[^/]+\.framework/.exec(path)?.[0] ?? path;
		return line.endsWith(', weak)') ? `${name} (weak)` : name;
	});
}

export function mustBeWeak(libraries) {
	const strong = NEWER_THAN_THE_FLOOR.filter((name) => libraries.includes(name));
	if (strong.length > 0) throw new Refusal('native_framework_not_weak', strong.join(' '));
}

export function stage({
	sources = SOURCES,
	binaries = BINARIES,
	sdkVersion = sdkInUse()
} = {}) {
	const target = kitTarget(sdkVersion);
	const toolchain = join(must('xcode-select', ['-p']), 'Toolchains', 'XcodeDefault.xctoolchain');
	const sdk = must('xcrun', ['--show-sdk-path']);
	const xcode = /^Build version (\S+)$/m.exec(must('xcodebuild', ['-version']))?.[1] ?? '';
	const staged = join(binaries, 'native');
	const record = join(binaries, RECORD);
	rmSync(staged, { recursive: true, force: true });
	rmSync(record, { force: true });
	mkdirSync(binaries, { recursive: true });
	const build = mkdtempSync(join(binaries, '.native-'));
	try {
		const at = (name) => join(build, name);
		const list = (name, lines) => {
			writeFileSync(at(name), `${lines.join('\n')}\n`);
			return at(name);
		};
		const names = join(toolchain, 'usr/share/swift/SwiftConstantValues/AppIntents.json');
		writeFileSync(
			at('protocols.json'),
			JSON.stringify(JSON.parse(readFileSync(names, 'utf8')).constValueProtocols)
		);
		const compile = (module, extra) => {
			must(join(toolchain, 'usr/bin/swiftc'), [
				'-swift-version', '6', '-parse-as-library', '-module-name', module,
				'-c', '-O', '-whole-module-optimization', '-sdk', sdk, '-target', TRIPLE,
				...extra, ...swiftFiles(join(sources, module)), '-o', at(`${module}.o`)
			]);
			return at(`${module}.o`);
		};
		mkdirSync(at('words'));
		const twin = compile(TWIN[target], [
			'-emit-module', '-emit-module-path', at(`${TWIN[target]}.swiftmodule`)
		]);
		const kit = compile(KIT, [
			'-I', build, ...(target === 'stub' ? ['-D', 'SHELL_NATIVE_KIT_STUB'] : []),
			'-emit-const-values', '-emit-const-values-path', at('kit.swiftconstvalues'),
			'-const-gather-protocols-list', at('protocols.json'),
			'-emit-localized-strings', '-emit-localized-strings-path', at('words')
		]);
		must('xcrun', processorArgs({
			toolchain,
			sdk,
			output: at('out'),
			binary: kit,
			sourceList: list('sources.txt', swiftFiles(join(sources, KIT))),
			constList: list('constvals.txt', [at('kit.swiftconstvalues')])
		}, xcode));
		if (!existsSync(at('out/Metadata.appintents/extract.actionsdata'))) {
			throw new Refusal('native_metadata_missing', 'the processor exited 0 and wrote nothing');
		}
		stagePhrases(catalogBeside(sources, PHRASES), at('out'));
		stageWords(catalogBeside(sources, WORDS), at('out'), at('words'));
		must('xcrun', ['libtool', '-static', '-o', at(ARCHIVE), kit, twin]);
		const libraries = linkedLibraries(at(ARCHIVE), build);
		mustBeWeak(libraries);
		mkdirSync(staged);
		copyFileSync(at(ARCHIVE), join(staged, ARCHIVE));
		renameSync(at('out'), join(staged, 'out'));
		const written = {
			target,
			sdk: sdkVersion,
			xcode,
			libraries,
			sources: sourceHashes(sources, target),
			artifacts: Object.fromEntries(
				filesUnder(staged).map((path) => [path.slice(staged.length + 1), sha256File(path)])
			)
		};
		writeFileSync(record, `${JSON.stringify(written, null, 2)}\n`);
		return written;
	} finally {
		rmSync(build, { recursive: true, force: true });
	}
}

export function verifyFailures({
	sources = SOURCES,
	binaries = BINARIES,
	sdkVersion = sdkInUse()
} = {}) {
	const path = join(binaries, RECORD);
	if (!existsSync(path)) return [`native_kit_not_staged: ${path}`];
	const record = JSON.parse(readFileSync(path, 'utf8'));
	const failures = [];
	const holdsTheNew = record.libraries.some((library) => library.startsWith(ONLY_IN_THE_REAL_KIT));
	const seen = new Set([
		record.target,
		holdsTheNew ? 'real' : 'stub',
		kitTarget(record.sdk),
		kitTarget(sdkVersion)
	]);
	if (seen.size > 1) {
		failures.push(
			`native_target_mismatch: ${record.target} staged with SDK ${record.sdk}, SDK here ${sdkVersion}`
		);
	}
	if (JSON.stringify(record.sources) !== JSON.stringify(sourceHashes(sources, record.target))) {
		failures.push('native_kit_stale: the sources moved since the kit was staged');
	}
	for (const [name, sha256] of Object.entries(record.artifacts)) {
		const file = join(binaries, 'native', name);
		if (!existsSync(file) || sha256File(file) !== sha256) failures.push(`native_kit_changed: ${name}`);
	}
	return failures.length > 0 ? failures : wordFailures(join(binaries, 'native', 'out'));
}

export function placeAnswers({ app, binaries = BINARIES }) {
	const out = join(binaries, 'native', 'out');
	if (!existsSync(join(out, 'Metadata.appintents', 'extract.actionsdata'))) {
		throw new Refusal('native_kit_not_staged', out);
	}
	const names = readdirSync(out).sort();
	const resources = join(app, 'Contents', 'Resources');
	mkdirSync(resources, { recursive: true });
	for (const name of names) {
		rmSync(join(resources, name), { recursive: true, force: true });
		must('ditto', ['--noextattr', '--noqtn', join(out, name), join(resources, name)]);
	}
	return names;
}

const identifierIn = (app) =>
	must('plutil', ['-extract', 'CFBundleIdentifier', 'raw', join(app, 'Contents', 'Info.plist')]);

export function trainingFailures(app) {
	const resources = join(app, 'Contents', 'Resources');
	const corpus = join(resources, 'Metadata.appintents', 'root.ssu.yaml');
	const id = identifierIn(app);
	const failures = LANGUAGES.filter((language) => {
		const trained = join(resources, `${language}.lproj`, 'nlu.appintents', 'nlu.lzfse');
		return !existsSync(trained) || statSync(trained).size === 0;
	}).map((language) => `native_phrases_untrained: ${language}`);
	if (!existsSync(corpus) || !readFileSync(corpus, 'utf8').split('\n').includes(`    bundleIdentifier: ${id}`)) {
		failures.push(`native_phrases_untrained: not for ${id}`);
	}
	return failures;
}

export function trainPhrases(app) {
	const resources = join(app, 'Contents', 'Resources');
	const scratch = mkdtempSync(join(tmpdir(), 'phrases-'));
	try {
		must('xcrun', [
			'appintentsnltrainingprocessor',
			'--infoplist-path', join(app, 'Contents', 'Info.plist'),
			'--temp-dir-path', scratch,
			'--bundle-id', identifierIn(app),
			'--product-path', resources,
			'--extracted-metadata-path', join(resources, 'Metadata.appintents'),
			...LANGUAGES.flatMap((language) => ['--source-file', join(resources, `${language}.lproj`, `${PHRASES}.strings`)]),
			'--archive-ssu-assets'
		]);
	} finally {
		rmSync(scratch, { recursive: true, force: true });
	}
	const failures = trainingFailures(app);
	if (failures.length > 0) throw new Refusal('native_phrases_untrained', failures.join('; '));
}

function askTheAnalyzer(bundle) {
	return run('xcrun', ['sirimetadataanalyzer', '--format', 'json', bundle]);
}

function verdictIn(text) {
	try {
		return JSON.parse(text);
	} catch {
		return {};
	}
}

export function siriFailures(bundle, analyze = askTheAnalyzer) {
	const said = analyze(bundle);
	const { summary, findings = [], suppressed = [] } = verdictIn(said.stdout);
	const found = [...findings, ...suppressed].map(
		({ rule, subject, message }) => `siri_findings: ${rule} ${subject} ${message}`
	);
	if (found.length === 0 && (said.status !== 0 || summary?.findingCount !== 0)) {
		found.push(`siri_findings: the analyzer gave no clean verdict: ${output(said).slice(0, 400)}`);
	}
	return [...intentFailures(bundle), ...found];
}

function main(command, bundle) {
	if (command === 'target') {
		console.log(kitTarget(sdkInUse()));
	} else if (command === 'stage') {
		const { target, sdk, libraries } = stage();
		console.log(`native kit staged: ${target}, SDK ${sdk}\n${libraries.join('\n')}`);
	} else if (command === 'verify') {
		const failures = verifyFailures();
		for (const failure of failures) console.error(`FAIL ${failure}`);
		if (failures.length > 0) process.exit(1);
		console.log('native kit: the staged files match their record and this tree');
	} else if (command === 'siri' && bundle !== undefined) {
		const app = resolve(bundle);
		const failures = [
			...siriFailures(app),
			...wordFailures(join(app, 'Contents', 'Resources')),
			...trainingFailures(app)
		];
		for (const failure of failures) console.error(`FAIL ${failure}`);
		if (failures.length > 0) process.exit(1);
		console.log('siri: every action is there and the analyzer has no findings');
	} else {
		console.error('usage: node shell/scripts/native.mjs target|stage|verify|siri <app>');
		process.exit(2);
	}
}

if (process.argv[1] !== undefined && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
	try {
		main(process.argv[2], process.argv[3]);
	} catch (error) {
		console.error(`[native] ${error instanceof Error ? error.message : String(error)}`);
		process.exit(1);
	}
}
