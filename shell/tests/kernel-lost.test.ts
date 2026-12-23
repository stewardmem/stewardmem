import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { render, screen, waitFor } from '@testing-library/svelte';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { armBearer, dropBearer } from '../src/lib/api/bootstrap';
import { client } from '../src/lib/api/client';
import { hasBearer } from '../src/lib/api/token';
import en from '../src/lib/i18n/en.json';
import { shellRoot } from './fixtures';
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
		throw new Error(`unexpected command ${command}`);
	})
}));

vi.mock('@tauri-apps/api/event', () => ({
	listen: vi.fn(async (name: string, heard: (event: { payload: unknown }) => void) => {
		core.heard.set(name, heard);
		return () => core.heard.delete(name);
	})
}));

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
	core.calls = [];
	core.heard.clear();
});

afterEach(() => {
	sessionStorage.clear();
	delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
});

async function open() {
	render(Host);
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
	expect(screen.queryByTestId('host-content')).toBeNull();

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
