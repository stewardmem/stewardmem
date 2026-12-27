import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { render, screen, waitFor, within } from '@testing-library/svelte';
import userEvent from '@testing-library/user-event';
import { richText, spokenText } from '../src/lib/chat/answer-text.js';
import { relativeTime } from '../src/lib/shell/relative-time.js';

/**
 * The row under an answer, through the real page: a stored chat is opened,
 * and each button is judged by what reaches the core or the kernel.
 */
let speaking = false;
const invoked: { command: string; args: Record<string, unknown> | undefined }[] = [];
vi.mock('@tauri-apps/api/core', () => ({
	invoke: vi.fn(async (command: string, args?: Record<string, unknown>) => {
		invoked.push({ command, args });
		if (command === 'kernel_proven') return true;
		if (command === 'copy_text' || command === 'dictation') return true;
		if (command === 'speak') return (speaking = true);
		if (command === 'is_speaking') return speaking;
		if (command === 'stop_speaking') speaking = false;
		return null;
	})
}));
vi.stubGlobal('__TAURI_INTERNALS__', {});

const HOUR_AGO = Math.floor(Date.now() / 1000) - 3600;
const rows = [
	{ seq: 1, role: 'user', content: 'first question', created_at: HOUR_AGO },
	{ seq: 2, role: 'assistant', content: 'The **first** answer.', created_at: HOUR_AGO },
	{ seq: 3, role: 'user', content: 'second question', created_at: HOUR_AGO },
	{ seq: 4, role: 'assistant', content: 'Second answer.', created_at: HOUR_AGO }
];
const posted: { url: string; body: unknown }[] = [];
let branchStatus = 200;
let branchMade = {};
vi.stubGlobal(
	'fetch',
	vi.fn(async (request: Request) => {
		const url = new URL(request.url);
		const json = (body: unknown, status = 200) =>
			new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } });
		if (url.pathname.endsWith('/branch')) {
			posted.push({ url: url.pathname, body: await request.json() });
			return json(branchMade, branchStatus);
		}
		if (url.pathname.endsWith('/turns') && request.method === 'GET') {
			return json({ turns: rows, total: rows.length });
		}
		return json({ sessions: [], total: 0 });
	})
);

const { default: Page } = await import('../src/routes/+page.svelte');
const sessions = await import('../src/lib/shell/sessions.svelte.js');

async function openStoredChat(): Promise<[HTMLElement, HTMLElement]> {
	render(Page);
	sessions.activate('s-stored');
	return waitFor(() => {
		const turns = screen.getAllByTestId('chat-turn');
		expect(turns).toHaveLength(2);
		return turns as [HTMLElement, HTMLElement];
	});
}

const calls = (command: string) => invoked.filter((call) => call.command === command);

beforeEach(() => {
	invoked.length = 0;
	posted.length = 0;
	speaking = false;
	branchStatus = 200;
	window.localStorage.clear();
	sessions.fresh();
});
afterEach(() => vi.useRealTimers());

test('copy hands the system clipboard the Markdown and clean rich text', async () => {
	const [first] = await openStoredChat();
	await userEvent.click(within(first).getByTestId('chat-copy'));
	const { text, html } = calls('copy_text')[0]?.args as { text: string; html: string };
	expect(text).toBe('The **first** answer.');
	expect(html).toContain('<p>The <strong>first</strong> answer.</p>');
	expect(html).not.toContain('class=');
	expect(within(first).getByRole('status').textContent).toContain('Copied');
});

test('read aloud speaks the words, shows Stop, and ends with the voice', async () => {
	const [first, second] = await openStoredChat();
	const button = within(first).getByTestId('chat-read');
	await userEvent.click(button);
	expect(calls('speak')[0]?.args).toEqual({ text: 'The first answer.', lang: 'en' });
	await waitFor(() => expect(button.getAttribute('aria-label')).toBe('Stop reading'));
	expect(within(second).getByTestId('chat-read').getAttribute('aria-label')).toBe('Read aloud');
	await userEvent.click(button);
	expect(calls('stop_speaking')).toHaveLength(1);
	expect(button.getAttribute('aria-label')).toBe('Read aloud');

	await userEvent.click(button);
	speaking = false;
	await waitFor(() => expect(button.getAttribute('aria-label')).toBe('Read aloud'), { timeout: 2000 });
});

test('a pin lists the question, survives as numbers only, and comes off', async () => {
	const [, second] = await openStoredChat();
	expect(screen.queryByTestId('chat-pinned')).toBeNull();
	await userEvent.click(within(second).getByTestId('chat-pin'));
	const strip = await screen.findByTestId('chat-pinned');
	expect(strip.textContent).toContain('second question');
	expect(window.localStorage.getItem('stewardmem.chat.pins')).toBe('{"s-stored":[4]}');
	await userEvent.click(within(second).getByTestId('chat-pin'));
	expect(screen.queryByTestId('chat-pinned')).toBeNull();
});

test('branch copies up to this answer and opens the copy; a refusal says so', async () => {
	const [first] = await openStoredChat();
	branchStatus = 409;
	await userEvent.click(within(first).getByTestId('chat-branch'));
	await waitFor(() =>
		expect(within(first).getByRole('status').textContent).toContain('did not work')
	);
	expect(sessions.currentActiveKey()).toBe('s-stored');

	branchStatus = 200;
	await userEvent.click(within(first).getByTestId('chat-branch'));
	await waitFor(() => expect(sessions.currentActiveKey()).not.toBe('s-stored'));
	expect(posted[1]).toEqual({
		url: '/chat/sessions/s-stored/branch',
		body: { session_key: sessions.currentActiveKey(), through_seq: 2 }
	});
});

test('a copy opens under the key the kernel gives it', async () => {
	const [first] = await openStoredChat();
	branchMade = { session_key: 's-copy ana' };
	await userEvent.click(within(first).getByTestId('chat-branch'));
	await waitFor(() => expect(sessions.currentActiveKey()).toBe('s-copy ana'));
	branchMade = {};
});

test('a side chat copies up to this answer and leaves the open chat open', async () => {
	const side = await import('../src/lib/shell/side-chat.svelte.js');
	side.closeSideChat();
	const [first] = await openStoredChat();
	await userEvent.click(within(first).getByTestId('chat-side'));
	await waitFor(() => expect(side.sideChat()).not.toBeNull());
	expect(sessions.currentActiveKey(), 'the main chat stays where it was').toBe('s-stored');
	const opened = side.sideChat();
	expect(opened?.context, 'the plain words, not the Markdown').toBe('The first answer.');
	expect(posted.at(-1)).toEqual({
		url: '/chat/sessions/s-stored/branch',
		body: { session_key: opened?.key, through_seq: 2 }
	});
	side.closeSideChat();
});

test('a live answer finds its number from the end of the session', async () => {
	expect(await sessions.storedAnswerSeq('s-stored', 0)).toBe(4);
	expect(await sessions.storedAnswerSeq('s-stored', 1)).toBe(2);
	expect(await sessions.storedAnswerSeq('s-stored', 2), 'nothing stored that early').toBeNull();
});

test('a question asked in a reopened chat joins it and replaces nothing', async () => {
	await openStoredChat();
	await userEvent.type(screen.getByTestId('chat-composer'), 'third question');
	await userEvent.click(screen.getByTestId('chat-send'));
	await waitFor(() => expect(screen.getAllByTestId('chat-turn')).toHaveLength(3));
	const text = screen.getByTestId('chat-transcript').textContent;
	for (const question of ['first question', 'second question', 'third question']) {
		expect(text).toContain(question);
	}
});

test('the microphone starts the system Dictation in the composer', async () => {
	render(Page);
	await userEvent.click(await screen.findByTestId('chat-dictate'));
	expect(calls('dictation').at(-1)?.args).toEqual({ start: true });
	expect(document.activeElement).toBe(screen.getByTestId('chat-composer'));
});

test('text for other apps keeps the words and links, and drops the app around them', () => {
	const root = document.createElement('div');
	root.innerHTML =
		'<p class="x">See <span><button class="chat-link" title="https://example.com/a">the <b>page</b>' +
		'<span class="chat-link-host">(example.com)</span></button></span></p>' +
		'<ul><li>one</li><li>two</li></ul><pre><code>let x = 1;</code></pre>';
	expect(richText(root)).toContain('<a href="https://example.com/a">the <b>page</b></a>');
	expect(richText(root)).not.toMatch(/class=|button|\(example\.com\)/);
	expect(spokenText(root)).toBe('See the page\none\ntwo');
});

test('a pasted link keeps only a web or mail address, and no comment survives', () => {
	const root = document.createElement('div');
	root.innerHTML =
		'<p><button class="chat-link" title="javascript:alert(1)">bad</button> ' +
		'<button class="chat-link" title="mailto:a@example.com">mail</button> ' +
		'<button class="chat-link" title="not a url">odd</button>' +
		'<!--<!-- --><!-- x --></p>';
	const html = richText(root);
	expect(html).not.toContain('javascript');
	expect(html).toContain('<a href="mailto:a@example.com">mail</a>');
	expect(html).toContain('bad');
	expect(html).toContain('odd');
	expect(html).not.toContain('<!--');
});

test('a minted chat key is s- and eight hex digits from the system random source', async () => {
	const { mintSessionKey } = await import('../src/lib/shell/sessions.svelte.js');
	const spy = vi.spyOn(crypto, 'getRandomValues');
	const keys = new Set(Array.from({ length: 50 }, () => mintSessionKey()));
	expect(spy).toHaveBeenCalled();
	spy.mockRestore();
	expect(keys.size).toBe(50);
	for (const key of keys) expect(key).toMatch(/^s-[0-9a-f]{8}$/);
});

test('an age is told in the reader’s language', () => {
	const now = 1_800_000_000_000;
	expect(relativeTime(1_800_000_000 - 17 * 3600, 'en', now)).toBe('17 hours ago');
	expect(relativeTime(1_800_000_000 - 17 * 3600, 'nl', now)).toBe('17 uur geleden');
});
