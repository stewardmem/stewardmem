import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import { cleanup, render, screen, waitFor } from '@testing-library/svelte';
import userEvent from '@testing-library/user-event';

type Settings = { intents: boolean; find: boolean; text: boolean; full_answers: boolean };
type Status = { settings: Settings; records: number; full: boolean; owed: boolean };

const FIRST: Settings = { intents: true, find: true, text: false, full_answers: false };

const core = vi.hoisted(() => ({
	status: null as Status | null,
	sent: [] as Settings[],
	refusal: null as string | null,
	saves: true
}));

vi.mock('@tauri-apps/api/core', () => ({
	invoke: vi.fn(async (command: string, args?: { settings: Settings }) => {
		if (command === 'surface_status' && core.status) return core.status;
		if (command === 'surface_set' && core.status && args) {
			core.sent.push(args.settings);
			if (core.saves) core.status = { ...core.status, settings: args.settings };
			if (core.refusal) throw core.refusal;
			return core.status;
		}
		throw new Error(`unexpected command ${command}`);
	})
}));

vi.mock('$paraglide/messages.js', () => {
	const table = new Proxy(
		{},
		{
			get: (_t, key: string) => (params?: Record<string, unknown>) =>
				params ? `${key} ${Object.values(params).join(' ')}` : key
		}
	);
	return { m: table };
});

import SystemSurfacesSection from '../src/lib/components/settings/system-surfaces-section.svelte';

const NAMES = ['intents', 'find', 'text', 'full'] as const;
const toggle = (name: (typeof NAMES)[number]) =>
	screen.getByRole<HTMLInputElement>('switch', { name: `settings.surfaces.${name}` });
const shown = () => NAMES.map((name) => toggle(name).checked);
const line = () => screen.getByTestId('settings-surfaces-line').textContent?.trim();

async function open(status: Partial<Status> = {}): Promise<void> {
	core.status = { settings: FIRST, records: 3412, full: false, owed: false, ...status };
	render(SystemSurfacesSection);
	await screen.findByTestId('settings-surfaces');
}

beforeEach(() => {
	vi.stubGlobal('__TAURI_INTERNALS__', {});
	core.status = null;
	core.sent.length = 0;
	core.refusal = null;
	core.saves = true;
});

afterEach(() => {
	cleanup();
	vi.useRealTimers();
});

describe('Siri & Spotlight', () => {
	test('the_five_controls_say_what_is_on_and_how_much_is_in_the_index', async () => {
		await open();
		expect(shown()).toEqual([true, true, false, false]);
		for (const name of NAMES) {
			const hint = document.getElementById(toggle(name).getAttribute('aria-describedby') ?? '');
			expect(hint?.textContent, name).toBe(`settings.surfaces.${name}.hint`);
		}
		expect(line()).toBe('settings.surfaces.line 3,412');
		cleanup();
		await open({ full: true });
		expect(line()).toBe('settings.surfaces.limited');
	});

	test('a_key_that_is_not_withdrawn_yet_is_said_until_it_is', async () => {
		await open();
		expect(screen.queryByTestId('settings-surfaces-owed')).toBeNull();
		cleanup();
		await open({ owed: true });
		expect(screen.getByTestId('settings-surfaces-owed').textContent).toBe('settings.surfaces.owed');
	});

	test('each_switch_changes_its_own_setting_and_no_other', async () => {
		await open();
		const keys = ['intents', 'find', 'text', 'full_answers'] as const;
		let expected = FIRST;
		for (const [at, name] of NAMES.entries()) {
			const key = keys[at] ?? 'find';
			expected = { ...expected, [key]: !expected[key] };
			await userEvent.click(toggle(name));
			await waitFor(() => expect(core.sent.at(-1)).toEqual(expected));
			await waitFor(() => expect(toggle(name).disabled).toBe(false));
		}
		expect(shown()).toEqual([false, false, true, true]);
	});

	test('a_refused_switch_goes_back_and_the_reason_is_named', async () => {
		await open();
		core.refusal = 'surface_token_unreadable';
		core.saves = false;
		await userEvent.click(toggle('text'));
		expect(await screen.findByText('settings.grants.refused surface_token_unreadable')).toBeTruthy();
		expect(shown()).toEqual([true, true, false, false]);

		core.saves = true;
		core.refusal = 'spotlight_unavailable';
		await userEvent.click(toggle('find'));
		expect(await screen.findByText('settings.grants.refused spotlight_unavailable')).toBeTruthy();
		await waitFor(() => expect(shown()).toEqual([true, false, false, false]));

		core.status = null;
		await userEvent.click(toggle('text'));
		await waitFor(() => expect(toggle('text').disabled).toBe(false));
		expect(shown()).toEqual([true, false, false, false]);
	});

	test('the_line_follows_the_index_while_the_page_is_open', async () => {
		vi.useFakeTimers({ shouldAdvanceTime: true });
		await open({ records: 0 });
		core.status = { settings: FIRST, records: 50, full: false, owed: false };
		await vi.advanceTimersByTimeAsync(5_000);
		await waitFor(() => expect(line()).toBe('settings.surfaces.line 50'));
	});

	test('the_page_without_a_core_shows_nothing', async () => {
		vi.unstubAllGlobals();
		render(SystemSurfacesSection);
		await new Promise((resolve) => setTimeout(resolve, 20));
		expect(screen.queryByTestId('settings-surfaces')).toBeNull();
	});
});
