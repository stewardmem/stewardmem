import { beforeEach, describe, expect, test, vi } from 'vitest';
import { cleanup, render, screen, waitFor } from '@testing-library/svelte';
import userEvent from '@testing-library/user-event';
import { m } from '$paraglide/messages.js';

/**
 * Apple's cloud answers a chat that is too long for this Mac only after the
 * person said yes. The question stands where the answer would have been, the
 * answer to it is kept, and Settings holds the switch. Only the App Store
 * edition can use that cloud, so no other edition asks or sends.
 */

const KEY = 'stewardmem.cloud';
const core = vi.hoisted(() => ({ channel: 'mas' as string | null }));

vi.mock('@tauri-apps/api/core', () => ({
	invoke: vi.fn(async (command: string) => {
		if (command === 'kernel_proven') return true;
		if (command === 'kernel_token') return null;
		if (command === 'build_channel' && core.channel !== null) return core.channel;
		throw new Error(`unexpected command ${command}`);
	})
}));

vi.stubGlobal('__TAURI_INTERNALS__', {});
vi.stubGlobal(
	'fetch',
	vi.fn(async () => new Response(JSON.stringify({ hits: [], decision: 'ok' }), { status: 200 }))
);

const chat = await import('../src/routes/+page.svelte');
const sideChat = await import('../src/lib/components/chat/SideChat.svelte');
const section = await import('../src/lib/components/settings/cloud-section.svelte');
const { cloud } = await import('../src/lib/shell/cloud.svelte.js');

type Sent = { message: string; session?: string; deep?: { enabled?: boolean } };
let sent: Sent[] = [];

function stream(frames: string): Response {
	const body = new ReadableStream<Uint8Array>({
		start(controller) {
			controller.enqueue(new TextEncoder().encode(frames));
			controller.close();
		}
	});
	return new Response(body, { status: 200, headers: { 'content-type': 'text/event-stream' } });
}

const GROUNDING = 'event: grounding\ndata: {"decision":"ok","hits":[]}\n\n';
const tooLong = () =>
	stream(
		`${GROUNDING}event: error\ndata: {"code":"conversation_does_not_fit","message":"no","shortfallTokens":9}\n\n`
	);
const answered = () =>
	stream(
		`${GROUNDING}event: final\ndata: {"text":"Green tea is steamed.","tier":"pcc","turn":2,"abstain":false,"claims":[]}\n\n` +
			'event: support\ndata: {"cited":0,"uncited":1,"unknown_refs":0,"quoted":0,"paraphrase":0,"carried":1,"decision":"supported"}\n\n'
	);

/** The kernel: a turn fits only when it may use the cloud. */
function kernel(): void {
	sent = [];
	vi.stubGlobal(
		'fetch',
		vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
			const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
			if (url.includes('/chat/turns')) {
				const body = JSON.parse(String(init?.body)) as Sent;
				sent.push(body);
				return body.deep?.enabled === true ? answered() : tooLong();
			}
			return new Response(JSON.stringify({ sessions: [], total: 0 }), { status: 200 });
		})
	);
}

async function openChat(channel: string | null = 'mas'): Promise<void> {
	core.channel = channel;
	render(chat.default as never);
	await screen.findByTestId('chat-composer');
}

async function ask(question: string): Promise<void> {
	const before = sent.length;
	await userEvent.type(screen.getByTestId('chat-composer'), question);
	await userEvent.keyboard('{Meta>}{Enter}{/Meta}');
	await waitFor(() => expect(sent.length).toBe(before + 1));
}

const question = () => screen.queryByTestId('cloud-question');
const renderings = () =>
	screen.getAllByTestId('chat-turn').map((turn) => turn.getAttribute('data-rendering'));

beforeEach(() => {
	cleanup();
	window.localStorage.removeItem(KEY);
	cloud.reset();
	kernel();
});

test('the_first_question_after_the_app_opens_starts_its_own_chat', async () => {
	await openChat();
	await ask('What is steamed');
	expect(sent[0]!.session, 'without a name the kernel adds it to one shared chat').toMatch(
		/^s-[0-9a-f]{8}$/
	);
	await screen.findByTestId('cloud-question');
	expect(screen.getAllByTestId('chat-turn'), 'naming the chat does not empty the page').toHaveLength(1);
	await ask('And dried?');
	expect(sent[1]!.session, 'the next question stays in that chat').toBe(sent[0]!.session);
});

describe('the question before the cloud', () => {
	test('a_chat_too_long_for_this_mac_asks_and_a_yes_sends_the_same_question', async () => {
		await openChat();
		await ask('What is steamed');
		await screen.findByTestId('cloud-question');
		expect(sent, 'nothing was allowed before the yes').toEqual([
			expect.not.objectContaining({ deep: expect.anything() })
		]);
		expect(question()!.textContent).toContain('Private Cloud Compute');
		expect(screen.queryByTestId('chat-stream-failed'), 'one message, not two').toBeNull();

		await userEvent.click(screen.getByTestId('cloud-question-yes'));
		await waitFor(() => expect(sent.length).toBe(2));
		expect(sent[1]!.message).toBe('What is steamed');
		expect(sent[1]!.deep).toEqual({ enabled: true });
		await waitFor(() => expect(renderings()).toEqual(['generated']));
		expect(window.localStorage.getItem(KEY)).toBe('on');
	});

	test('a_no_keeps_the_chat_here_and_is_not_asked_again', async () => {
		await openChat();
		await ask('What is steamed');
		await userEvent.click(await screen.findByTestId('cloud-question-no'));
		expect(question()).toBeNull();
		expect(screen.getByTestId('chat-stream-failed').textContent?.trim()).toBe(
			m['chat.stream.does_not_fit']()
		);
		expect(window.localStorage.getItem(KEY)).toBe('off');

		await ask('And now');
		await waitFor(() => expect(renderings()).toEqual(['stream_failed', 'stream_failed']));
		expect(question()).toBeNull();
		expect(sent.every((body) => body.deep === undefined)).toBe(true);
	});

	test('an_unanswered_question_stands_only_at_the_end_of_the_chat', async () => {
		await openChat();
		await ask('What is steamed');
		await screen.findByTestId('cloud-question');
		await ask('And now');
		await waitFor(() => expect(renderings()).toEqual(['stream_failed', 'stream_failed']));
		expect(screen.getAllByTestId('cloud-question').length).toBe(1);
		expect(screen.getAllByTestId('chat-turn')[1]!.contains(question())).toBe(true);
	});

	test('a_cloud_that_does_not_answer_is_named', async () => {
		window.localStorage.setItem(KEY, 'on');
		cloud.reset();
		const failed = `${GROUNDING}event: error\ndata: {"code":"escalation_failed","message":"network"}\n\n`;
		vi.stubGlobal(
			'fetch',
			vi.fn(async (input: RequestInfo | URL) => {
				const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
				if (url.includes('/chat/turns')) return stream(failed);
				return new Response(JSON.stringify({ sessions: [], total: 0 }), { status: 200 });
			})
		);
		await openChat();
		await userEvent.type(screen.getByTestId('chat-composer'), 'What is steamed');
		await userEvent.keyboard('{Meta>}{Enter}{/Meta}');
		const line = await screen.findByTestId('chat-stream-failed');
		expect(line.textContent?.trim()).toBe(m['chat.stream.escalation_failed']());
		expect(question()).toBeNull();
	});

	test('no_other_edition_asks_or_sends_also_with_a_stored_yes', async () => {
		for (const channel of ['direct', 'something else', null]) {
			window.localStorage.setItem(KEY, 'on');
			cloud.reset();
			sent = [];
			await openChat(channel);
			await ask('What is steamed');
			await screen.findByTestId('chat-stream-failed');
			expect(question(), String(channel)).toBeNull();
			expect(sent[0]!.deep, String(channel)).toBeUndefined();
			cleanup();
		}
	});

	test('a_value_nobody_wrote_is_no_yes', async () => {
		for (const stored of ['true', 'ON', '1', '']) {
			window.localStorage.setItem(KEY, stored);
			cloud.reset();
			sent = [];
			await openChat();
			await ask('What is steamed');
			await screen.findByTestId('cloud-question');
			expect(sent[0]!.deep, stored).toBeUndefined();
			cleanup();
		}
	});

	test('the_side_chat_asks_the_same_question', async () => {
		core.channel = 'mas';
		render(sideChat.default as never, {
			props: { context: 'a passage', session: 'side-1' }
		} as never);
		await userEvent.type(screen.getByTestId('side-chat-composer'), 'What is steamed');
		await userEvent.click(screen.getByTestId('side-chat-send'));
		await userEvent.click(await screen.findByTestId('cloud-question-yes'));
		await waitFor(() => expect(sent.length).toBe(2));
		expect(sent[1]).toMatchObject({ message: 'What is steamed', deep: { enabled: true } });
		await waitFor(() => expect(screen.getAllByTestId('side-chat-exchange').length).toBe(1));
	});
});

describe('the switch in Settings', () => {
	const toggle = () => screen.getByRole<HTMLInputElement>('switch');

	test('it_is_off_until_a_yes_and_a_change_holds_from_the_next_question', async () => {
		core.channel = 'mas';
		render(section.default as never);
		await screen.findByTestId('settings-cloud');
		expect(toggle().checked).toBe(false);
		await userEvent.click(toggle());
		expect(window.localStorage.getItem(KEY)).toBe('on');
		cleanup();

		await openChat();
		await ask('What is steamed');
		await waitFor(() => expect(renderings()).toEqual(['generated']));
		expect(sent[0]!.deep).toEqual({ enabled: true });
		cleanup();

		render(section.default as never);
		await screen.findByTestId('settings-cloud');
		expect(toggle().checked).toBe(true);
		await userEvent.click(toggle());
		expect(window.localStorage.getItem(KEY)).toBe('off');
		cleanup();

		await openChat();
		await ask('What is steamed');
		expect(sent[1]!.deep).toBeUndefined();
	});

	test('the_other_editions_show_no_switch', async () => {
		for (const channel of ['direct', null]) {
			core.channel = channel;
			render(section.default as never);
			await new Promise((done) => setTimeout(done, 20));
			expect(screen.queryByTestId('settings-cloud'), String(channel)).toBeNull();
			cleanup();
		}
	});
});
