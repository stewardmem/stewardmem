import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, test, vi, beforeEach } from 'vitest';
import { render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import userEvent from '@testing-library/user-event';
import { shellRoot } from './fixtures';

/**
 * The workspace import's SURFACE pins (the D3 card's promise, made an
 * affordance). The kernel-side laws are pinned in `migrate_merge.rs`; the
 * tool-side in the Rust import module. What lives HERE is the consent
 * surface's three refuses-to-lie arms:
 *
 *  1. the act's NAME is composed from the report's own numbers — a button
 *     that says one count and lands another is a lie;
 *  2. the reversal is reachable FROM the outcome (one click, not a
 *     settings hunt);
 *  3. the shell has NO second path to the store's bytes — the component
 *     invokes only the four IPC commands and parses nothing but the
 *     tool's report (structural: a source scan for SQL/store access).
 *
 * The IPC is stubbed exactly as `chat-surface.test.ts` stubs it: the stub
 * stands in for the transport, never for the subject.
 */

const componentSource = readFileSync(
	join(shellRoot, 'src/lib/components/settings/import-section.svelte'),
	'utf8'
);

const codeOf = (source: string): string =>
	source
		.split('\n')
		.filter((line) => {
			const t = line.trim();
			return !t.startsWith('//') && !t.startsWith('*') && !t.startsWith('/*');
		})
		.join('\n');

const INVOKED: string[] = [];
let nextAnswer: unknown = null;
let channelAnswer: unknown = 'direct';
let candidatesRefusal: string | null = null;

let HELD = [
	{ id: 'a', root: '/Users/u/Notes', kind: 'workspace', via: 'panel', light: null, light_errno: null },
	{ id: 'b', root: '/Users/u/Documents/Mail', kind: 'workspace', via: 'panel', light: null, light_errno: null },
	{ id: 'c', root: '/Volumes/Stick', kind: 'workspace', via: 'panel', light: null, light_errno: null },
	{ id: 'd', root: '/Users/u/Clean', kind: 'workspace', via: 'panel', light: null, light_errno: null }
];

const walked = (ingested: number, skipped: number, failed: number, refusedTotal: number) => ({
	state: 'imported',
	report: {
		files: ingested + skipped + failed,
		ingested,
		skipped,
		failed,
		refused: Array.from({ length: Math.min(refusedTotal, 3) }, (_, at) => ({
			path: `/Users/u/Notes/r${at}.md`,
			errno: 13
		})),
		refused_total: refusedTotal
	},
	exitCode: 0,
	stderrTail: [],
	job: null
});

const FOLDER_ANSWERS: Record<string, unknown> = {
	a: { id: 'a', light: 'reading', errno: null, run: walked(1194, 4, 1, 35), unreported: null },
	b: { id: 'b', light: 'asking', errno: 1, run: null, unreported: null },
	c: { id: 'c', light: 'blocked', errno: 13, run: null, unreported: null },
	d: { id: 'd', light: 'reading', errno: null, run: walked(6, 0, 0, 0), unreported: null }
};

const named = (command: string, args?: unknown): string => {
	const given = (args ?? {}) as Record<string, unknown>;
	if ('batchId' in given) return `${command}:${given.batchId as string}`;
	if ('id' in given) return `${command}:${given.id as string}`;
	if ('ids' in given) return `${command}:${(given.ids as string[]).join(',')}`;
	return command;
};

vi.mock('@tauri-apps/api/core', () => ({
	invoke: vi.fn(async (command: string, args?: unknown) => {
		INVOKED.push(named(command, args));
		if (command === 'held_folders') return HELD;
		if (command === 'import_folder') return FOLDER_ANSWERS[(args as { id: string }).id];
		if (command === 'approve_folders') return true;
		if (command === 'import_workspace_candidates') {
			if (candidatesRefusal) throw candidatesRefusal;
			return [
				{ name: 'brain.db', path: '/home/u/.openclaw/workspace/brain.db', sizeBytes: 197_349_376, modifiedEpoch: 0 },
				{ name: 'brain-import-dom-x.db', path: '/home/u/.openclaw/workspace/brain-import-dom-x.db', sizeBytes: 8192, modifiedEpoch: 0 }
			];
		}
		if (command === 'build_channel') return channelAnswer;
		return nextAnswer;
	})
}));

const model = vi.hoisted(() => ({ state: 'ready' }));
vi.mock('#lib/api/kernel-facts.js', () => ({ fetchModelState: vi.fn(async () => model) }));

vi.mock('$paraglide/messages.js', () => {
	const table = new Proxy({}, { get: (_t, key: string) => {
		// parametrized messages render the KEY plus the param values, so the
		// count the button carries is assertable without the real catalogs.
		return (params?: Record<string, unknown>) => {
			const suffix = params ? ` ${Object.values(params).join(' ')}` : '';
			return `${key}${suffix}`;
		};
	}});
	return { m: table };
});

import ImportSection from '../src/lib/components/settings/import-section.svelte';
import FolderImport from '../src/lib/components/settings/folder-import.svelte';
import { noteCredentialChange } from '../src/lib/shell/frame.svelte.js';

/** The tool's OWN report shape — snake_case, byte-for-byte the JSON
 * `brain-server --import` prints (measured on the live wire drive
 * 2026-11-02: a camelCase fixture passed these pins while the real tool's
 * JSON rendered `undefined` into the act button's label — the fixture MUST
 * carry the tool's field names, not the surface's wishes). */
const PLANNED_REPORT = {
	verdict: 'planned',
	source: { path: '/home/u/.openclaw/workspace/brain.db' },
	plan: {
		batch_id: 'wi-2d414d8d6592a7a5',
		knowledge: {
			source_total: 8745,
			to_land: 8609,
			dedupe_live: 0,
			dedupe_target_tombstone: 0,
			source_tombstoned: 136,
			without_content_hash: 0,
			quarantined_to_land: 0
		},
		relationships: { to_land: 21103, skipped_chunk_not_landed: 847 }
	}
};

beforeEach(() => {
	channelAnswer = 'direct';
	candidatesRefusal = null;
});

const COMMITTED_ANSWER = {
	state: 'committed',
	report: {
		...PLANNED_REPORT,
		verdict: 'committed',
		outcome: {
			knowledge_landed: 8609,
			entities_landed: 3786,
			relationships_landed: 21103,
			knowledge_unique_conflicts: 0
		}
	},
	exitCode: 0,
	stderrTail: []
};

describe('the import surface', () => {
	beforeEach(() => {
		INVOKED.length = 0;
		nextAnswer = null;
		vi.stubGlobal('__TAURI_INTERNALS__', {});
	});

	test('the_act_button_carries_the_reports_own_count_and_path', async () => {
		nextAnswer = { state: 'planned', report: PLANNED_REPORT, exitCode: 0, stderrTail: [] };
		render(ImportSection);
		const user = userEvent.setup();
		// pick the real store by name
		const picker = await screen.findByTestId('settings-import-picker');
		await screen.findByRole('option', { name: /brain.db/ });
		await user.selectOptions(picker, 'brain.db');
		await user.click(screen.getByTestId('settings-import-read-report'));
		await screen.findByTestId('settings-import-report');
		// the commit button's NAME carries the report's own number + the
		// chosen name (the consent sentence) — not a static label.
		const commit = screen.getByTestId('settings-import-commit');
		const name = commit.textContent ?? '';
		expect(name).toContain('8609');
		expect(name).toContain('brain.db');
		// and clicking it commits with THE REPORT'S OWN batch id
		nextAnswer = COMMITTED_ANSWER;
		await user.click(commit);
		expect(INVOKED).toContain('import_commit:wi-2d414d8d6592a7a5');
	});

	test('the_reversal_is_reachable_from_the_outcome_one_click', async () => {
		const user = userEvent.setup();
		// The outcome exists only after the session's own commit — the flow
		// the user actually performs: pick → report → commit → undo THERE.
		nextAnswer = { state: 'planned', report: PLANNED_REPORT, exitCode: 0, stderrTail: [] };
		render(ImportSection);
		const picker = await screen.findByTestId('settings-import-picker');
		await screen.findByRole('option', { name: /brain.db/ });
		await user.selectOptions(picker, 'brain.db');
		await user.click(await screen.findByTestId('settings-import-read-report'));
		await screen.findByTestId('settings-import-report');
		nextAnswer = COMMITTED_ANSWER;
		await user.click(screen.getByTestId('settings-import-commit'));
		await screen.findByTestId('settings-import-outcome');
		const undo = await screen.findByTestId('settings-import-revert');
		nextAnswer = {
			state: 'reverted',
			report: { ...PLANNED_REPORT, verdict: 'committed' },
			exitCode: 0,
			stderrTail: []
		};
		await user.click(undo);
		await screen.findByTestId('settings-import-reverted');
		expect(INVOKED.some((call) => call.startsWith('import_revert:wi-'))).toBe(true);
	});

	test('do_nothing_is_always_available_and_the_commit_needs_a_report_first', async () => {
		nextAnswer = { state: 'planned', report: PLANNED_REPORT, exitCode: 0, stderrTail: [] };
		render(ImportSection);
		await screen.findByTestId('settings-import-picker');
		// With nothing chosen and no report rendered, no commit control
		// exists at all — the resting state cannot land bytes.
		expect(screen.queryByTestId('settings-import-commit')).toBeNull();
		expect(screen.queryByTestId('settings-import-revert')).toBeNull();
	});

	test('no_second_sql_path_the_component_invokes_only_the_four_commands', () => {
		const code = codeOf(componentSource);
		for (const banned of ['sqlite', 'SELECT ', 'INSERT ', 'brain.db`', 'readFileSync', 'tauri-plugin-sql']) {
			expect(code.includes(banned), `the import section names ${banned} — the shell has no second path to the store's bytes`).toBe(false);
		}
		const invokes = [...code.matchAll(/invoke(?:<[^>]*>)?\(\s*'([^']+)'/g)].map((mm) => mm[1]);
		expect(new Set(invokes)).toEqual(
			new Set(['build_channel', 'import_workspace_candidates', 'import_report', 'import_commit', 'import_revert'])
		);
	});
});

describe('the folder import', () => {
	beforeEach(() => {
		INVOKED.length = 0;
		vi.stubGlobal('__TAURI_INTERNALS__', {});
	});

	test('the_sentence_carries_its_three_numbers', async () => {
		render(FolderImport);
		const user = userEvent.setup();
		await screen.findByText('/Users/u/Notes');
		await user.click(screen.getByTestId('settings-folders-run'));
		const sentence = await screen.findByTestId('settings-folders-summary');
		expect(sentence.textContent?.trim()).toBe('settings.import.folders.summary 1204 36 2');
		expect(INVOKED.filter((call) => call.startsWith('import_folder:'))).toEqual([
			'import_folder:a',
			'import_folder:b',
			'import_folder:c',
			'import_folder:d'
		]);
	});

	test('files_refused_for_want_of_the_search_model_say_so', async () => {
		for (const [state, shown] of [['failed', 1], ['loading', 1], ['ready', 0]] as const) {
			model.state = state;
			const { unmount } = render(FolderImport);
			await screen.findByText('/Users/u/Notes');
			await userEvent.setup().click(screen.getByTestId('settings-folders-run'));
			await screen.findByTestId('settings-folders-summary');
			expect(screen.queryAllByTestId('settings-folders-model'), state).toHaveLength(shown);
			unmount();
		}
	});

	test('retry_re_runs_the_refused_roots_only', async () => {
		render(FolderImport);
		const user = userEvent.setup();
		await screen.findByText('/Users/u/Notes');
		await user.click(screen.getByTestId('settings-folders-run'));
		await screen.findByTestId('settings-folders-summary');
		INVOKED.length = 0;
		await user.click(screen.getByTestId('settings-folders-retry'));
		await screen.findByTestId('settings-folders-summary');
		expect(INVOKED).toEqual([
			'approve_folders:b,c',
			'import_folder:a',
			'import_folder:b',
			'import_folder:c'
		]);
	});

	test('the_folders_are_those_of_the_store_after_a_run_mode_switch', async () => {
		const before = HELD;
		render(FolderImport);
		const user = userEvent.setup();
		await screen.findByText('/Users/u/Notes');
		await user.click(screen.getByTestId('settings-folders-run'));
		await screen.findByTestId('settings-folders-summary');
		HELD = [{ ...before[3], id: 'd2', root: '/Users/u/Elsewhere' }] as typeof before;
		try {
			noteCredentialChange();
			await screen.findByText('/Users/u/Elsewhere');
			expect(screen.queryByText('/Users/u/Notes')).toBeNull();
			expect(screen.queryByTestId('settings-folders-summary')).toBeNull();
			expect(screen.queryByTestId('settings-folders-retry')).toBeNull();
			expect(INVOKED.filter((call) => call === 'held_folders')).toHaveLength(2);
		} finally {
			HELD = before;
		}
	});

	test('nothing_to_retry_means_no_retry_button', async () => {
		const clean = { ...FOLDER_ANSWERS };
		for (const id of ['a', 'b', 'c']) FOLDER_ANSWERS[id] = FOLDER_ANSWERS.d;
		try {
			render(FolderImport);
			const user = userEvent.setup();
			await screen.findByText('/Users/u/Notes');
			await user.click(screen.getByTestId('settings-folders-run'));
			const sentence = await screen.findByTestId('settings-folders-summary');
			expect(sentence.textContent?.trim()).toBe('settings.import.folders.summary 24 0 0');
			expect(screen.queryByTestId('settings-folders-retry')).toBeNull();
		} finally {
			Object.assign(FOLDER_ANSWERS, clean);
		}
	});

	test('the_folder_import_invokes_only_its_four_commands', () => {
		const source = readFileSync(
			join(shellRoot, 'src/lib/components/settings/folder-import.svelte'),
			'utf8'
		);
		const invokes = [...codeOf(source).matchAll(/call(?:<[^>]*>)?\(\s*'([^']+)'/g)].map((mm) => mm[1]);
		expect(new Set(invokes)).toEqual(
			new Set(['held_folders', 'pick_folder', 'import_folder', 'approve_folders'])
		);
		expect(codeOf(source).includes('invoke(')).toBe(true);
		expect([...codeOf(source).matchAll(/invoke\(/g)].length).toBe(1);
	});
});

describe('the edition decides the import, not the workspace', () => {
	beforeEach(() => {
		INVOKED.length = 0;
		vi.stubGlobal('__TAURI_INTERNALS__', {});
	});

	const settled = async (command: string) => {
		await vi.waitFor(() => expect(INVOKED).toContain(command));
		await new Promise((resolve) => setTimeout(resolve, 0));
		await tick();
	};

	test('a_missing_workspace_still_offers_the_folder_import', async () => {
		candidatesRefusal = 'import_workspace_missing';
		render(ImportSection);
		await settled('import_workspace_candidates');
		expect(screen.getByTestId('settings-folders')).toBeTruthy();
		expect(screen.getByTestId('settings-import-picker')).toBeTruthy();
		expect(screen.queryByTestId('settings-import-inert')).toBeNull();
		expect(screen.queryByTestId('settings-import-refused')).toBeNull();
	});

	test('another_listing_refusal_is_named_and_the_folder_import_stays', async () => {
		candidatesRefusal = 'home_dir: unknown';
		render(ImportSection);
		await settled('import_workspace_candidates');
		expect(screen.getByTestId('settings-folders')).toBeTruthy();
		expect(screen.getByTestId('settings-import-refused').textContent).toContain('home_dir: unknown');
		expect(screen.queryByTestId('settings-import-inert')).toBeNull();
	});

	test('the_store_edition_renders_the_inert_line_and_no_folder_import', async () => {
		channelAnswer = 'mas';
		render(ImportSection);
		await settled('build_channel');
		expect(screen.getByTestId('settings-import-inert')).toBeTruthy();
		expect(screen.queryByTestId('settings-folders')).toBeNull();
		expect(INVOKED).not.toContain('import_workspace_candidates');
		expect(INVOKED).not.toContain('held_folders');
	});
});

test('an_import_tool_with_another_signature_is_named_in_plain_words', async () => {
	candidatesRefusal = 'sidecar_signature_mismatch';
	render(ImportSection);
	expect(await screen.findByText('program.refused.mismatch brain-server')).toBeTruthy();
	expect(screen.queryByText(/settings.import.refused/)).toBeNull();
});
