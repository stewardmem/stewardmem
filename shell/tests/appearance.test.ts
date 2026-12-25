import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { contrast, readTheme, toSrgb, tokens, type Palette, type Rgb } from '../src/lib/appearance/theme';
import * as store from '../src/lib/appearance/appearance.svelte';
import AppearanceSection from '../src/lib/components/settings/appearance-section.svelte';

/**
 * Settings → Appearance: the iTerm2 reader, the contrast floor, and the pane
 * wired to the store and the core. The core is stubbed at the invoke seam
 * only; colour conversions are checked against AppKit's own answers.
 */

const INVOKED: Array<[string, unknown]> = [];

vi.mock('@tauri-apps/api/core', () => ({
	invoke: vi.fn(async (command: string, args?: unknown) => {
		INVOKED.push([command, args]);
		if (command === 'font_families') return { all: ['Helvetica', 'Menlo'], fixed: ['Menlo'] };
		if (command === 'set_appearance') return null;
		throw new Error(`unexpected invoke: ${command}`);
	})
}));
vi.mock('$paraglide/messages.js', () => ({
	m: new Proxy({}, { get: (_t, key: string) => () => key })
}));

// ── the file format ─────────────────────────────────────────────────────

const entry = (key: string, [r, g, b]: Rgb, space?: string) =>
	`<key>${key}</key><dict>${space ? `<key>Color Space</key><string>${space}</string>` : ''}` +
	`<key>Blue Component</key><real>${b}</real><key>Green Component</key><real>${g}</real>` +
	`<key>Red Component</key><real>${r}</real><key>Alpha Component</key><integer>1</integer></dict>`;

function file(bg: Rgb, fg: Rgb, { space = 'sRGB', suffix = '', skip = -1 } = {}): string {
	const ansi = Array.from({ length: 16 }, (_, i) =>
		i === skip ? '' : entry(`Ansi ${i} Color${suffix}`, [i / 20, 0.5, 0.5], space)
	).join('');
	return (
		entry(`Background Color${suffix}`, bg, space) + entry(`Foreground Color${suffix}`, fg, space) + ansi
	);
}
const plist = (body: string) =>
	`<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict>${body}</dict></plist>`;

const near = (got: Rgb, want: Rgb) => got.forEach((c, i) => expect(c).toBeCloseTo(want[i]!, 3));

describe('the .itermcolors reader', () => {
	test('colours_convert_to_srgb_as_appkit_converts_them', () => {
		// AppKit's answers on macOS 27.3 (NSColor → extendedSRGB).
		near(toSrgb([0, 0, 0.733333], 'Calibrated'), [0.009637, 0.145762, 0.782155]);
		near(toSrgb([0.2, 0.6, 0.9], 'Calibrated'), [0.240293, 0.669685, 0.920811]);
		near(toSrgb([0.2, 0.6, 0.9], undefined), [0.240293, 0.669685, 0.920811]);
		near(toSrgb([1, 0, 0], 'P3'), [1.093091, -0.22684, -0.15008]);
		near(toSrgb([0.2, 0.6, 0.9], 'P3'), [-0.193559, 0.610191, 0.925624]);
		near(toSrgb([0.2, 0.6, 0.9], 'sRGB'), [0.2, 0.6, 0.9]);
	});

	test('a_dark_file_becomes_a_dark_theme_and_a_light_one_a_light_theme', () => {
		const dark = readTheme(plist(file([0.1, 0.1, 0.1], [0.9, 0.9, 0.9])), 'Night');
		expect(dark?.name).toBe('Night');
		expect(dark?.dark?.ansi).toHaveLength(16);
		expect(dark?.light).toBeUndefined();
		const light = readTheme(plist(file([1, 1, 1], [0.1, 0.1, 0.1], { space: 'P3' })), 'Day');
		expect(light?.light).toBeDefined();
		expect(light?.dark).toBeUndefined();
	});

	test('a_file_with_light_and_dark_colours_gives_one_theme_with_both', () => {
		const body =
			file([1, 1, 1], [0, 0, 0], { suffix: ' (Light)' }) +
			file([0.08, 0.08, 0.08], [0.95, 0.95, 0.95], { suffix: ' (Dark)' }) +
			file([0.08, 0.08, 0.08], [0.95, 0.95, 0.95]);
		const theme = readTheme(plist(body), 'Both');
		near(theme!.light!.bg, [1, 1, 1]);
		near(theme!.dark!.bg, [0.08, 0.08, 0.08]);
	});

	test('anything_else_is_refused', () => {
		expect(readTheme('bplist00\u0000\u0001', 'x')).toBeNull();
		expect(readTheme('<html><body>hi</body></html>', 'x')).toBeNull();
		expect(readTheme(plist('<key>Name</key><string>x</string>'), 'x')).toBeNull();
		expect(readTheme(plist(file([0, 0, 0], [1, 1, 1], { skip: 7 })), 'x')).toBeNull();
	});
});

// ── the contrast floor ──────────────────────────────────────────────────

const hex = (h: string): Rgb => [0, 2, 4].map((i) => parseInt(h.slice(i, i + 2), 16) / 255) as unknown as Rgb;
const parse = (css: string): Rgb => css.slice('color(srgb '.length, -1).split(' ').map(Number) as unknown as Rgb;
// Solarized: soft by design (its body text is 4.1:1 on the dark ground).
const solarized = (bg: string, fg: string): Palette => ({
	bg: hex(bg),
	fg: hex(fg),
	ansi: ['073642', 'dc322f', '859900', 'b58900', '268bd2', 'd33682', '2aa198', 'eee8d5',
		'002b36', 'cb4b16', '586e75', '657b83', '839496', '6c71c4', '93a1a1', 'fdf6e3'].map(hex)
});

describe('a theme on the app', () => {
	test.each([
		['dark', solarized('002b36', '839496')],
		['light', solarized('fdf6e3', '657b83')]
	])('every_text_token_reads_at_4_5_and_every_cue_at_3_on_%s', (_side, palette) => {
		const set = tokens(palette);
		for (const key of ['--text', '--text-muted', '--brand', '--error', '--code-keyword', '--code-string',
			'--code-number', '--code-title', '--code-type', '--code-comment', '--code-deletion']) {
			expect(contrast(parse(set[key]!), palette.bg), key).toBeGreaterThanOrEqual(4.5);
		}
		for (const key of ['--accent', '--input-border', '--ok', '--warn-border']) {
			expect(contrast(parse(set[key]!), palette.bg), key).toBeGreaterThanOrEqual(3);
		}
		expect(set['color-scheme']).toBe(_side);
	});
});

// ── the pane, wired ─────────────────────────────────────────────────────

let dark = false;
const listeners = new Set<() => void>();

beforeEach(() => {
	INVOKED.length = 0;
	dark = false;
	window.localStorage.clear();
	window.matchMedia = ((query: string) => ({
		get matches() {
			return query.includes('dark') && dark;
		},
		addEventListener: (_: string, fn: () => void) => listeners.add(fn),
		removeEventListener: (_: string, fn: () => void) => listeners.delete(fn)
	})) as unknown as typeof window.matchMedia;
	(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
	document.documentElement.dataset.platform = 'macos';
	document.documentElement.dataset.tauri = 'true';
	// Back to the defaults through the store's own acts.
	for (const theme of store.appearance.themes) store.removeTheme(theme.name);
	store.setTheme(null);
	store.setFont(null);
	store.setCodeFont(null);
	store.setSize(store.DEFAULT_SIZE);
	if (store.appearance.mode !== 'auto') store.setMode('auto');
	INVOKED.length = 0;
	window.localStorage.clear();
	document.documentElement.removeAttribute('style');
});

afterEach(() => {
	document.documentElement.removeAttribute('style');
	delete document.documentElement.dataset.platform;
	delete document.documentElement.dataset.tauri;
	delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
	listeners.clear();
});

async function pane() {
	render(AppearanceSection);
	await waitFor(() => expect(INVOKED.map(([c]) => c)).toContain('font_families'));
}
const style = () => document.documentElement.style;
const pick = (id: string, value: string) =>
	fireEvent.change(Object.assign(document.getElementById(id) as HTMLSelectElement, { value }));

describe('Settings → Appearance', () => {
	test('labels_and_pop_ups_only_and_the_defaults_change_nothing', async () => {
		await pane();
		const group = screen.getByTestId('settings-appearance');
		expect(group.querySelectorAll('select')).toHaveLength(5);
		expect(group.querySelectorAll('p')).toHaveLength(0);
		expect(style().cssText).toBe('');
	});

	test('light_or_dark_is_the_apps_own_appearance', async () => {
		await pane();
		await pick('appearance-mode', 'dark');
		await waitFor(() => expect(INVOKED).toContainEqual(['set_appearance', { mode: 'dark' }]));
		expect(JSON.parse(window.localStorage.getItem('stewardmem.appearance')!).mode).toBe('dark');
	});

	test('fonts_and_size_land_on_the_root_and_return_to_the_system_ones', async () => {
		await pane();
		await waitFor(() => expect(document.querySelector('option[value="Menlo"]')).not.toBeNull());
		await pick('appearance-font', 'Helvetica');
		await pick('appearance-code-font', 'Menlo');
		await pick('appearance-size', '15');
		expect(style().fontFamily).toBe('Helvetica, system-ui');
		expect(style().getPropertyValue('--font-sans')).toBe('"Helvetica", system-ui');
		expect(style().getPropertyValue('--font-mono')).toBe('"Menlo", ui-monospace, monospace');
		expect(style().getPropertyValue('--ui-size')).toBe('15px');
		await pick('appearance-font', '');
		await pick('appearance-code-font', '');
		await pick('appearance-size', '14');
		expect(style().cssText).toBe('');
	});

	test('the_default_is_claudes_14_and_an_old_stored_13_reads_as_it', async () => {
		expect(store.DEFAULT_SIZE).toBe(14);
		// Every save now names its version, so a 13 saved today is a choice.
		store.setSize(13);
		expect(JSON.parse(window.localStorage.getItem('stewardmem.appearance')!)).toMatchObject({ v: 2, size: 13 });
		const fresh = async (stored: object) => {
			window.localStorage.setItem('stewardmem.appearance', JSON.stringify(stored));
			vi.resetModules();
			return (await import('../src/lib/appearance/appearance.svelte')).appearance;
		};
		// Before version 2 any save wrote 13 with it: that reads as the default.
		const before = await fresh({ mode: 'dark', size: 13 });
		expect(before.size).toBe(14);
		expect(before.mode).toBe('dark');
		expect((await fresh({ v: 2, size: 13 })).size).toBe(13);
		expect((await fresh({ size: 15 })).size).toBe(15);
	});

	test('the_view_menu_steps_the_size_within_its_range', () => {
		store.stepSize('bigger');
		expect(store.appearance.size).toBe(15);
		for (let i = 0; i < 10; i++) store.stepSize('bigger');
		expect(store.appearance.size).toBe(18);
		store.stepSize('normal');
		expect(style().getPropertyValue('--ui-size')).toBe('');
	});

	test('an_imported_theme_is_chosen_follows_light_and_dark_and_can_be_removed', async () => {
		await pane();
		const body =
			file([1, 1, 1], [0, 0, 0], { suffix: ' (Light)' }) +
			file([0.08, 0.08, 0.08], [0.95, 0.95, 0.95], { suffix: ' (Dark)' });
		const input = screen.getByTestId('appearance-file') as HTMLInputElement;
		Object.defineProperty(input, 'files', { value: [new File([plist(body)], 'Both.itermcolors')], configurable: true });
		await fireEvent.change(input);
		await waitFor(() => expect((document.getElementById('appearance-theme') as HTMLSelectElement).value).toBe('Both'));
		expect(style().getPropertyValue('--bg')).toBe('color(srgb 1 1 1)');
		dark = true;
		listeners.forEach((fn) => fn());
		expect(style().getPropertyValue('--bg')).toBe('color(srgb 0.08 0.08 0.08)');
		await fireEvent.click(screen.getByLabelText('settings.appearance.remove'));
		expect(style().getPropertyValue('--bg')).toBe('');
		expect(document.querySelector('option[value="Both"]')).toBeNull();
		// With no theme left, nothing listens for light and dark.
		expect(listeners.size).toBe(0);
	});

	test('a_dark_only_theme_brings_the_app_to_dark', async () => {
		const night = new File([plist(file([0.1, 0.1, 0.1], [0.9, 0.9, 0.9]))], 'Night.itermcolors');
		expect(await store.importTheme(night)).toBe(true);
		await waitFor(() => expect(INVOKED).toContainEqual(['set_appearance', { mode: 'dark' }]));
	});

	test('a_wrong_file_is_named_and_nothing_changes', async () => {
		await pane();
		const input = screen.getByTestId('appearance-file') as HTMLInputElement;
		Object.defineProperty(input, 'files', { value: [new File(['hello'], 'notes.txt')], configurable: true });
		await fireEvent.change(input);
		expect(await screen.findByRole('alert')).toBeTruthy();
		expect(style().cssText).toBe('');
	});

	test('import_is_offered_in_every_edition_and_a_browser_has_no_text_size', async () => {
		// The store edition reads a picked file under its read-only
		// user-selected entitlement (2026-12-17), so nothing asks the channel.
		await pane();
		expect(screen.getByTestId('appearance-import')).toBeTruthy();
		expect(INVOKED.map(([c]) => c)).not.toContain('build_channel');
		cleanup();
		delete document.documentElement.dataset.tauri;
		await pane();
		expect(document.getElementById('appearance-size')).toBeNull();
	});

	test('a_damaged_store_falls_back_to_the_defaults', async () => {
		window.localStorage.setItem('stewardmem.appearance', '{"mode":"purple","size":99,"themes":[{"name":1}],"theme":"x"}');
		vi.resetModules();
		const fresh = await import('../src/lib/appearance/appearance.svelte');
		const loaded = fresh.appearance;
		expect([loaded.mode, loaded.size, loaded.theme, loaded.themes.length]).toEqual(['auto', 14, null, 0]);
		window.localStorage.setItem('stewardmem.appearance', '{"mode":"dark","size":15,"font":"Menlo"}');
		vi.resetModules();
		const kept = (await import('../src/lib/appearance/appearance.svelte')).appearance;
		expect([kept.mode, kept.size, kept.font]).toEqual(['dark', 15, 'Menlo']);

	});
});
