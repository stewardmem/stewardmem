import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { beforeEach, expect, test, vi } from 'vitest';
import { cleanup, render, screen, waitFor } from '@testing-library/svelte';
import userEvent from '@testing-library/user-event';
import { shellRoot } from './fixtures';

const bridge = vi.hoisted(() => ({
	calls: [] as string[],
	asks: true,
	owned: true,
	outcome: { outcome: 'restarted', posture: 'app' },
	start: { state: 'alreadyRunning', base: 'http://127.0.0.1:28765', proven: true } as unknown,
	health: [] as unknown[],
	save: { status: 503, code: 'model_not_ready' }
}));

vi.hoisted(() => {
	vi.stubGlobal(
		'fetch',
		vi.fn(async (input: RequestInfo | URL) => {
			const url = new URL(input instanceof Request ? input.url : String(input));
			const answer = (body: unknown, status = 200) =>
				new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } });
			if (url.pathname === '/health/db') {
				bridge.calls.push(`health ${url.port}`);
				return answer(bridge.health.length > 1 ? bridge.health.shift() : bridge.health[0]);
			}
			const { status, code } = bridge.save;
			return answer({ error: { code, message: 'still loading: raw words' } }, status);
		})
	);
});

vi.mock('@tauri-apps/api/core', () => ({
	invoke: vi.fn(async (command: string) => {
		bridge.calls.push(command);
		if (command === 'search_model_status') {
			return { asks: bridge.asks, owned: bridge.owned, bytes: 130_703_808, host: 'huggingface.co' };
		}
		if (command === 'search_model_download') return bridge.outcome;
		if (command === 'kernel_start') return bridge.start;
		if (command === 'kernel_proven') return true;
		return command === 'kernel_token' ? 'a-bearer' : null;
	})
}));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}) }));

import Notice from '../src/lib/components/SearchModelNotice.svelte';
import Section from '../src/lib/components/settings/model-section.svelte';
import { approveProposal } from '../src/lib/api/approve.js';
import { fetchModelState } from '../src/lib/api/kernel-facts.js';
import { proposeMemory } from '../src/lib/api/propose.js';
import { programs } from '../src/lib/shell/programs.svelte.js';
import { searchModel } from '../src/lib/shell/search-model.svelte.js';

const WITHHELD = 'embedder load failed: model_download_not_allowed: BRAIN_MODEL_DOWNLOAD is off';
const sent = (command: string) => bridge.calls.filter((call) => call === command).length;

beforeEach(() => {
	cleanup();
	Object.assign(searchModel, { open: false, failed: false, asked: false, status: null });
	vi.stubGlobal('__TAURI_INTERNALS__', {});
	bridge.calls.length = 0;
	bridge.asks = true;
	bridge.owned = true;
	bridge.outcome = { outcome: 'restarted', posture: 'app' };
	bridge.health = [{ model_state: 'failed', model: 'potion', model_error: WITHHELD }];
	bridge.save = { status: 503, code: 'model_not_ready' };
});

test('the_question_says_what_comes_from_where_and_what_waits_for_it', async () => {
	render(Notice);
	await searchModel.ask();
	const text = (await screen.findByRole('dialog')).textContent;
	for (const words of ['131 MB', 'huggingface.co', 'one time', 'network address', 'none of your records']) {
		expect(text).toContain(words);
	}
	expect(text).toContain('search uses words only and new records cannot be saved');
	expect(sent('search_model_download')).toBe(0);
	for (const locale of ['de', 'en', 'es', 'fr', 'nl']) {
		const said = JSON.parse(readFileSync(join(shellRoot, `src/lib/i18n/${locale}.json`), 'utf8'));
		expect(said['search.ask.body'], locale).toContain('{size}');
		expect(said['search.ask.body'], locale).toContain('{host}');
		expect(said['search.ask.body'], locale).not.toMatch(/\d/);
	}
});

test('not_now_sends_nothing_and_is_not_asked_again', async () => {
	render(Notice);
	await searchModel.ask();
	await userEvent.setup().click(await screen.findByTestId('search-model-later'));
	await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
	await searchModel.ask();
	expect(searchModel.open).toBe(false);
	expect(sent('search_model_download')).toBe(0);
});

test('yes_downloads_without_a_second_question_and_follows_the_new_kernel', async () => {
	render(Notice);
	await searchModel.ask();
	bridge.asks = false;
	await userEvent.setup().click(await screen.findByTestId('search-model-yes'));
	await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
	expect([sent('search_model_download'), sent('kernel_start')]).toEqual([1, 1]);
	await fetchModelState();
	expect(bridge.calls).toContain('health 28765');
});

test('a_service_is_not_started_by_the_page', async () => {
	bridge.outcome = { outcome: 'restarted', posture: 'service' };
	await searchModel.download();
	expect([searchModel.failed, sent('kernel_start')]).toEqual([false, 0]);
});

test('a_restart_that_fails_is_said_and_can_be_tried_again', async () => {
	render(Notice);
	await searchModel.ask();
	bridge.outcome = { outcome: 'failed', posture: 'app' };
	const user = userEvent.setup();
	await user.click(await screen.findByTestId('search-model-yes'));
	expect((await screen.findByTestId('search-model-failed')).textContent).toContain('Try again');
	bridge.outcome = { outcome: 'restarted', posture: 'app' };
	await user.click(screen.getByTestId('search-model-yes'));
	await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
	expect(sent('search_model_download')).toBe(2);
});

test('nobody_is_asked_when_there_is_nothing_to_ask', async () => {
	render(Notice);
	bridge.asks = false;
	await searchModel.ask();
	expect(screen.queryByRole('dialog')).toBeNull();
});

test('the_question_waits_for_the_notice_about_a_refused_program', async () => {
	render(Notice);
	programs.open = true;
	await searchModel.ask();
	expect(screen.queryByRole('dialog')).toBeNull();
	programs.open = false;
	expect(await screen.findByRole('dialog')).toBeTruthy();
});

test('settings_keeps_the_button_and_shows_the_download_to_its_end', async () => {
	render(Section);
	const button = await screen.findByTestId('settings-model-download');
	const said = () => screen.getByTestId('settings-model-state').textContent;
	expect(said()).toContain('Not downloaded');
	expect(screen.getByTestId('settings-model-terms').textContent).toContain('131 MB');
	expect(document.body.textContent).not.toContain('model_download_not_allowed');
	expect(document.body.textContent).not.toContain('Recall works');
	bridge.health = [
		{ model_state: 'loading', model: 'potion' },
		{ model_state: 'ready', model: 'potion' }
	];
	await userEvent.setup().click(button);
	await waitFor(() => expect(said()).toContain('Downloading potion'));
	expect(document.body.textContent).not.toContain('Recall works');
	await waitFor(() => expect(said()).toContain('potion: ready'), { timeout: 4000 });
	expect(document.body.textContent).toContain('Recall works');
	expect(screen.queryByTestId('settings-model-download')).toBeNull();
});

test('settings_says_downloading_only_when_the_kernel_said_so', async () => {
	const said = () => screen.getByTestId('settings-model-state').textContent;
	bridge.health = [{}, { model_state: 'loading', model: 'potion' }];
	render(Section);
	const before = said();
	await waitFor(() => expect(bridge.calls).toContain('health 28765'));
	const unanswered = said();
	expect([before, unanswered].map((line) => line?.trim())).toEqual(Array(2).fill('Checking the local kernel…'));
	await waitFor(() => expect(said()).toContain('Downloading potion'), { timeout: 4000 });
	bridge.health = [{}, { model_state: 'ready', model: 'potion' }];
	const asked = bridge.calls.length;
	await waitFor(() => expect(bridge.calls.length).toBeGreaterThan(asked), { timeout: 4000 });
	expect(said()).toContain('Downloading potion');
	await waitFor(() => expect(said()).toContain('potion: ready'), { timeout: 4000 });
}, 15_000);

test('a_download_that_broke_off_has_the_same_button_and_a_foreign_kernel_has_none', async () => {
	bridge.health = [{ model_state: 'failed', model: 'potion', model_error: 'the line went dead' }];
	render(Section);
	await userEvent.setup().click(await screen.findByTestId('settings-model-download'));
	await waitFor(() => expect(sent('search_model_download')).toBe(1));
	expect((await screen.findByTestId('settings-model-state')).textContent).toBeTruthy();
	cleanup();
	bridge.owned = false;
	render(Section);
	await screen.findByRole('alert');
	expect(screen.queryByTestId('settings-model-download')).toBeNull();
});

test('a_refused_save_or_approval_names_the_missing_model', async () => {
	expect(await proposeMemory('Plant the beans.', 'fact')).toEqual({ kind: 'notReady' });
	expect(await approveProposal(4, 'ab')).toEqual({ kind: 'notReady' });
	bridge.save = { status: 503, code: 'something_else' };
	expect((await proposeMemory('Plant the beans.', 'fact')).kind).toBe('refused');
	expect((await approveProposal(4, 'ab')).kind).toBe('refused');
});
