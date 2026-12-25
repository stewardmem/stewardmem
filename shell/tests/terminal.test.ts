import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { cleanup, render, screen, waitFor } from '@testing-library/svelte';
import userEvent from '@testing-library/user-event';
import { flushSync } from 'svelte';
import { shellRoot } from './fixtures';

type Handler = (event: { payload: unknown }) => void;

const bridge = vi.hoisted(() => ({
	handlers: new Map<string, Handler>(),
	invoked: [] as { command: string; args: Record<string, unknown> | undefined }[],
	entries: [
		{ name: 'kernel_version', takes: 'nothing' },
		{ name: 'speech_status', takes: 'locale' }
	] as unknown
}));

vi.mock('@tauri-apps/api/event', () => ({
	listen: vi.fn(async (name: string, handler: Handler) => {
		bridge.handlers.set(name, handler);
		return () => bridge.handlers.delete(name);
	})
}));

vi.mock('@tauri-apps/api/core', () => ({
	invoke: vi.fn(async (command: string, args?: Record<string, unknown>) => {
		bridge.invoked.push({ command, args });
		return command === 'term_commands' ? bridge.entries : null;
	})
}));

vi.mock('$app/navigation', () => ({ goto: vi.fn() }));
vi.mock('$app/paths', () => ({ resolve: (path: string) => path }));
vi.mock('$app/state', () => ({ page: { url: new URL('http://127.0.0.1/'), params: {} } }));

const quiet = vi.fn(async (input: RequestInfo | URL) => {
	const url = input instanceof Request ? input.url : String(input);
	const path = new URL(url).pathname;
	if (path === '/proposals') return Response.json([]);
	if (path === '/chat/sessions') return Response.json({ sessions: [], total: 0 });
	return new Response('not found', { status: 404 });
});

function inApp(app: boolean): void {
	vi.unstubAllGlobals();
	vi.stubGlobal('fetch', quiet);
	if (app) vi.stubGlobal('__TAURI_INTERNALS__', {});
}

inApp(true);
const { terminal } = await import('../src/lib/shell/terminal.svelte');
const pane = await import('../src/lib/shell/side-chat.svelte');
const Host = (await import('./ChatInFrameHost.svelte')).default;

function emit(payload: unknown): void {
	const handler = bridge.handlers.get('term');
	if (handler === undefined) throw new Error('no term listener');
	handler({ payload });
	flushSync();
}

function shown(): string[] {
	return [...screen.getByTestId('terminal-output').querySelectorAll('p')].map(
		(line) => line.textContent?.trim() ?? ''
	);
}

function trailing(): Element | null {
	return document.querySelector('[data-slot="app-shell"]')?.lastElementChild ?? null;
}

async function framed(): Promise<HTMLElement> {
	render(Host);
	await waitFor(() => expect(bridge.handlers.has('term')).toBe(true));
	return screen.findByTestId('terminal-toggle');
}

async function opened(): Promise<void> {
	await userEvent.click(await framed());
	await waitFor(() => expect(screen.getByTestId('terminal-panel')).toBeTruthy());
}

beforeEach(() => {
	inApp(true);
	terminal.entries = [];
	terminal.lines = [];
	terminal.live = null;
	pane.showTerminal(false);
	pane.closeSideChat();
	bridge.handlers.clear();
	bridge.invoked.length = 0;
});

afterEach(() => {
	cleanup();
	inApp(false);
});

test('a JSON body shows its fields one per line, not its raw line', async () => {
	await opened();
	emit({ kind: 'started', run: 1, command: 'speech_status' });
	emit({
		kind: 'fields',
		run: 1,
		fields: [
			{ name: 'count', value: '3' },
			{ name: 'error', value: '' },
			{ name: 'phase', value: 'knowledge' }
		]
	});
	emit({ kind: 'text', run: 1, text: 'brain-server 1.29.56' });
	emit({ kind: 'exited', run: 1, status: 0 });
	expect(shown()).toEqual([
		'count: 3',
		'error:',
		'phase: knowledge',
		'brain-server 1.29.56',
		'Ended with code 0'
	]);
	expect(screen.getByTestId('terminal-output').getAttribute('role')).toBe('status');
	expect(screen.getByTestId('terminal-output').textContent).not.toContain('{');
});

test('a dead child names its fault and the next action, and a cut line its code', async () => {
	await opened();
	emit({ kind: 'started', run: 2, command: 'kernel_version' });
	emit({ kind: 'cut', run: 2, code: 'term_line_over_cap' });
	emit({ kind: 'dead', run: 2, code: 'term_child_dead', fault: 'signal_9', next: 'reinstall' });
	expect(shown()).toEqual([
		'A line over 1 MiB was left out (term_line_over_cap)',
		'The program stopped unexpectedly (signal_9).',
		'Reinstall StewardMem, then run it again.'
	]);
	expect(terminal.live).toBeNull();
});

test('the picker shows the program Run will use from the moment the entries load', async () => {
	await opened();
	const picker = screen.getByTestId<HTMLSelectElement>('terminal-command');
	await waitFor(() => expect(picker.options).toHaveLength(2));
	expect(picker.value).toBe('kernel_version');
	expect(picker.selectedOptions[0]?.textContent?.trim()).toBe('Bundled kernel version');
	await userEvent.click(screen.getByTestId('terminal-run'));
	await waitFor(() =>
		expect(bridge.invoked).toContainEqual({
			command: 'term_run',
			args: { command: 'kernel_version', param: '' }
		})
	);
});

test('the panel runs only a named command, with the text as its parameter', async () => {
	await opened();
	const user = userEvent.setup();
	const text = screen.getByTestId<HTMLInputElement>('terminal-text');
	expect(text.disabled).toBe(true);
	await user.selectOptions(screen.getByTestId('terminal-command'), 'speech_status');
	expect(text.disabled).toBe(false);
	await user.type(text, 'nl-NL');
	await user.click(screen.getByTestId('terminal-run'));
	await waitFor(() =>
		expect(bridge.invoked).toContainEqual({
			command: 'term_run',
			args: { command: 'speech_status', param: 'nl-NL' }
		})
	);
	emit({ kind: 'started', run: 3, command: 'speech_status' });
	await user.type(text, 'one line');
	await user.click(screen.getByTestId('terminal-run'));
	await waitFor(() =>
		expect(bridge.invoked).toContainEqual({ command: 'term_send', args: { line: 'one line' } })
	);
	emit({ kind: 'refused', code: 'term_child_dead' });
	expect(shown()).toEqual(['Not run (term_child_dead)']);
});

test('the toggle and the pane show only where the core answers', async () => {
	inApp(false);
	render(Host);
	await screen.findByTestId('chat-composer');
	await new Promise((resolve) => setTimeout(resolve, 20));
	pane.showTerminal(true);
	flushSync();
	expect(screen.queryByTestId('terminal-toggle')).toBeNull();
	expect(screen.queryByTestId('terminal-panel')).toBeNull();
	expect(bridge.invoked).toEqual([]);
	cleanup();
	pane.showTerminal(false);
	inApp(true);
	await opened();
	expect(
		bridge.invoked.map((call) => call.command).filter((command) => command.startsWith('term_'))
	).toEqual(['term_commands']);
});

test('every program the core may run has a label in all five catalogs', () => {
	const core = readFileSync(join(shellRoot, 'src-tauri', 'src', 'term.rs'), 'utf8');
	const registry = core.slice(core.indexOf('pub const REGISTRY'), core.indexOf('pub fn entry'));
	const names = [...registry.matchAll(/name: "([a-z_]+)"/g)].map((found) => found[1]).sort();
	expect(names).toEqual(['kernel_version', 'speech_status']);
	for (const locale of ['en', 'de', 'es', 'fr', 'nl']) {
		const catalog = JSON.parse(
			readFileSync(join(shellRoot, 'src', 'lib', 'i18n', `${locale}.json`), 'utf8')
		) as Record<string, string>;
		const labelled = Object.keys(catalog)
			.filter((key) => key.startsWith('term.command.'))
			.map((key) => key.slice('term.command.'.length))
			.sort();
		expect(labelled, locale).toEqual(names);
	}
});

test('the pane sits at the window trailing edge, not under the composer, and opens no stream of its own', async () => {
	await opened();
	const panel = screen.getByTestId('terminal-panel');
	expect(trailing()).toBe(panel);
	expect(screen.getByTestId('chat-surface').contains(panel)).toBe(false);
	expect(document.querySelector('[data-slot="app-shell"]')?.getAttribute('style')).toMatch(
		/1fr\) 360px;?$/
	);
	const page = readFileSync(join(shellRoot, 'src', 'routes', '+page.svelte'), 'utf8');
	expect(page).not.toContain('<TerminalPanel');
	const store = readFileSync(join(shellRoot, 'src', 'lib', 'shell', 'terminal.svelte.ts'), 'utf8');
	expect(store).not.toMatch(/fetch\(|EventSource/);
});

test('the toggle in the composer opens and closes the pane and names what it controls', async () => {
	const toggle = await framed();
	expect(toggle.getAttribute('aria-expanded')).toBe('false');
	expect(toggle.getAttribute('aria-label')).toBe('Terminal');
	expect(screen.queryByTestId('terminal-panel')).toBeNull();
	await userEvent.click(toggle);
	const panel = await screen.findByTestId('terminal-panel');
	expect(toggle.getAttribute('aria-expanded')).toBe('true');
	expect(panel.id).not.toBe('');
	expect(toggle.getAttribute('aria-controls')).toBe(panel.id);
	await userEvent.click(toggle);
	await waitFor(() => expect(screen.queryByTestId('terminal-panel')).toBeNull());
	expect(toggle.getAttribute('aria-expanded')).toBe('false');
	await userEvent.click(toggle);
	expect(document.activeElement).toBe(await screen.findByTestId('terminal-command'));
	await userEvent.keyboard('{Escape}');
	await waitFor(() => expect(screen.queryByTestId('terminal-panel')).toBeNull());
	await userEvent.click(toggle);
	await userEvent.click(await screen.findByTestId('terminal-close'));
	await waitFor(() => expect(screen.queryByTestId('terminal-panel')).toBeNull());
	expect(toggle.getAttribute('aria-expanded')).toBe('false');
	expect(document.querySelector('[data-slot="app-shell"]')?.getAttribute('style')).not.toContain(
		'360px'
	);
});

test('a closed pane still hears the running program, as the folded panel did', async () => {
	await opened();
	emit({ kind: 'started', run: 4, command: 'kernel_version' });
	await userEvent.click(screen.getByTestId('terminal-close'));
	await waitFor(() => expect(screen.queryByTestId('terminal-panel')).toBeNull());
	emit({ kind: 'text', run: 4, text: 'brain-server 1.29.56' });
	await userEvent.click(screen.getByTestId('terminal-toggle'));
	await screen.findByTestId('terminal-panel');
	expect(shown()).toEqual(['brain-server 1.29.56']);
	expect(screen.getByTestId('terminal-run').textContent?.trim()).toBe('Send');
});

test('the side chat and the terminal take turns in the one trailing pane', async () => {
	await opened();
	const toggle = screen.getByTestId('terminal-toggle');
	pane.openSideChat('s-copy', 'The first answer.');
	flushSync();
	await waitFor(() => expect(trailing()).toBe(screen.getByTestId('side-chat')));
	expect(screen.queryByTestId('terminal-panel')).toBeNull();
	expect(toggle.getAttribute('aria-expanded')).toBe('false');
	await userEvent.click(toggle);
	await waitFor(() => expect(trailing()).toBe(screen.getByTestId('terminal-panel')));
	expect(screen.queryByTestId('side-chat')).toBeNull();
	expect(pane.sideChat()).toBeNull();
	expect(
		document.querySelector('[data-slot="app-shell"]')?.getAttribute('style')?.match(/360px/g)
	).toHaveLength(1);
});
