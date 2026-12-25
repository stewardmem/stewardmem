#!/usr/bin/env node
// @ts-nocheck
import {
	chmodSync,
	copyFileSync,
	existsSync,
	mkdirSync,
	readdirSync,
	readFileSync,
	rmSync,
	writeFileSync
} from 'node:fs';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';
import { must, placeAnswers, Refusal, trainPhrases } from './native.mjs';
import { machoArchs, REPO_ROOT } from './sidecar.mjs';

const CORE = join(REPO_ROOT, 'shell', 'src-tauri');
const CATALOGS = join(REPO_ROOT, 'shell', 'src', 'lib', 'i18n');
const STAGED = join(CORE, 'binaries', 'extensions');
const ENTITLEMENTS = join(CORE, 'Entitlements-extension.plist');
const SWIFT = join(REPO_ROOT, 'shell-macos');
export const JOBS = 'StewardMemJobs';
const EDITIONS = { direct: 'tauri.conf.json', store: 'tauri.appstore.conf.json' };
const JOB_WORDS = [
	'jobs.kind.coding',
	'jobs.kind.import',
	'jobs.kind.reindex',
	'jobs.phase.embedding',
	'jobs.phase.files',
	'jobs.phase.ingest',
	'jobs.phase.knowledge',
	'jobs.phase.walk',
	'jobs.phase.working',
	'jobs.progress',
	'jobs.stale',
	'jobs.state.completed',
	'jobs.state.failed',
	'jobs.state.running',
	'jobs.state.waiting_approval'
];
const OURS = '.wrapped-by-extension-mjs';

const isExecutable = (path) => existsSync(path) && machoArchs(path).length > 0;

const readJson = (path) => JSON.parse(readFileSync(path, 'utf8'));
const identifierOf = (channel) => readJson(join(CORE, EDITIONS[channel])).identifier;

function writePlist(path, value) {
	writeFileSync(path, JSON.stringify(value));
	must('plutil', ['-convert', 'xml1', path]);
}

export function wrap({ executable, into, name, id, point, minimum, version, build, extra = {} }) {
	if (!isExecutable(executable)) throw new Refusal('extension_input_not_executable', executable);
	const appex = join(into, `${name}.appex`);
	const mark = join(into, `${name}${OURS}`);
	if (existsSync(appex) && !existsSync(mark)) throw new Refusal('extension_target_held', appex);
	rmSync(appex, { recursive: true, force: true });
	mkdirSync(join(appex, 'Contents', 'MacOS'), { recursive: true });
	mkdirSync(join(appex, 'Contents', 'Resources'));
	writeFileSync(mark, '');
	const binary = join(appex, 'Contents', 'MacOS', name);
	copyFileSync(executable, binary);
	chmodSync(binary, 0o755);
	writePlist(join(appex, 'Contents', 'Info.plist'), {
		CFBundleExecutable: name,
		CFBundleIdentifier: id,
		CFBundleName: name,
		CFBundleDisplayName: name,
		CFBundlePackageType: 'XPC!',
		CFBundleShortVersionString: version,
		CFBundleSupportedPlatforms: ['MacOSX'],
		CFBundleVersion: build,
		LSMinimumSystemVersion: minimum,
		NSExtension: { NSExtensionPointIdentifier: point },
		...extra
	});
	return appex;
}

const inSwift = (text) =>
	text.replace('{phase}', '%1$@').replace('{done}', '%2$lld').replace('{total}', '%3$lld');

export function wrapJobs({ executable, into, channel, version, build }) {
	if (!Object.hasOwn(EDITIONS, channel)) throw new Refusal('extension_channel_unknown', channel);
	if (isExecutable(executable) && !must('nm', ['-u', executable]).includes('_NSExtensionMain')) {
		throw new Refusal('extension_entry_missing', executable);
	}
	const appex = wrap({
		executable,
		into,
		name: JOBS,
		id: `${identifierOf(channel)}.jobs`,
		point: 'com.apple.widgetkit-extension',
		minimum: '27.3',
		version,
		build,
		extra: { CFBundleDevelopmentRegion: 'en', NSSupportsLiveActivities: true }
	});
	for (const file of readdirSync(CATALOGS)) {
		const words = readJson(join(CATALOGS, file));
		const home = join(appex, 'Contents', 'Resources', file.replace('.json', '.lproj'));
		mkdirSync(home);
		writePlist(
			join(home, 'Localizable.strings'),
			Object.fromEntries(JOB_WORDS.map((key) => [key, inSwift(words[key])]))
		);
	}
	return appex;
}

export function editionOf(app) {
	const said = (key) => must('plutil', ['-extract', key, 'raw', join(app, 'Contents', 'Info.plist')]);
	const id = said('CFBundleIdentifier');
	const channel = Object.keys(EDITIONS).find((edition) => identifierOf(edition) === id);
	if (channel === undefined) throw new Refusal('extension_channel_unknown', id);
	return { channel, version: said('CFBundleShortVersionString'), build: said('CFBundleVersion') };
}

function jobsFor(app) {
	const edition = editionOf(app);
	const build = ['build', '-c', 'release', '--arch', 'arm64', '--product', 'JobsWidget'];
	must('swift', build, { cwd: SWIFT });
	const products = must('swift', [...build, '--show-bin-path'], { cwd: SWIFT });
	return wrapJobs({ executable: join(products, 'JobsWidget'), into: STAGED, ...edition });
}

export function place({ app, sign, staged = STAGED }) {
	const found = existsSync(staged)
		? readdirSync(staged).filter((name) => name.endsWith('.appex')).sort()
		: [];
	for (const name of found) {
		const home = join(app, 'Contents', 'PlugIns');
		const placed = join(home, name);
		mkdirSync(home, { recursive: true });
		rmSync(placed, { recursive: true, force: true });
		must('ditto', [join(staged, name), placed]);
		must('xattr', ['-cr', placed]);
		must('codesign', [
			'--force', '--options', 'runtime', ...(sign === '-' ? [] : ['--timestamp']),
			'--entitlements', ENTITLEMENTS, '--sign', sign, placed
		]);
		must('codesign', ['--verify', '--strict', placed]);
	}
	return found;
}

const FACTS = ['name', 'id', 'point', 'minimum', 'version', 'build'];

function main([command, ...rest]) {
	const text = { type: 'string' };
	if (command === 'place') {
		const { values, positionals } = parseArgs({ args: rest, allowPositionals: true, options: { sign: text } });
		if (positionals.length === 1 && values.sign) {
			const app = resolve(positionals[0]);
			console.log(`for Siri, Shortcuts and Spotlight: ${placeAnswers({ app }).join(' ')}`);
			trainPhrases(app);
			const placed = place({ app, sign: values.sign });
			console.log(`extensions placed: ${placed.join(' ') || 'none staged'}`);
			return;
		}
	}
	if (command === 'jobs' && rest.length === 1 && !rest[0].startsWith('-')) {
		mkdirSync(STAGED, { recursive: true });
		console.log(jobsFor(resolve(rest[0])));
		return;
	}
	if (command === 'wrap') {
		const { values, positionals } = parseArgs({
			args: rest,
			allowPositionals: true,
			options: Object.fromEntries(FACTS.map((key) => [key, text]))
		});
		if (positionals.length === 1 && FACTS.every((key) => values[key])) {
			mkdirSync(STAGED, { recursive: true });
			console.log(wrap({ executable: resolve(positionals[0]), into: STAGED, ...values }));
			return;
		}
	}
	console.error('usage: node shell/scripts/extension.mjs place <app> --sign <identity>|-');
	console.error('       node shell/scripts/extension.mjs wrap <executable> --name N --id ID --point P --minimum M --version V --build B');
	console.error('       node shell/scripts/extension.mjs jobs <app>');
	process.exit(2);
}

if (process.argv[1] !== undefined && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
	try {
		main(process.argv.slice(2));
	} catch (error) {
		console.error(`[extension] ${error instanceof Error ? error.message : String(error)}`);
		process.exit(1);
	}
}
