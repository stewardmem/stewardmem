import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { render, screen, waitFor } from '@testing-library/svelte';
import userEvent from '@testing-library/user-event';
import ProgramNotice from '../src/lib/components/ProgramNotice.svelte';
import { programRefusal, programs } from '../src/lib/shell/programs.svelte.js';
import { startTalk, stopTalk } from '../src/lib/shell/talk.svelte.js';
import { terminal } from '../src/lib/shell/terminal.svelte.js';
import { shellRoot } from './fixtures';

const MISMATCH = 'sidecar_signature_mismatch';
const UNREADABLE = 'sidecar_signature_unreadable';
const bridge = vi.hoisted(() => ({ refused: null as unknown, calls: [] as string[] }));

vi.mock('@tauri-apps/api/core', () => ({
	invoke: vi.fn(async (command: string) => {
		bridge.calls.push(command);
		if (command === 'talk_listen') throw 'sidecar_signature_mismatch';
		return command === 'programs_refused' ? bridge.refused : null;
	})
}));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}) }));

const looks = () => bridge.calls.filter((command) => command === 'programs_refused').length;

beforeEach(() => {
	vi.stubGlobal('__TAURI_INTERNALS__', {});
	bridge.refused = null;
	bridge.calls.length = 0;
});

afterEach(() => {
	programs.open = false;
	vi.unstubAllGlobals();
});

test('each_refused_program_is_named_and_the_app_is_to_be_installed_again', async () => {
	bridge.refused = [
		{ program: 'brain-afm', code: MISMATCH },
		{ program: 'shell-vision', code: UNREADABLE }
	];
	render(ProgramNotice);
	expect(screen.queryByRole('dialog')).toBeNull();
	await programs.look();
	const notice = await screen.findByRole('dialog');
	for (const words of ['brain-afm', 'shell-vision', 'Install StewardMem again']) {
		expect(notice.textContent).toContain(words);
	}
	expect(notice.textContent).not.toContain('sidecar_signature');
	await userEvent.setup().click(screen.getByTestId('program-notice-ok'));
	await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
});

test('nothing_is_said_when_nothing_was_refused', async () => {
	render(ProgramNotice);
	for (const refused of [[], null]) {
		bridge.refused = refused;
		await programs.look();
		expect(programs.open).toBe(false);
	}
	vi.unstubAllGlobals();
	bridge.calls.length = 0;
	await programs.look();
	expect(bridge.calls).toEqual([]);
});

test('a_refused_start_is_explained_and_another_refusal_is_not', async () => {
	terminal.heard({ kind: 'refused', code: 'term_program_missing' });
	expect(looks()).toBe(0);
	terminal.heard({ kind: 'refused', code: UNREADABLE });
	await waitFor(() => expect(looks()).toBe(1));
	expect(terminal.lines.at(-1)).toContain(UNREADABLE);
	await startTalk(async () => null, 'en');
	stopTalk();
	await waitFor(() => expect(looks()).toBe(2));
});

test('every_language_names_the_program_and_what_to_do', () => {
	expect(programRefusal('missingSidecar')).toBeNull();
	expect(programRefusal(null)).toBeNull();
	expect(programRefusal(MISMATCH)).toContain('brain-server');
	expect(programRefusal(UNREADABLE, 'shell-talk')).toContain('shell-talk');
	const told = new Set<string>();
	for (const locale of ['de', 'en', 'es', 'fr', 'nl']) {
		const raw: Record<string, string> = JSON.parse(
			readFileSync(join(shellRoot, 'src/lib/i18n', `${locale}.json`), 'utf8')
		);
		for (const key of ['program.refused.mismatch', 'program.refused.unreadable']) {
			const sentence = raw[key] ?? '';
			expect(sentence, `${locale} ${key}`).toContain('{program}');
			expect(sentence.endsWith(raw['program.refused.again'] ?? '-'), `${locale} ${key}`).toBe(true);
			told.add(sentence);
		}
	}
	expect(told.size).toBe(10);
});
