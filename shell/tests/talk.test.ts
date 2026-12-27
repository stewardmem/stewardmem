import { beforeEach, expect, test, vi } from 'vitest';
import { render, screen, waitFor } from '@testing-library/svelte';
import userEvent from '@testing-library/user-event';
import type { SpineHandlers, SpineRequest } from '../src/lib/chat/spine.js';

/**
 * Talk through the real page: the core's commands and its `talk://event`
 * stream are stubbed (the helper has its own Swift and Rust tests), and so
 * is the chat stream, at the spine seam. Each case is judged by what the
 * page asks the core for and what it shows.
 */
type Listener = (event: { payload: unknown }) => void;
let listener: Listener | null = null;
let available = true;
let script: (talk: (payload: unknown) => void) => void = () => {};
const invoked: { command: string; args: Record<string, unknown> | undefined }[] = [];

vi.mock('@tauri-apps/api/core', () => ({
	invoke: vi.fn(async (command: string, args?: Record<string, unknown>) => {
		invoked.push({ command, args });
		if (command === 'talk_available') return available;
		if (command === 'talk_listen') {
			queueMicrotask(() => script((payload) => listener?.({ payload })));
			return true;
		}
		if (command === 'speak') return true;
		if (command === 'is_speaking') return false;
		return null;
	})
}));
vi.mock('@tauri-apps/api/event', () => ({
	listen: vi.fn(async (_name: string, handler: Listener) => {
		listener = handler;
		return () => {
			if (listener === handler) listener = null;
		};
	})
}));
vi.stubGlobal('__TAURI_INTERNALS__', {});

const asked: SpineRequest[] = [];
let carried: number | null = null;
vi.mock('../src/lib/chat/spine.js', async (original) => ({
	...(await original<object>()),
	turnSpine: (request: SpineRequest, handlers: SpineHandlers) => {
		asked.push(request);
		handlers.onFinal({
			text: 'You wrote that **coffee** helps.',
			tier: null,
			turn: null,
			inputTokens: null,
			outputTokens: null,
			abstain: null,
			claims: null
		} as never);
		if (carried !== null) handlers.onSupport({ carried, decision: 'partial' } as never);
		return { abort: () => {}, done: Promise.resolve() };
	}
}));
vi.stubGlobal(
	'fetch',
	vi.fn(async () => new Response(JSON.stringify({ sessions: [], total: 0 }), { headers: { 'content-type': 'application/json' } }))
);

const { default: Page } = await import('../src/routes/+page.svelte');
const talk = await import('../src/lib/shell/talk.svelte.js');
const calls = (command: string) => invoked.filter((call) => call.command === command);

beforeEach(() => {
	talk.stopTalk();
	invoked.length = 0;
	asked.length = 0;
	carried = null;
	available = true;
	listener = null;
});

test('a spoken question is asked, its answer read aloud, and Talk listens again', async () => {
	let runs = 0;
	script = (say) => {
		runs += 1;
		if (runs === 1) {
			say({ event: 'listening' });
			say({ event: 'partial', text: 'What did I' });
			say({ event: 'final', text: 'What did I write about coffee?' });
		} else {
			say({ event: 'error', code: 'no_speech' });
		}
	};
	render(Page);
	await userEvent.click(await screen.findByTestId('chat-talk'));
	await waitFor(() => expect(calls('talk_listen')).toHaveLength(2));
	expect(calls('talk_listen')[0]?.args).toMatchObject({ locale: expect.any(String) });
	expect(asked[0]).toMatchObject({ message: 'What did I write about coffee?', fromMemory: false });
	expect(calls('speak')[0]?.args?.text).toBe('You wrote that coffee helps.');
	// Silence ends Talk quietly: no failure line, the button is off again.
	await waitFor(() => expect(talk.talk.phase).toBe('off'));
	expect(screen.queryByTestId('chat-talk-failure')).toBeNull();
	expect(screen.getByTestId('chat-talk').getAttribute('aria-pressed')).toBe('false');
	expect(screen.getAllByTestId('chat-turn')).toHaveLength(1);
});

test('an answer memory does not carry is not read aloud, nor is the one before it', async () => {
	let runs = 0;
	script = (say) => {
		runs += 1;
		if (runs === 2) carried = 0;
		if (runs <= 2) say({ event: 'final', text: 'What did I write?' });
		else say({ event: 'error', code: 'no_speech' });
	};
	render(Page);
	await userEvent.click(await screen.findByTestId('chat-talk'));
	await waitFor(() => expect(calls('speak')).toHaveLength(2));
	expect(calls('speak').map((call) => call.args?.text)).toEqual([
		'You wrote that coffee helps.',
		'No answer from your memory.'
	]);
});

test('the composer shows what is heard, and the button ends Talk', async () => {
	script = (say) => {
		say({ event: 'installing', percent: 42 });
		say({ event: 'listening' });
		say({ event: 'partial', text: 'Hello the' });
	};
	render(Page);
	const button = await screen.findByTestId('chat-talk');
	await userEvent.click(button);
	const composer = screen.getByTestId('chat-composer');
	await waitFor(() => expect(composer.getAttribute('placeholder')).toBe('Hello the'));
	expect(button.getAttribute('aria-pressed')).toBe('true');
	await userEvent.click(button);
	expect(talk.talk.phase).toBe('off');
	expect(calls('talk_stop').length).toBeGreaterThan(0);
	expect(asked).toHaveLength(0);
});

test('a refused microphone is named', async () => {
	script = (say) => say({ event: 'error', code: 'microphone_denied' });
	render(Page);
	await userEvent.click(await screen.findByTestId('chat-talk'));
	expect((await screen.findByTestId('chat-talk-failure')).textContent).toContain('Microphone');
	expect(talk.talk.phase).toBe('off');
});

test('a core that cannot be heard ends Talk with a named failure', async () => {
	const { listen } = await import('@tauri-apps/api/event');
	vi.mocked(listen).mockRejectedValueOnce(new Error('denied'));
	render(Page);
	await userEvent.click(await screen.findByTestId('chat-talk'));
	expect((await screen.findByTestId('chat-talk-failure')).textContent).toBe('Talk stopped.');
	expect(talk.talk.phase).toBe('off');
	expect(calls('talk_listen')).toHaveLength(0);
});

test('no Talk button where the Mac cannot listen', async () => {
	available = false;
	render(Page);
	await waitFor(() => expect(calls('talk_available')).toHaveLength(1));
	expect(screen.queryByTestId('chat-talk')).toBeNull();
});
