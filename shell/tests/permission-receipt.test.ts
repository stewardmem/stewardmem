import { existsSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';
import { JOBS } from '../scripts/extension.mjs';
import { kernelRoot, shellRoot } from './fixtures';

const native = (path: string): string => readFileSync(join(shellRoot, 'src-tauri', path), 'utf8');

type Row = {
	process: string;
	posture: string;
	owner: string;
	reads: string[];
	writes: string[];
	connects: string[];
	privacy_api: string[];
	required_reason_api: { category: string; reasons: string[] }[];
};

const written = native('privacy/permission-receipt.json');
const receipt = JSON.parse(written) as { schema: number; rows: Row[] };

function shipped(): string[] {
	const lanes = ['tauri.macos.conf.json', 'tauri.appstore.conf.json'].map(
		(name) => JSON.parse(native(name)) as { bundle: { externalBin: string[] } }
	);
	return [JOBS, ...lanes.flatMap((lane) => lane.bundle.externalBin.map((bin) => bin.replace(/^.*\//, '')))];
}

const storeScript = readFileSync(join(kernelRoot, 'scripts', 'release-app-store.sh'), 'utf8');

type Bundle = { name: string; manifest: string; processes: string[] };

function storeBundles(): Bundle[] {
	const store = JSON.parse(native('tauri.appstore.conf.json')) as {
		bundle: { externalBin: string[]; macOS: { files: Record<string, string> } };
	};
	const helpers = [
		...storeScript.matchAll(/^mv "\$APP\/Contents\/MacOS\/([\w-]+)" "\$HELPER_MACOS\/\1"$/gm)
	].map((match) => match[1] ?? '');
	const sidecars = store.bundle.externalBin.map((bin) => bin.replace(/^.*\//, ''));
	const placed = store.bundle.macOS.files['Resources/PrivacyInfo.xcprivacy'] ?? '';
	return [
		{
			name: 'the app',
			manifest: placed.replace(/^\.\//, ''),
			processes: ['brain-shell', ...sidecars.filter((bin) => !helpers.includes(bin))]
		},
		...helpers.map((helper) => ({
			name: `${helper}.app`,
			manifest: `privacy/${helper}/PrivacyInfo.xcprivacy`,
			processes: [helper]
		}))
	];
}

function given(processes: string[]): Map<string, string[]> {
	const reasons = new Map<string, string[]>();
	for (const row of receipt.rows.filter((row) => processes.includes(row.process))) {
		for (const entry of row.required_reason_api) {
			const known = reasons.get(entry.category) ?? [];
			reasons.set(entry.category, [...new Set([...known, ...entry.reasons])].sort());
		}
	}
	return reasons;
}

function declared(manifest = 'privacy/PrivacyInfo.xcprivacy'): Map<string, string[]> {
	const document = new DOMParser().parseFromString(native(manifest), 'application/xml');
	const rows = [...document.querySelectorAll('key')].filter(
		(key) => key.textContent === 'NSPrivacyAccessedAPIType'
	);
	return new Map(
		rows.map((key) => [
			key.nextElementSibling?.textContent ?? '',
			[...(key.parentElement?.querySelectorAll('array > string') ?? [])].map(
				(reason) => reason.textContent ?? ''
			)
		])
	);
}

test('every_shipped_process_has_a_row', () => {
	expect(receipt.schema).toBe(1);
	const named = receipt.rows.map((row) => row.process);
	expect([...new Set(named)].sort()).toEqual([...new Set(['brain-shell', ...shipped()])].sort());
	const postures = receipt.rows.map((row) => `${row.process} ${row.posture}`);
	expect(new Set(postures).size).toBe(postures.length);
	expect(named.filter((name) => name === 'brain-server')).toHaveLength(2);
});

test('every_row_is_complete_and_names_what_it_touches', () => {
	for (const row of receipt.rows) {
		expect(Object.keys(row).sort(), row.process).toEqual([
			'connects',
			'owner',
			'posture',
			'privacy_api',
			'process',
			'reads',
			'required_reason_api',
			'writes'
		]);
		expect(row.owner, row.process).toMatch(/\S/);
		for (const list of [row.reads, row.writes, row.connects, row.privacy_api]) {
			expect(Array.isArray(list), row.process).toBe(true);
			for (const entry of list) expect(entry, row.process).toMatch(/\S/);
			expect(new Set(list).size, row.process).toBe(list.length);
		}
	}
});

test('the_extension_holds_nothing_and_touches_nothing', () => {
	const [row, ...more] = receipt.rows.filter((row) => row.process === JOBS);
	expect(more).toEqual([]);
	expect(row?.owner).toBe('shell-macos/Sources/JobsWidget');
	expect(existsSync(join(kernelRoot, row?.owner ?? ''))).toBe(true);
	const { reads, writes, connects, privacy_api, required_reason_api } = row ?? {};
	expect({ reads, writes, connects, privacy_api, required_reason_api }).toEqual({
		reads: [],
		writes: [],
		connects: [],
		privacy_api: [],
		required_reason_api: []
	});
	const allowed = [...native('Entitlements-extension.plist').matchAll(/<key>(.+)<\/key>/g)].map(([, key]) => key);
	expect(allowed).toEqual(['com.apple.security.app-sandbox']);
	const source = readFileSync(join(kernelRoot, 'shell-macos/Sources/JobsWidget/JobsWidget.swift'), 'utf8');
	const imports = [...source.matchAll(/^import (\w+)$/gm)].map(([, name]) => name);
	expect(imports.sort()).toEqual(['ShellNativeKit27', 'SwiftUI', 'WidgetKit']);
});

test('no_process_asks_for_the_two_broad_permissions', () => {
	expect(written).not.toMatch(/full disk access|accessibility/i);
});

test('every_required_reason_is_one_its_bundles_privacy_manifest_declares', () => {
	for (const { category, reasons } of receipt.rows.flatMap((row) => row.required_reason_api)) {
		expect(reasons.length, category).toBeGreaterThan(0);
	}
	for (const bundle of storeBundles()) {
		const manifest = declared(bundle.manifest);
		expect(manifest.size, bundle.name).toBeGreaterThan(0);
		for (const [category, reasons] of given(bundle.processes)) {
			expect(manifest.get(category) ?? [], `${bundle.name} ${category}`).toEqual(
				expect.arrayContaining(reasons)
			);
		}
	}
});

test('every_declared_reason_names_a_use_in_the_receipt', () => {
	for (const bundle of storeBundles()) {
		const named = given(bundle.processes);
		for (const [category, reasons] of declared(bundle.manifest)) {
			expect(reasons.length, `${bundle.name} ${category}`).toBeGreaterThan(0);
			for (const reason of reasons) {
				expect(named.get(category) ?? [], `${bundle.name} ${category} ${reason}`).toContain(reason);
			}
		}
	}
});

test('every_store_bundle_that_holds_a_binary_carries_a_manifest_matching_the_receipt', () => {
	const bundles = storeBundles();
	const held = bundles.flatMap((bundle) => bundle.processes);
	expect(new Set(held).size).toBe(held.length);
	const store = JSON.parse(native('tauri.appstore.conf.json')) as { bundle: { externalBin: string[] } };
	const sidecars = store.bundle.externalBin.map((bin) => bin.replace(/^.*\//, ''));
	expect([...held].sort()).toEqual(['brain-shell', ...sidecars].sort());
	expect(bundles.map((bundle) => bundle.name)).toContain('brain-afm.app');
	for (const bundle of bundles) {
		expect(existsSync(join(shellRoot, 'src-tauri', bundle.manifest)), bundle.name).toBe(true);
		const declaredCodes = [...declared(bundle.manifest)].map(([category, reasons]) => [
			category,
			[...reasons].sort()
		]);
		expect(declaredCodes.sort(), bundle.name).toEqual([...given(bundle.processes)].sort());
	}
	const signHelper = storeScript.indexOf('--sign "$IDENTITY_NAME" "$HELPER"');
	expect(signHelper).toBeGreaterThan(-1);
	for (const bundle of bundles.slice(1)) {
		const copy = `cp shell/src-tauri/${bundle.manifest} "$HELPER/Contents/Resources/PrivacyInfo.xcprivacy"`;
		expect(storeScript, bundle.name).toContain(copy);
		expect(storeScript.indexOf(copy), bundle.name).toBeLessThan(signHelper);
	}
	expect(storeScript).toContain('[[ -f "$HELPER/Contents/Resources/PrivacyInfo.xcprivacy" ]]');
	expect(storeScript).toContain('[[ ! -d "$HELPER_MACOS/mlx-swift_Cmlx.bundle/Contents/MacOS" ]]');
});

test('what_spotlight_and_siri_get_is_written_down_under_the_switches_own_names', () => {
	const app = receipt.rows.find((row) => row.process === 'brain-shell');
	const said = (who: string) => app?.privacy_api.filter((api) => api.startsWith(`${who}: `)) ?? [];
	const names = JSON.parse(readFileSync(join(kernelRoot, 'shell/src/lib/i18n/en.json'), 'utf8')) as Record<string, string>;
	expect(said('Spotlight')).toEqual([
		"Spotlight: writes titles, topics and dates to this Mac's system index; " +
			`text only when ${names['settings.surfaces.text']} is on`
	]);
	expect(said('Siri')).toEqual([
		'Siri: when Siri is used, the question and the titles it finds go to Apple, also with Full answers off; ' +
			'with Full answers on, the start of a record goes too, also of a note saved through Siri or Shortcuts'
	]);
	expect(names['settings.surfaces.full']).toMatch(/^Full answers /);
	const review = readFileSync(join(kernelRoot, 'docs/APP_STORE_REVIEW.md'), 'utf8');
	expect(review).toContain(`| brain-shell | asks macOS for | ${said('Siri')[0]} |`);
	const answers = review.split('- **A question to Siri.**')[1]?.split('\n- **')[0]?.replace(/\s+/g, ' ');
	expect(answers).toContain('the question and the titles it finds go to Apple. With **Full answers');
	for (const locale of ['en', 'nl', 'de', 'fr', 'es']) {
		const words = JSON.parse(
			readFileSync(join(shellRoot, 'src', 'lib', 'i18n', `${locale}.json`), 'utf8')
		) as Record<string, string>;
		expect(words['settings.surfaces.intents.hint'], locale).toContain('Apple');
		expect(words['settings.surfaces.full.hint'], locale).toContain('Apple');
		const shortcuts = { en: 'Shortcuts', nl: 'Opdrachten', de: 'Kurzbefehle', fr: 'Raccourcis', es: 'Atajos' }[locale];
		expect(words['settings.surfaces.full.hint'], locale).toContain(shortcuts);
	}
});

test('the_docs_name_every_host_the_app_downloads_from_and_for_which_edition', () => {
	const docs = readFileSync(join(kernelRoot, 'docs', 'shell.md'), 'utf8');
	const section = (docs.split('\n### The hosts the app downloads from\n')[1]?.split('\n## ')[0] ?? '').replace(/\s+/g, ' ');
	const kernels = receipt.rows.filter((row) => row.process === 'brain-server');
	expect(kernels.length).toBeGreaterThan(1);
	for (const row of kernels) {
		const [, host, model] =
			row.connects.map((to) => /^([\w.]+), for the search model (\S+), until/.exec(to)).find(Boolean) ?? [];
		expect(section, row.posture).toContain(`Both editions download the search model \`${model}\` from \`${host}\`, once`);
	}
	const direct = receipt.rows
		.filter((row) => row.process === 'brain-shell')
		.flatMap((row) => row.connects)
		.map((to) => /^direct channel: ([a-z]+\.[a-z]+)\b/.exec(to)?.[1])
		.filter(Boolean);
	expect(direct).toEqual(['github.com', 'huggingface.co']);
	const only = section.split('The direct edition also')[1] ?? '';
	for (const host of direct) expect(only).toContain(`\`${host}\``);
});

test('a_process_that_records_says_so', () => {
	const records = receipt.rows.filter((row) => row.privacy_api.some((api) => /microphone/i.test(api)));
	expect(records.map((row) => row.process).sort()).toEqual(['brain-shell', 'shell-talk']);
	expect(native('Info.plist')).toContain('NSMicrophoneUsageDescription');
});
