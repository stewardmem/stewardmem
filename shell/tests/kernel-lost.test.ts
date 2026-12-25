import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { armBearer, dropBearer } from '../src/lib/api/bootstrap';
import { client } from '../src/lib/api/client';
import { hasBearer } from '../src/lib/api/token';
import en from '../src/lib/i18n/en.json';
import { menuBar } from '../src/lib/shell/menu-bar.svelte';
import { stopTalk, talk } from '../src/lib/shell/talk.svelte';
import { shellRoot } from './fixtures';
import ChatHost from './GatedChatHost.svelte';
import PartsHost from './GatedPartsHost.svelte';
import Host from './KernelGateHost.svelte';

const TOKEN = 'the-page-bearer';
const EXIT = 'signal: 9 (SIGKILL)';

const wire = vi.hoisted(() => {
	const sent = vi.fn(
		async (_: Request) => new Response('[]', { headers: { 'content-type': 'application/json' } })
	);
	globalThis.fetch = sent as unknown as typeof fetch;
	return sent;
});

const core = vi.hoisted(() => ({
	status: {} as Record<string, unknown>,
	start: (async () => ({})) as () => Promise<Record<string, unknown>>,
	token: (async () => null) as () => Promise<string | null>,
	posture: {} as Record<string, unknown>,
	answers: {} as Record<string, unknown>,
	calls: [] as string[],
	heard: new Map<string, (event: { payload: unknown }) => void>()
}));

vi.mock('@tauri-apps/api/core', () => ({
	invoke: vi.fn(async (command: string) => {
		core.calls.push(command);
		if (command === 'kernel_status') return core.status;
		if (command === 'kernel_start') return core.start();
		if (command === 'kernel_token') return core.token();
		if (command === 'kernel_proven') return true;
		if (command === 'kernel_wire_status') return { kind: 'unreachable' };
		if (command === 'build_channel') return 'direct';
		if (command === 'service_posture') return core.posture;
		if (command in core.answers) return core.answers[command];
		throw new Error(`unexpected command ${command}`);
	})
}));

vi.mock('@tauri-apps/api/event', () => ({
	listen: vi.fn(async (name: string, heard: (event: { payload: unknown }) => void) => {
		core.heard.set(name, heard);
		return () => core.heard.delete(name);
	})
}));

const app = vi.hoisted(() => ({ goto: vi.fn() }));
vi.mock('$app/navigation', () => ({ goto: app.goto }));
vi.mock('$app/paths', () => ({ resolve: (path: string) => path }));
vi.mock('$app/state', () => ({ page: { url: new URL('http://127.0.0.1/'), params: {} } }));

const ready = { state: 'ready', consentGranted: true, proven: true };
const gone = { state: 'notRunning', consentGranted: true };

beforeEach(() => {
	dropBearer();
	armBearer();
	(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
	core.status = ready;
	core.start = async () => ({ state: 'started', consentGranted: true, pid: 7 });
	core.token = async () => TOKEN;
	core.posture = { posture: 'app', url: null, chosen: true };
	core.answers = {};
	core.calls = [];
	app.goto.mockClear();
	core.heard.clear();
});

afterEach(() => {
	sessionStorage.clear();
	delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
});

async function open(draw: () => unknown = () => render(Host)) {
	draw();
	await waitFor(() => expect(core.heard.has('kernel://lost')).toBe(true));
	const read = async (): Promise<string | null> => {
		wire.mockClear();
		const fault = await client.GET('/proposals').then(
			() => null,
			(error) => (error as { fault: string }).fault
		);
		if (fault !== null) return fault;
		return wire.mock.calls[0]?.[0].headers.get('Authorization') ?? null;
	};
	return { read, lose: () => core.heard.get('kernel://lost')?.({ payload: EXIT }) };
}

const opened = () => screen.findByTestId('host-content');
const retry = async () =>
	userEvent.click(await screen.findByRole('button', { name: en['gate.refused.retry'] }));

const composer = () => screen.getByTestId('chat-composer') as HTMLTextAreaElement;
const behind = (element: Element) => element.closest<HTMLElement>('[hidden]')?.inert ?? false;
const palette = () => document.querySelector('[data-slot="command-input"]');

async function openChat() {
	const page = await open(() => render(ChatHost));
	await screen.findByTestId('chat-composer');
	return page;
}

test('a_lost_kernel_drops_the_bearer', async () => {
	const page = await open();
	await opened();
	expect(await page.read()).toBe(`Bearer ${TOKEN}`);

	core.calls = [];
	page.lose();
	expect(hasBearer()).toBe(false);
	expect((await screen.findByRole('alert')).textContent).toBe(en['gate.refused.kernelLost']);
	expect(screen.getByRole('heading').textContent?.trim()).toBe(en['gate.lost.heading']);
	screen.getByText(EXIT);
	expect(behind(screen.getByTestId('host-content'))).toBe(true);

	for (let round = 0; round < 2; round += 1) {
		expect(await page.read()).toBe('unreachable');
		expect(wire).not.toHaveBeenCalled();
	}
	expect(hasBearer()).toBe(false);
	expect(core.calls).toEqual(['kernel_wire_status', 'kernel_wire_status']);
});

test('a_reported_start_arms_the_page_again', async () => {
	const page = await open();
	await opened();
	page.lose();
	core.status = gone;
	core.start = async () => ({ state: 'refused', kind: 'spawnFailed', consentGranted: true });
	await retry();
	await screen.findByText(en['gate.refused.spawnFailed']);
	expect(await page.read()).toBe('unreachable');
	expect(core.calls).not.toContain('kernel_token');

	core.start = async () => ({ state: 'started', consentGranted: true, pid: 8 });
	await retry();
	await opened();
	expect(await page.read()).toBe(`Bearer ${TOKEN}`);
});

test('a_kernel_found_running_after_a_loss_arms_the_page_too', async () => {
	const page = await open();
	await opened();
	await page.read();
	page.lose();
	await retry();
	await opened();
	expect(await page.read()).toBe(`Bearer ${TOKEN}`);
});

test('text_not_yet_sent_is_there_again_after_retry', async () => {
	const page = await openChat();
	const typed = composer();
	await userEvent.type(typed, 'half a thought');
	expect(behind(typed)).toBe(false);

	page.lose();
	const stopped = await screen.findByTestId('kernel-refusal');
	expect(composer(), 'the page is still there').toBe(typed);
	expect(behind(typed)).toBe(true);
	expect(screen.queryByRole('textbox'), 'a screen reader does not find it').toBeNull();
	expect(document.activeElement, 'the keyboard is with the stopped screen').toBe(stopped);
	expect(behind(stopped)).toBe(false);

	core.status = gone;
	core.start = async () => ({ state: 'refused', kind: 'spawnFailed', consentGranted: true });
	await retry();
	await screen.findByText(en['gate.refused.spawnFailed']);
	expect(composer(), 'a failed Retry keeps it too').toBe(typed);
	expect(behind(typed)).toBe(true);
	expect(document.activeElement).toBe(screen.getByTestId('kernel-refusal'));

	core.start = async () => ({ state: 'started', consentGranted: true, pid: 8 });
	await retry();
	await waitFor(() => expect(behind(typed)).toBe(false));
	expect(screen.queryByTestId('kernel-refusal')).toBeNull();
	expect(composer()).toBe(typed);
	expect(typed.value).toBe('half a thought');
	await waitFor(() => expect(document.activeElement).toBe(typed));
});

test('text_not_yet_sent_is_there_again_after_the_window_loads_anew', async () => {
	const page = await openChat();
	await userEvent.type(composer(), 'half a thought');
	expect(JSON.stringify(sessionStorage), 'only a stopped page writes it down').not.toContain('half a thought');
	page.lose();
	await screen.findByTestId('kernel-refusal');
	core.posture = { posture: 'external', url: 'http://127.0.0.1:9911', chosen: true };
	await retry();
	await waitFor(() => expect(sessionStorage.getItem('shell.apiBase')).toBe('http://127.0.0.1:9911'));

	cleanup();
	core.posture = { posture: 'app', url: null, chosen: true };
	await openChat();
	expect(composer().value).toBe('half a thought');
	expect(JSON.stringify(sessionStorage), 'and it is not left behind').not.toContain('half a thought');
	cleanup();
	await openChat();
	expect(composer().value).toBe('');
});

test('a_page_behind_the_stopped_screen_sends_nothing_and_answers_no_key', async () => {
	const page = await openChat();
	await userEvent.type(composer(), 'half a thought');
	await waitFor(() => expect(wire).toHaveBeenCalled());
	page.lose();
	await screen.findByTestId('kernel-refusal');
	await waitFor(() => expect(core.calls).toContain('talk_stop'));
	wire.mockClear();
	core.calls = [];

	await fireEvent.keyDown(composer(), { key: 'Enter', metaKey: true });
	await fireEvent.submit(composer().closest('form') as HTMLFormElement);
	await fireEvent.keyDown(window, { key: 'k', metaKey: true });
	await fireEvent.focus(window);
	core.heard.get('settings://open')?.({ payload: null });
	expect(await page.read()).toBe('unreachable');

	expect(wire).not.toHaveBeenCalled();
	expect(core.calls, 'only the read above reached the core').toEqual(['kernel_wire_status']);
	expect(app.goto).not.toHaveBeenCalled();
	expect(composer().value).toBe('half a thought');
	expect(screen.queryAllByTestId('chat-turn')).toEqual([]);

	await retry();
	await waitFor(() => expect(behind(composer())).toBe(false));
	expect(palette(), 'the shortcut was not kept for later').toBeNull();
	expect(composer().value).toBe('half a thought');
	await waitFor(() => expect(wire, 'the frame reads its facts again').toHaveBeenCalled());
});

test('a_dialog_left_open_does_not_cover_the_stopped_screen', async () => {
	const page = await openChat();
	await fireEvent.keyDown(window, { key: 'k', metaKey: true });
	await waitFor(() => expect(palette()).not.toBeNull());
	await waitFor(() => expect(document.body.style.pointerEvents).toBe('none'));

	page.lose();
	const stopped = await screen.findByTestId('kernel-refusal');
	await waitFor(() => expect(palette()).toBeNull());
	await waitFor(() => expect(document.body.style.pointerEvents).toBe(''));
	expect(stopped.closest('[aria-hidden="true"]')).toBeNull();
	within(stopped).getByRole('button', { name: en['gate.refused.retry'] });

	await retry();
	await waitFor(() => expect(palette()).not.toBeNull());
	await userEvent.keyboard('{Escape}');
	await waitFor(() => expect(palette()).toBeNull());
});

test('a_question_left_open_waits_with_the_page', async () => {
	const page = await open(() => render(PartsHost, { asking: true }));
	await screen.findByRole('dialog');
	page.lose();
	await screen.findByTestId('kernel-refusal');
	await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
	await retry();
	await screen.findByRole('dialog');
});

test('an_answer_being_read_aloud_stops_when_the_kernel_is_lost', async () => {
	core.answers = { speak: true, is_speaking: true };
	const page = await open(() => render(PartsHost));
	await userEvent.click(await screen.findByTestId('chat-read'));
	await waitFor(() => expect(core.calls).toContain('is_speaking'));
	expect(core.calls).not.toContain('stop_speaking');
	page.lose();
	await waitFor(() => expect(core.calls).toContain('stop_speaking'));
});

test('the_word_about_the_menu_bar_still_shows_over_the_stopped_screen', async () => {
	const page = await openChat();
	page.lose();
	await screen.findByTestId('kernel-refusal');
	menuBar.open = true;
	await screen.findByTestId('resident-notice-ok');
	menuBar.open = false;
	await waitFor(() => expect(screen.queryByTestId('resident-notice-ok')).toBeNull());
});

test('the_microphone_is_let_go_when_the_kernel_is_lost', async () => {
	core.answers = { talk_available: true, talk_listen: true };
	const page = await openChat();
	try {
		await userEvent.click(await screen.findByTestId('chat-talk'));
		await waitFor(() => expect(core.calls).toContain('talk_listen'));
		expect(core.calls).not.toContain('talk_stop');
		page.lose();
		await waitFor(() => expect(core.calls).toContain('talk_stop'));
		expect(talk.phase).toBe('off');
	} finally {
		stopTalk();
	}
});

test('a_token_on_its_way_when_the_kernel_is_lost_is_not_kept', async () => {
	const page = await open();
	await opened();
	let hand: (token: string) => void = () => {};
	core.token = () => new Promise((resolve) => (hand = resolve));
	const asked = page.read();
	await waitFor(() => expect(core.calls).toContain('kernel_token'));
	page.lose();
	hand(TOKEN);
	expect(await asked).toBe('unreachable');
	expect(hasBearer()).toBe(false);
	expect(wire).not.toHaveBeenCalled();
});

test('a_kernel_lost_while_it_starts_is_told_by_the_start', async () => {
	core.status = gone;
	let answer: (status: Record<string, unknown>) => void = () => {};
	core.start = () => new Promise((resolve) => (answer = resolve));
	const page = await open();
	await waitFor(() => expect(core.calls).toContain('kernel_start'));
	page.lose();
	await screen.findByTestId('kernel-starting');
	expect(screen.queryByText(en['gate.refused.kernelLost'])).toBeNull();
	answer({ state: 'refused', kind: 'kernelExited', consentGranted: true });
	await screen.findByText(en['gate.refused.kernelExited']);
});

test('the_loss_of_this_apps_kernel_leaves_a_page_on_another_kernel_alone', async () => {
	core.posture = { posture: 'external', url: 'http://127.0.0.1:8765', chosen: true };
	const page = await open();
	await opened();
	await page.read();
	page.lose();
	expect(await page.read()).toBe(`Bearer ${TOKEN}`);
	screen.getByTestId('host-content');
});

test('the_page_listens_for_the_name_the_core_sends', () => {
	const core = readFileSync(join(shellRoot, 'src-tauri/src/resident.rs'), 'utf8');
	const listener = readFileSync(join(shellRoot, 'src/lib/shell/kernel-lost.ts'), 'utf8');
	const name = /const LOST: &str = "([^"]+)";/.exec(core)?.[1];
	expect(name).toBeTruthy();
	expect(listener).toContain(`'${name}'`);
});
