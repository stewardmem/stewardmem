import { readFileSync } from 'node:fs';
import { beforeEach, describe, expect, test, vi } from 'vitest';
import { render, screen } from '@testing-library/svelte';
import userEvent from '@testing-library/user-event';

type Last = { at: number; withheld: number; unwritten: number };
type Status = { available: boolean; root: string | null; files: number; last: Last | null };

const core = vi.hoisted(() => ({
	channel: 'direct' as string,
	status: null as Status | null,
	calls: [] as string[],
	stopped: { removed: 0, left: 0 },
	chosen: null as Status | null,
	refusal: null as string | null,
	heard: new Map<string, () => void>()
}));

vi.mock('@tauri-apps/api/event', () => ({
	listen: vi.fn(async (event: string, act: () => void) => {
		core.heard.set(event, act);
		return () => core.heard.delete(event);
	})
}));

vi.mock('@tauri-apps/api/core', () => ({
	invoke: vi.fn(async (command: string) => {
		core.calls.push(command);
		if (command === 'build_channel') return core.channel;
		if (command === 'mirror_status') return core.status;
		if (command === 'mirror_choose') {
			if (core.refusal) throw core.refusal;
			core.status = core.chosen;
			return core.chosen;
		}
		if (command === 'mirror_stop') {
			core.status = { available: true, root: null, files: 0, last: null };
			return core.stopped;
		}
		throw new Error(`unexpected command ${command}`);
	})
}));

vi.mock('$paraglide/messages.js', () => {
	const table = new Proxy(
		{},
		{
			get: (_t, key: string) => (params?: Record<string, unknown>) => {
				const suffix = params ? ` ${Object.values(params).join(' ')}` : '';
				return `${key}${suffix}`;
			}
		}
	);
	return { m: table };
});

import MirrorSection from '../src/lib/components/settings/mirror-section.svelte';

const AT = Date.UTC(2026, 11, 22, 14, 2) / 1000;
const kept = (files: number, last: Last | null): Status => ({
	available: true,
	root: '/Users/u/Records',
	files,
	last
});

function precedes(first: Element, second: Element): boolean {
	return Boolean(first.compareDocumentPosition(second) & Node.DOCUMENT_POSITION_FOLLOWING);
}

beforeEach(() => {
	vi.stubGlobal('__TAURI_INTERNALS__', {});
	core.channel = 'direct';
	core.status = { available: true, root: null, files: 0, last: null };
	core.calls.length = 0;
	core.stopped = { removed: 0, left: 0 };
	core.chosen = null;
	core.refusal = null;
	core.heard.clear();
});

describe('keep a copy of my records as files', () => {
	test('the_sentence_precedes_the_picker', async () => {
		render(MirrorSection);
		const choose = await screen.findByTestId('settings-mirror-choose');
		const sentence = screen.getByText('settings.mirror.disclosure');
		expect(precedes(sentence, choose)).toBe(true);
		expect(precedes(screen.getByText('settings.mirror.copy'), choose)).toBe(true);
		expect(screen.getByText('settings.mirror.none')).toBeTruthy();
		expect(screen.queryByTestId('settings-mirror-stop')).toBeNull();
	});

	test('the_three_numbers_come_from_the_manifest_and_the_index', async () => {
		core.status = kept(3412, { at: AT, withheld: 2, unwritten: 0 });
		render(MirrorSection);
		const line = await screen.findByTestId('settings-mirror-line');
		const time = new Date(AT * 1000).toLocaleTimeString('en', { hour: '2-digit', minute: '2-digit' });
		expect(line.textContent?.trim()).toBe(`settings.mirror.line 3,412 ${time} 2`);
		expect(screen.getByText('/Users/u/Records')).toBeTruthy();
		expect(screen.queryByText(/settings\.mirror\.unwritten/)).toBeNull();
	});

	test('a_copy_not_yet_synced_says_so_and_unwritten_files_are_counted', async () => {
		core.status = kept(0, null);
		const first = render(MirrorSection);
		expect((await screen.findByTestId('settings-mirror-line')).textContent?.trim()).toBe(
			'settings.mirror.waiting 0'
		);
		first.unmount();
		core.status = kept(10, { at: AT, withheld: 0, unwritten: 3 });
		render(MirrorSection);
		expect(await screen.findByText('settings.mirror.unwritten 3')).toBeTruthy();
	});

	test('the_line_follows_every_sync_also_one_with_nothing_to_write', async () => {
		core.status = kept(10, { at: AT, withheld: 0, unwritten: 0 });
		const page = render(MirrorSection);
		const line = await screen.findByTestId('settings-mirror-line');
		const at = (seconds: number) =>
			new Date(seconds * 1000).toLocaleTimeString('en', { hour: '2-digit', minute: '2-digit' });
		expect(line.textContent).toContain(at(AT));

		core.status = kept(10, { at: AT + 600, withheld: 0, unwritten: 0 });
		core.heard.get('mirror://synced')?.();
		await vi.waitFor(() => expect(line.textContent).toContain(at(AT + 600)));
		page.unmount();
		expect(core.heard.size, 'a closed page hears nothing').toBe(0);
	});

	test('choosing_a_folder_shows_it_and_a_refusal_is_named', async () => {
		core.chosen = kept(0, null);
		render(MirrorSection);
		await userEvent.click(await screen.findByTestId('settings-mirror-choose'));
		expect(await screen.findByText('/Users/u/Records')).toBeTruthy();
		expect(core.calls).toContain('mirror_choose');

		core.refusal = 'mirror_folder_imported';
		await userEvent.click(screen.getByTestId('settings-mirror-choose'));
		expect(await screen.findByText('settings.mirror.imported')).toBeTruthy();
	});

	test('stop_removes_the_files_and_says_so', async () => {
		core.status = kept(3412, { at: AT, withheld: 2, unwritten: 0 });
		core.stopped = { removed: 3410, left: 2 };
		render(MirrorSection);
		await userEvent.click(await screen.findByTestId('settings-mirror-stop'));
		expect(await screen.findByText('settings.mirror.stopped 3,410')).toBeTruthy();
		expect(screen.getByText('settings.mirror.left 2')).toBeTruthy();
		expect(await screen.findByText('settings.mirror.none')).toBeTruthy();
		expect(core.calls.filter((call) => call === 'mirror_stop')).toHaveLength(1);
	});

	test('a_store_build_without_the_copy_shows_its_absence_line_and_offers_no_folder', async () => {
		core.status = { available: false, root: null, files: 0, last: null };
		render(MirrorSection);
		expect(await screen.findByTestId('settings-mirror-store')).toBeTruthy();
		expect(screen.queryByTestId('settings-mirror-choose')).toBeNull();
		expect(screen.queryByTestId('settings-mirror-line')).toBeNull();
		expect(core.calls).toEqual(['mirror_status']);
	});

	test('copy_ends_the_store_sentence_names_what_is_absent', () => {
		const read = (path: string): string => readFileSync(new URL(path, import.meta.url), 'utf8');
		expect(read('../src-tauri/src/mirror.rs'), 'the sentence says the copy is off').toContain(
			'pub fn mirror_on_store() -> bool {\n    false\n}'
		);
		const direct = {
			en: ['direct download', 'copy of records as files'],
			de: ['direkt geladenen Ausgabe', 'Kopie der Einträge als Dateien'],
			es: ['descarga directa', 'copia de los registros como archivos'],
			fr: ['version téléchargée directement', 'copie des enregistrements en fichiers'],
			nl: ['versie die je direct downloadt', 'kopie van de records als bestanden']
		};
		const docs = read('../../docs/shell.md').replace(/\s+/g, ' ');
		for (const [locale, [where, what]] of Object.entries(direct)) {
			const catalog = JSON.parse(read(`../src/lib/i18n/${locale}.json`)) as Record<string, string>;
			const both = catalog['settings.privacy.storeOnly'] ?? '';
			const copy = catalog['settings.mirror.store'] ?? '';
			for (const sentence of [both, copy]) {
				expect(sentence, locale).toContain(where);
				expect(sentence, locale).toContain(what);
				expect(sentence, locale).not.toMatch(/App.Store/);
				if (locale === 'en') expect(docs).toContain(sentence);
			}
		}
	});

	test('a_store_build_with_the_copy_offers_the_folder', async () => {
		core.status = { available: true, root: null, files: 0, last: null };
		core.chosen = kept(0, null);
		render(MirrorSection);
		await userEvent.click(await screen.findByTestId('settings-mirror-choose'));
		expect(screen.queryByTestId('settings-mirror-store')).toBeNull();
		expect(core.calls).toContain('mirror_choose');
	});

	test('the_page_without_a_core_shows_nothing', async () => {
		vi.unstubAllGlobals();
		render(MirrorSection);
		await new Promise((resolve) => setTimeout(resolve, 20));
		expect(screen.queryByTestId('settings-mirror')).toBeNull();
	});
});
