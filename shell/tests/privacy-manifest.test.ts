import { spawnSync } from 'node:child_process';
import { chmodSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { delimiter, dirname, join } from 'node:path';
import { afterAll, afterEach, expect, test } from 'vitest';
import { kernelRoot, shellRoot } from './fixtures';

type Program = { imports: string[]; strings?: string[] };
type Table = {
	categories: {
		category: string;
		source: string;
		reasons: string[];
		apis: { api: string; imports?: string[]; strings?: string[] }[];
	}[];
	known: { process: string; api: string; why: string }[];
};

const read = (path: string): string => readFileSync(join(shellRoot, path), 'utf8');
const table = JSON.parse(read('src-tauri/privacy/required-reason-symbols.json')) as Table;
const APP_MANIFEST = read('src-tauri/privacy/PrivacyInfo.xcprivacy');
const HELPER_MANIFEST = read('src-tauri/privacy/brain-afm/PrivacyInfo.xcprivacy');

const MACOS = 'Contents/MacOS';
const HELPER = 'Contents/Helpers/brain-afm.app';
const RESOURCES = 'Contents/Resources/PrivacyInfo.xcprivacy';
const FILES = ['_fstat', '_fstatat', '_lstat', '_stat'];
const today = (): Record<string, Program> => ({
	[`${MACOS}/brain-shell`]: { imports: ['_open', ...FILES] },
	[`${MACOS}/brain-server`]: {
		imports: ['_open', ...FILES, '_fstatfs', '_mach_absolute_time', '_statfs']
	},
	[`${MACOS}/shell-talk`]: { imports: ['_$sSS15reserveCapacityyySiF', '_exit'] },
	[`${MACOS}/shell-vision`]: { imports: ['_exit'] },
	'Contents/PlugIns/StewardMemJobs.appex/Contents/MacOS/StewardMemJobs': { imports: ['_NSExtensionMain'] },
	[`${HELPER}/${MACOS}/brain-afm`]: {
		imports: [
			'_NSURLContentModificationDateKey',
			'_NSURLVolumeAvailableCapacityForImportantUsageKey',
			'_NSURLVolumeAvailableCapacityKey',
			'_fstat'
		],
		strings: ['processInfo', 'systemUptime']
	}
});
const manifests = (): Record<string, string> => ({
	[RESOURCES]: APP_MANIFEST,
	[`${HELPER}/${RESOURCES}`]: HELPER_MANIFEST
});

const tools = mkdtempSync(join(tmpdir(), 'privacy-tools-'));
for (const [name, flag] of [
	['nm', '-u'],
	['strings', '-a']
] as const) {
	writeFileSync(join(tools, name), `#!/bin/sh\n[ "$1" = "${flag}" ] && exec cat "$2.${name}"\nexit 9\n`);
	chmodSync(join(tools, name), 0o755);
}
afterAll(() => rmSync(tools, { recursive: true, force: true }));

const scratch: string[] = [];
afterEach(() => {
	for (const folder of scratch.splice(0)) rmSync(folder, { recursive: true, force: true });
});

function scan(programs = today(), files = manifests()): { status: number | null; said: string } {
	const root = mkdtempSync(join(tmpdir(), 'privacy-scan-'));
	scratch.push(root);
	const app = join(root, 'StewardMem.app');
	const put = (path: string, content: string | Buffer): void => {
		mkdirSync(dirname(path), { recursive: true });
		writeFileSync(path, content);
	};
	const machO = Buffer.alloc(32);
	machO.writeUInt32LE(0xfeedfacf, 0);
	machO.writeUInt32LE(0x0100000c, 4);
	put(join(app, 'Contents/Info.plist'), '<plist/>');
	for (const [path, { imports, strings = [] }] of Object.entries(programs)) {
		put(join(app, path), machO);
		put(join(app, `${path}.nm`), imports.map((name) => `${name}\n`).join(''));
		put(join(app, `${path}.strings`), strings.map((name) => `${name}\n`).join(''));
	}
	for (const [path, text] of Object.entries(files)) put(join(app, path), text);
	const { status, stdout, stderr } = spawnSync(
		process.execPath,
		[join(shellRoot, 'scripts/privacy-manifest.mjs'), 'scan', '--bundle', app],
		{ encoding: 'utf8', env: { ...process.env, PATH: `${tools}${delimiter}${process.env['PATH'] ?? ''}` } }
	);
	return { status, said: `${stdout}${stderr}` };
}

function using(path: string, more: Partial<Program>): Record<string, Program> {
	const program = today()[path] ?? { imports: ['_exit'] };
	return {
		[path]: {
			imports: [...program.imports, ...(more.imports ?? [])],
			strings: [...(program.strings ?? []), ...(more.strings ?? [])]
		}
	};
}

function without(path: string, names: RegExp): Record<string, Program> {
	const programs = today();
	const program = programs[path] ?? { imports: [] };
	programs[path] = {
		imports: program.imports.filter((name) => !names.test(name)),
		strings: (program.strings ?? []).filter((name) => !names.test(name))
	};
	return programs;
}

test('the_bundle_of_today_agrees_with_its_two_manifests', () => {
	const { status, said } = scan();
	expect(status, said).toBe(0);
	expect(said).toContain('StewardMem.app declares FileTimestamp');
	expect(said).toContain('brain-afm.app declares DiskSpace, FileTimestamp');
	for (const { process: program, api, why } of table.known) {
		expect(said).toContain(`known: ${program} names ${api} and needs no reason: ${why}`);
	}
});

test('a_use_no_manifest_declares_is_refused_and_named', () => {
	const jobs = 'Contents/PlugIns/StewardMemJobs.appex/Contents/MacOS/StewardMemJobs';
	const { status, said } = scan({
		...today(),
		...using(`${MACOS}/shell-talk`, { imports: ['_OBJC_CLASS_$_NSUserDefaults'] }),
		...using(`${MACOS}/brain-shell`, { imports: ['_statfs'], strings: ['systemUptime', 'activeInputModes'] }),
		...using(`${MACOS}/brain-server`, { imports: ['_statvfs'] }),
		...using(`${MACOS}/brain-afm`, { imports: ['_NSURLVolumeAvailableCapacityKey'], strings: ['systemUptime'] }),
		...using(jobs, { imports: ['_stat'] })
	});
	expect(status).toBe(1);
	const refused = said.split('\n').filter((line) => line.startsWith('FAIL '));
	expect(refused.sort()).toEqual(
		[
			'StewardMem.app: shell-talk uses UserDefaults (UserDefaults)',
			'StewardMem.app: brain-shell uses statfs (DiskSpace)',
			'StewardMem.app: brain-shell uses systemUptime (SystemBootTime)',
			'StewardMem.app: brain-shell uses activeInputModes (ActiveKeyboards)',
			'StewardMem.app: brain-server uses statvfs (DiskSpace)',
			'StewardMem.app: brain-afm uses volumeAvailableCapacityKey (DiskSpace)',
			'StewardMemJobs.appex: StewardMemJobs uses stat (FileTimestamp)'
		]
			.map((named) => `FAIL privacy_manifest_undeclared: ${named}`)
			.sort()
	);
	const bare = scan(today(), { [RESOURCES]: APP_MANIFEST });
	expect(bare.status).toBe(1);
	expect(bare.said).toContain('privacy_manifest_undeclared: brain-afm.app: brain-afm uses fstat');
});

test('a_declared_category_no_binary_uses_is_refused', () => {
	const noDisk = scan(without(`${HELPER}/${MACOS}/brain-afm`, /Volume/));
	expect(noDisk.status).toBe(1);
	expect(noDisk.said).toContain('privacy_manifest_unused: brain-afm.app declares DiskSpace');
	const onlyKnown = scan(today(), {
		...manifests(),
		[RESOURCES]: APP_MANIFEST.replace('CategoryFileTimestamp', 'CategoryDiskSpace').replace(
			/<string>C617\.1<\/string>/,
			'<string>E174.1</string>'
		)
	});
	expect(onlyKnown.status).toBe(1);
	expect(onlyKnown.said).toContain('privacy_manifest_unused: StewardMem.app declares DiskSpace');
});

test('an_excuse_goes_with_the_use_it_excuses', () => {
	const { status, said } = scan(without(`${MACOS}/brain-server`, /mach_absolute_time/));
	expect(status).toBe(1);
	expect(said).toContain(
		'privacy_manifest_unused: brain-server no longer names mach_absolute_time, which the table still excuses'
	);
});

test('an_api_of_two_categories_is_covered_by_either', () => {
	expect(scan({ ...today(), ...using(`${MACOS}/brain-shell`, { imports: ['_getattrlist'] }) }).status).toBe(0);
	const { status, said } = scan({ ...today(), ...using(`${MACOS}/shell-talk`, { imports: ['_getattrlist'] }) }, {
		[`${HELPER}/${RESOURCES}`]: HELPER_MANIFEST
	});
	expect(status).toBe(1);
	expect(said).toContain('shell-talk uses getattrlist (FileTimestamp or DiskSpace)');
});

test('a_reason_apple_does_not_give_for_that_category_is_refused', () => {
	for (const code of ['E174.1', 'C617.2', '']) {
		const { status, said } = scan(today(), {
			...manifests(),
			[RESOURCES]: APP_MANIFEST.replace('<string>C617.1</string>', code && `<string>${code}</string>`)
		});
		expect(status, code).toBe(1);
		expect(said).toContain(
			`privacy_manifest_reason_unknown: StewardMem.app declares FileTimestamp with ${code || 'no reason'}`
		);
	}
});

test('a_bundle_with_no_program_is_refused', () => {
	const { status, said } = scan({});
	expect(status).toBe(1);
	expect(said).toContain('privacy_manifest_no_binaries');
});

test('what_cannot_be_read_stops_the_scan', () => {
	const silent = scan({ ...today(), [`${MACOS}/shell-vision`]: { imports: [] } });
	expect(silent.status).toBe(1);
	expect(silent.said).toContain('privacy_manifest_unreadable: shell-vision');
	for (const text of [
		'bplist00',
		'<plist><dict/></plist>',
		APP_MANIFEST.replace('NSPrivacyAccessedAPITypeReasons', 'Reasons')
	]) {
		const { status, said } = scan(today(), { ...manifests(), [RESOURCES]: text });
		expect(status, text.slice(0, 20)).toBe(1);
		expect(said).toContain('privacy_manifest_unreadable: StewardMem.app');
	}
});

test('the_table_holds_apples_five_categories_with_their_source', () => {
	expect(table.categories.map(({ category }) => category.replace('NSPrivacyAccessedAPICategory', ''))).toEqual([
		'FileTimestamp',
		'SystemBootTime',
		'DiskSpace',
		'ActiveKeyboards',
		'UserDefaults'
	]);
	for (const { category, source, reasons, apis } of table.categories) {
		expect(source, category).toMatch(/^https:\/\/developer\.apple\.com\/documentation\/\S+, read \d{4}-\d\d-\d\d$/);
		for (const reason of reasons) expect(reason, category).toMatch(/^[0-9A-Z]{4}\.\d$/);
		expect(reasons.length, category).toBeGreaterThan(0);
		for (const { api, imports = [], strings = [] } of apis) {
			expect([...imports, ...strings].length, api).toBeGreaterThan(0);
		}
	}
});

test('the_store_lane_scans_the_app_after_the_last_signature', () => {
	const lane = readFileSync(join(kernelRoot, 'scripts/release-app-store.sh'), 'utf8');
	const call = lane.indexOf('\nnode shell/scripts/privacy-manifest.mjs scan --bundle "$APP" \\\n  || fail ');
	expect(call).toBeGreaterThan(lane.lastIndexOf('\ncodesign --force'));
	expect(call).toBeLessThan(lane.indexOf('\nproductbuild --component'));
});
