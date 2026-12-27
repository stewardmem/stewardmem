import { beforeEach, expect, test, vi } from 'vitest';
import { render, screen, waitFor } from '@testing-library/svelte';
import userEvent from '@testing-library/user-event';
import type { SpineHandlers, SpineRequest } from '../src/lib/chat/spine.js';

/**
 * The side chat panel: a question goes to the copied session through the
 * same stream as the main chat, the answer and the kernel's verdict show
 * under it, a failure is named, and Escape or the close button closes it.
 * The stream is stubbed at the spine seam; its wire has its own tests.
 */
const asked: SpineRequest[] = [];
let script: (handlers: SpineHandlers) => void = () => {};
vi.mock('../src/lib/chat/spine.js', () => ({
	turnSpine: (request: SpineRequest, handlers: SpineHandlers) => {
		asked.push(request);
		script(handlers);
		return { abort: () => {}, done: Promise.resolve() };
	}
}));
vi.mock('$paraglide/messages.js', () => ({
	m: new Proxy({}, { get: (_t, key: string) => () => key })
}));

const { default: SideChat } = await import('../src/lib/components/chat/SideChat.svelte');
const side = await import('../src/lib/shell/side-chat.svelte.js');

beforeEach(() => {
	asked.length = 0;
	side.openSideChat('s-copy', 'The **first** answer.');
});

const final = (text: string) => ({
	text,
	tier: null,
	turn: null,
	inputTokens: null,
	outputTokens: null,
	abstain: null,
	claims: null
});
const verdict = { cited: 1, uncited: 0, unknownRefs: 0, quoted: null, paraphrase: null, carried: null };

test('a question goes to the copy and its answer shows with its verdict', async () => {
	script = (h) => {
		h.onDelta('Two', false);
		h.onFinal(final('Two cups a day.'));
		h.onSupport({ ...verdict, decision: 'supported' });
	};
	render(SideChat, { props: { session: 's-copy', context: 'The **first** answer.' } });
	expect(screen.getByTestId('side-chat-context').textContent).toContain('first');
	await userEvent.type(screen.getByTestId('side-chat-composer'), 'How many cups?');
	await userEvent.click(screen.getByTestId('side-chat-send'));
	await waitFor(() => expect(screen.getByTestId('side-chat-support').textContent).toBe('chat.support.supported'));
	expect(asked[0]).toMatchObject({ message: 'How many cups?', session: 's-copy', fromMemory: true });
	expect(screen.getByTestId('side-chat-exchange').textContent).toContain('Two cups a day.');
	expect((screen.getByTestId('side-chat-composer') as HTMLTextAreaElement).value).toBe('');
});

test('an answer memory does not carry is not shown as one here either', async () => {
	script = (h) => {
		h.onFinal(final('Velmora.'));
		h.onSupport({ ...verdict, cited: 0, uncited: 1, carried: 0, decision: 'unsupported' });
	};
	render(SideChat, { props: { session: 's-copy', context: 'x' } });
	await userEvent.type(screen.getByTestId('side-chat-composer'), 'The capital?');
	await userEvent.click(screen.getByTestId('side-chat-send'));
	await waitFor(() => expect(screen.getByTestId('chat-answer-abstained')).toBeTruthy());
	expect(screen.getByTestId('side-chat-exchange').textContent).not.toContain('Velmora');
	await userEvent.click(screen.getByTestId('chat-unbacked-open'));
	expect(screen.getByTestId('side-chat-exchange').textContent).toContain('Velmora.');
});

test('a declined answer marks the review queue, a given one does not', async () => {
	const { queueMark } = await import('../src/lib/shell/queue-news.svelte.js');
	render(SideChat, { props: { session: 's-copy', context: 'x' } });
	for (const [abstain, moved] of [
		[false, 0],
		[true, 1]
	] as const) {
		const said = screen.queryAllByTestId('side-chat-support').length;
		const before = queueMark();
		script = (h) => {
			h.onFinal({ ...final('Nothing in your memory answers this.'), abstain });
			h.onSupport({ ...verdict, decision: abstain ? 'abstained' : 'supported' });
		};
		await userEvent.type(screen.getByTestId('side-chat-composer'), 'The capital?');
		await userEvent.click(screen.getByTestId('side-chat-send'));
		await waitFor(() => expect(screen.getAllByTestId('side-chat-support')).toHaveLength(said + 1));
		await waitFor(() => expect(screen.getByTestId('side-chat-composer')).toBe(document.activeElement));
		expect(queueMark() - before).toBe(moved);
	}
});

test('a refusal is named and the panel stays usable', async () => {
	script = (h) => h.onRefusal({ status: 403, posture: null, code: null } as never);
	render(SideChat, { props: { session: 's-copy', context: '' } });
	await userEvent.type(screen.getByTestId('side-chat-composer'), 'Why?{Meta>}{Enter}{/Meta}');
	expect(await screen.findByRole('alert')).toBeTruthy();
	expect(asked).toHaveLength(1);
});

test('escape and the close button close the panel', async () => {
	render(SideChat, { props: { session: 's-copy', context: '' } });
	await userEvent.type(screen.getByTestId('side-chat-composer'), '{Escape}');
	expect(side.sideChat()).toBeNull();
	side.openSideChat('s-copy', '');
	await userEvent.click(screen.getByTestId('side-chat-close'));
	expect(side.sideChat()).toBeNull();
});

test('the side chat and the terminal share one trailing pane: opening one closes the other', () => {
	side.showTerminal(true);
	expect(side.sideChat()).toBeNull();
	expect(side.terminalShown()).toBe(true);
	side.closeSideChat();
	expect(side.terminalShown(), 'closing a side chat that is not open leaves the terminal').toBe(true);
	side.openSideChat('s-copy', '');
	expect(side.terminalShown()).toBe(false);
	side.showTerminal(false);
	expect(side.sideChat(), 'closing a terminal that is not open leaves the side chat').not.toBeNull();
	side.closeSideChat();
	expect(side.sideChat()).toBeNull();
	expect(side.terminalShown()).toBe(false);
});
