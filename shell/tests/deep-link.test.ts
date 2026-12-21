import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { beforeEach, expect, test, vi } from 'vitest';
import { shellRoot } from './fixtures';

const goto = vi.fn(async (_to: string) => {});
let pending: unknown = null;
let fire: (() => void) | null = null;

vi.mock('$app/navigation', () => ({ goto: (to: string) => goto(to) }));
vi.mock('$app/paths', () => ({
	resolve: (route: string, params: Record<string, string> = {}) =>
		route.replace(/\[(\w+)\]/g, (_whole, key: string) => params[key] ?? '')
}));
vi.mock('@tauri-apps/api/core', () => ({
	invoke: vi.fn(async (command: string) => {
		if (command !== 'take_deep_link') return null;
		const link = pending;
		pending = null;
		return link;
	})
}));
vi.mock('@tauri-apps/api/event', () => ({
	listen: vi.fn(async (name: string, handler: () => void) => {
		if (name === 'deep-link') fire = handler;
		return () => {
			if (fire === handler) fire = null;
		};
	})
}));
vi.stubGlobal('__TAURI_INTERNALS__', {});

const { MAX_TEXT_BYTES, captureFrom, openLink, startDeepLinks } = await import(
	'../src/lib/shell/deep-link.svelte.js'
);
type DeepLink = Parameters<typeof openLink>[0];

const JOB = '3f2c8a91-5b7e-4d0a-9c16-2e8f4b7a0d53';

beforeEach(() => {
	goto.mockClear();
	pending = null;
	fire = null;
});

async function settle(): Promise<void> {
	for (let turn = 0; turn < 5; turn += 1) await Promise.resolve();
}

async function delivered(link: DeepLink): Promise<string | undefined> {
	const stop = startDeepLinks();
	await vi.waitFor(() => expect(fire).not.toBeNull());
	await settle();
	goto.mockClear();
	pending = link;
	fire?.();
	await vi.waitFor(() => expect(goto).toHaveBeenCalledTimes(1));
	stop();
	return goto.mock.calls[0]?.[0];
}

test('each of the five shapes reaches its page through the event', async () => {
	expect(await delivered({ kind: 'record', id: '42' })).toBe('/record/42');
	expect(await delivered({ kind: 'recall', q: 'lease renewal' })).toBe('/recall?q=lease+renewal');
	expect(await delivered({ kind: 'job', id: JOB })).toBe(`/?job=${JOB}`);
	expect(await delivered({ kind: 'settings', section: 'import' })).toBe('/settings?section=import');
	expect(await delivered({ kind: 'capture', text: 'Call Dana' })).toBe('/?capture=Call+Dana');
});

test('an unknown settings section lands on /settings with no query', async () => {
	await openLink({ kind: 'settings', section: 'no-such-section' });
	expect(goto).toHaveBeenLastCalledWith('/settings');
	await openLink({ kind: 'settings', section: 'menu-bar' });
	expect(goto).toHaveBeenLastCalledWith('/settings?section=menu-bar');
});

test('a link that launched the app is taken once the page starts', async () => {
	pending = { kind: 'record', id: '7' };
	const stop = startDeepLinks();
	await vi.waitFor(() => expect(goto).toHaveBeenCalledWith('/record/7'));
	stop();
	expect(pending).toBeNull();
});

test('a 481-byte capture never reaches the composer', () => {
	const at = (text: string) => captureFrom(new URLSearchParams({ capture: text }));
	expect(at('a'.repeat(480))).toBe('a'.repeat(480));
	expect(at('a'.repeat(481))).toBeNull();
	expect(at('\u2713'.repeat(161))).toBeNull();
	expect(at('   ')).toBeNull();
	expect(at('Call\u200b Dana')).toBe('Call Dana');
	expect(captureFrom(new URLSearchParams())).toBeNull();
});

test('the page holds the core parser text cap', () => {
	const core = readFileSync(join(shellRoot, 'src-tauri', 'src', 'deep_link.rs'), 'utf8');
	const cap = /pub const MAX_TEXT_BYTES: usize = (\d+);/.exec(core)?.[1];
	expect(Number(cap)).toBe(480);
	expect(MAX_TEXT_BYTES).toBe(Number(cap));
});
