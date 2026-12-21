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

const { terminal } = await import('../src/lib/shell/terminal.svelte');
const TerminalPanel = (await import('../src/lib/components/chat/terminal-panel.svelte')).default;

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

async function opened(): Promise<void> {
	render(TerminalPanel);
	await waitFor(() => expect(screen.getByTestId('terminal-panel')).toBeTruthy());
	await waitFor(() => expect(bridge.handlers.has('term')).toBe(true));
}

beforeEach(() => {
	vi.stubGlobal('__TAURI_INTERNALS__', {});
	terminal.entries = [];
	terminal.lines = [];
	terminal.live = null;
	bridge.handlers.clear();
	bridge.invoked.length = 0;
});

afterEach(() => {
	cleanup();
	vi.unstubAllGlobals();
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

test('the panel shows only where the core answers', async () => {
	vi.unstubAllGlobals();
	render(TerminalPanel);
	await new Promise((resolve) => setTimeout(resolve, 20));
	expect(screen.queryByTestId('terminal-panel')).toBeNull();
	expect(bridge.invoked).toEqual([]);
	cleanup();
	vi.stubGlobal('__TAURI_INTERNALS__', {});
	await opened();
	expect(bridge.invoked.map((call) => call.command)).toEqual(['term_commands']);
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

test('the panel sits under the composer and opens no stream of its own', () => {
	const page = readFileSync(join(shellRoot, 'src', 'routes', '+page.svelte'), 'utf8');
	const composerEnd = page.indexOf('<JobStatus />');
	expect(composerEnd).toBeGreaterThan(-1);
	expect(page.indexOf('<TerminalPanel />')).toBeGreaterThan(composerEnd);
	const store = readFileSync(join(shellRoot, 'src', 'lib', 'shell', 'terminal.svelte.ts'), 'utf8');
	expect(store).not.toMatch(/fetch\(|EventSource/);
});
