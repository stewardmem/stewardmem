import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';
import { shellRoot } from './fixtures';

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
	return lanes.flatMap((lane) => lane.bundle.externalBin.map((bin) => bin.replace(/^.*\//, '')));
}

function declared(): Map<string, string[]> {
	const document = new DOMParser().parseFromString(
		native('privacy/PrivacyInfo.xcprivacy'),
		'application/xml'
	);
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

test('no_process_asks_for_the_two_broad_permissions', () => {
	expect(written).not.toMatch(/full disk access|accessibility/i);
});

test('every_required_reason_is_one_the_privacy_manifest_declares', () => {
	const manifest = declared();
	expect(manifest.size).toBeGreaterThan(0);
	const given = receipt.rows.flatMap((row) => row.required_reason_api);
	for (const { category, reasons } of given) {
		expect(reasons.length, category).toBeGreaterThan(0);
		expect(manifest.get(category) ?? [], category).toEqual(expect.arrayContaining(reasons));
	}
});

test('every_declared_reason_names_a_use_in_the_receipt', () => {
	const given = receipt.rows.flatMap((row) => row.required_reason_api);
	for (const [category, reasons] of declared()) {
		expect(reasons.length, category).toBeGreaterThan(0);
		const named = given
			.filter((entry) => entry.category === category)
			.flatMap((entry) => entry.reasons);
		for (const reason of reasons) expect(named, `${category} ${reason}`).toContain(reason);
	}
});

test('a_process_that_records_says_so', () => {
	const records = receipt.rows.filter((row) => row.privacy_api.some((api) => /microphone/i.test(api)));
	expect(records.map((row) => row.process).sort()).toEqual(['brain-shell', 'shell-talk']);
	expect(native('Info.plist')).toContain('NSMicrophoneUsageDescription');
});
