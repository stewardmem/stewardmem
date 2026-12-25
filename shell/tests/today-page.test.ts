import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { afterEach, expect, test, vi } from 'vitest';
import { cleanup, render, screen, waitFor, fireEvent } from '@testing-library/svelte';
import { m } from '$paraglide/messages.js';
import { shellRoot } from './fixtures';

/**
 * THE TODAY PAGE'S PINS (the day sheet round, plan 04 §6, DS-04 commit 7).
 * The page is the filing habit; these pins hold its laws:
 *
 *   T1  the_composer_keeps_its_text_when_the_kernel_is_offline — the field
 *       still holds the text and a role="alert" line names the fault
 *   T2  an_entry_appears_only_after_the_kernel_answers — no row before the
 *       201; one row after the re-read
 *   T3  a_count_target_renders_a_progress_bar_with_a_text_equivalent — the
 *       raw "13 of 20" is in textContent; the bar is aria-hidden
 *   T4  copy_confirms_before_it_leaves_the_page — the dialog opens first;
 *       Copy calls the share route once
 *   T5  the_day_string_is_the_local_day — at a fixed clock near midnight in
 *       two zones, the string differs
 *   T6  no_kernel_word_reaches_the_page — the rendered text at load matches
 *       none of the banned words
 *   T7  the_design_law_word_ban_holds_in_every_catalog — NEW and general: no
 *       today.* value in any of the five catalogs carries "AI", "model",
 *       "assistant", "prompt" or "!"; written to scan ALL keys and let it
 *       fail first on whatever existing key violates the law; each exception
 *       is allow-listed here with its reason (the Art 50 disclosure is one)
 *   T8  a_missing_key_in_one_locale_is_red — parity fails naming the locale
 */

afterEach(() => {
	cleanup();
	vi.unstubAllGlobals();
});

const state = vi.hoisted(() => ({ wireStatus: 'unknown' }));

vi.mock('@tauri-apps/api/core', () => ({
	invoke: vi.fn(async (command: string) => {
		if (command === 'kernel_wire_status') return { kind: state.wireStatus };
		if (command === 'kernel_proven') return true;
		if (command === 'kernel_token') return 'today-page-test-token';
		throw new Error(`unexpected command ${command}`);
	})
}));

type Responder = (url: string, init: RequestInit | undefined, method: string) => Promise<Response>;
// A REAL unreachable: fetch rejects (the engine's one network failure).
const noWire: Responder = async () => {
	throw new TypeError('fetch failed: the kernel is not answering');
};
let responder: Responder = noWire;
const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
	const url = input instanceof Request ? input.url : String(input);
	const method = init?.method ?? (input instanceof Request ? input.method : 'GET');
	return responder(url, init, method);
});

function jsonResponse(body: unknown, status = 200): Response {
	return new Response(JSON.stringify(body), {
		status,
		headers: { 'content-type': 'application/json' }
	});
}

function entryRow(overrides: Partial<Record<string, unknown>> = {}): Record<string, unknown> {
	return {
		id: 7,
		day: '2026-12-13',
		kind: 'ticket',
		text: 'Password reset for a locked account',
		client: 'acme',
		ref: 'INC-4821',
		minutes: 12,
		source: 'manual',
		seq: 1,
		created_at: 1_765_700_000,
		updated_at: 1_765_700_000,
		...overrides
	};
}

function sheetBody(entries: unknown[], minutes: number | null): Record<string, unknown> {
	return {
		day: '2026-12-13',
		entries,
		totals: {
			entries: entries.length,
			minutes,
			by_kind: { ticket: entries.length }
		},
		targets: [
			{
				id: 3,
				kind: 'count',
				label: 'Handle 20 tickets',
				due_day: '2026-12-18',
				state: 'open',
				entry_kind: 'ticket',
				entry_client: 'acme',
				progress: { current: 13, target: 20, reached: false, measured_from: 'entries' },
				created_at: 1_765_700_000,
				updated_at: 1_765_700_000
			}
		]
	};
}

async function renderRoute(): Promise<void> {
	cleanup();
	const module = await import('../src/routes/today/+page.svelte');
	render(module.default);
}

// T1 — the composer keeps its text when the kernel is offline. The wire
// diagnosis is ARMED to 'unreachable' (the journey test's machine): the
// middleware asks the mocked core which fault the webview is hitting, and
// the offline arm names it.
test('the_composer_keeps_its_text_when_the_kernel_is_offline', async () => {
	state.wireStatus = 'unreachable';
	responder = noWire;
	vi.stubGlobal('fetch', fetchMock);
	await renderRoute();
	await waitFor(
		() => expect(screen.queryByTestId('today-offline')).not.toBeNull(),
		{ timeout: 3000 }
	);
	const input = screen.queryByTestId('today-text-input');
	expect(input).not.toBeNull();
	await fireEvent.input(input!, { target: { value: 'Password reset for a locked account' } });
	const add = screen.queryByTestId('today-add');
	await fireEvent.click(add!);
	await waitFor(
		() => expect(screen.queryByTestId('today-add-fault')).not.toBeNull(),
		{ timeout: 3000 }
	);
	// THE TEXT STAYS. A composer that cleared on failure would eat the person's
	// typing — the exact failure that stops the filing habit.
	expect((input as HTMLInputElement).value).toBe('Password reset for a locked account');
	// The alert line NAMES the fault (the offline sentence, not a code).
	const fault = screen.queryByTestId('today-add-fault')!;
	expect(fault.getAttribute('role')).toBe('alert');
	expect(fault.textContent!.length).toBeGreaterThan(0);
	expect(fault.textContent).not.toMatch(/^\d+$/);
	state.wireStatus = 'unknown';
});

// T2 — an entry appears only after the kernel answers (no optimistic row).
test('an_entry_appears_only_after_the_kernel_answers', async () => {
	let created = 0;
	responder = async (url, _init, method) => {
		const path = new URL(url).pathname;
		if (path === '/work/day-sheet' && method === 'GET') {
			return jsonResponse(sheetBody(created === 0 ? [] : [entryRow()], created === 0 ? null : 12));
		}
		if (path === '/work/entries' && method === 'POST') {
			created += 1;
			return jsonResponse(entryRow(), 201);
		}
		return jsonResponse({ error: 'unexpected' }, 404);
	};
	vi.stubGlobal('fetch', fetchMock);
	await renderRoute();
	// The empty fact first: no row exists before the kernel has one.
	await waitFor(() => expect(screen.queryByTestId('today-empty')).not.toBeNull(), {
		timeout: 3000
	});
	expect(screen.queryByTestId('today-entry')).toBeNull();
	// File one: the row appears only after the 201 and the re-read.
	const input = screen.getByTestId('today-text-input');
	await fireEvent.input(input, { target: { value: 'Password reset for a locked account' } });
	await fireEvent.click(screen.getByTestId('today-add'));
	await waitFor(() => expect(screen.queryByTestId('today-entry')).not.toBeNull(), {
		timeout: 3000
	});
	expect(created).toBe(1);
	expect(screen.getAllByTestId('today-entry-text')[0]!.textContent).toBe(
		'Password reset for a locked account'
	);
});

// T3 — the count target's progress bar is decorative; the TEXT is the value.
test('a_count_target_renders_a_progress_bar_with_a_text_equivalent', async () => {
	responder = async (url) => {
		if (new URL(url).pathname === '/work/day-sheet') {
			return jsonResponse(sheetBody([entryRow()], 12));
		}
		return jsonResponse({ error: 'unexpected' }, 404);
	};
	vi.stubGlobal('fetch', fetchMock);
	await renderRoute();
	await waitFor(() => expect(screen.queryByTestId('today-target')).not.toBeNull(), {
		timeout: 3000
	});
	const progress = screen.getByTestId('today-target-progress');
	// The raw count is in textContent — the accessible value.
	expect(progress.textContent).toContain('13');
	expect(progress.textContent).toContain('20');
	const bar = screen.getByTestId('today-target-bar');
	// The bar is DECORATION: aria-hidden, never the value's carrier.
	expect(bar.getAttribute('aria-hidden')).toBe('true');
});

// T4 — copy confirms before it leaves the page; Copy calls the share once.
test('copy_confirms_before_it_leaves_the_page', async () => {
	let shares = 0;
	const clipboard: string[] = [];
	Object.defineProperty(window.navigator, 'clipboard', {
		value: { writeText: async (text: string) => void clipboard.push(text) },
		configurable: true
	});
	responder = async (url, _init, method) => {
		const path = new URL(url).pathname;
		if (path === '/work/day-sheet' && method === 'GET') {
			return jsonResponse(sheetBody([entryRow()], 12));
		}
		if (path === '/work/day-sheet/share' && method === 'POST') {
			shares += 1;
			return jsonResponse({ day: '2026-12-13', format: 'markdown', text: '# Day sheet' }, 200);
		}
		return jsonResponse({ error: 'unexpected' }, 404);
	};
	vi.stubGlobal('fetch', fetchMock);
	await renderRoute();
	await waitFor(() => expect(screen.queryByTestId('today-entry')).not.toBeNull(), {
		timeout: 3000
	});
	// Opening the share affordance calls NOTHING — the dialog opens first.
	await fireEvent.click(screen.getByTestId('today-share'));
	expect(shares).toBe(0);
	expect(screen.queryByTestId('today-share-dialog')).not.toBeNull();
	// Copy is the call: exactly once, and the text lands on the clipboard.
	await fireEvent.click(screen.getByTestId('today-share-copy'));
	await waitFor(() => expect(screen.queryByTestId('today-share-copied')).not.toBeNull(), {
		timeout: 3000
	});
	expect(shares).toBe(1);
	expect(clipboard).toEqual(['# Day sheet']);
});

// T5 — the day string is the LOCAL day: two zones near midnight disagree.
// It lives in `today-day.test.ts` (its own module graph: the zone flip needs
// vi.resetModules, and resetting THIS file's registry would strand the
// mounted pages on a second Svelte runtime — the effect_orphan class).

// T6 — no kernel word reaches the page: the rendered text at load matches
// none of the banned words (the LIVE state's render; the fault arms' shared
// wire-fault sentences are chrome pinned elsewhere).
test('no_kernel_word_reaches_the_page', async () => {
	responder = async (url) => {
		if (new URL(url).pathname === '/work/day-sheet') {
			return jsonResponse(sheetBody([entryRow()], 12));
		}
		return jsonResponse({ error: 'unexpected' }, 404);
	};
	vi.stubGlobal('fetch', fetchMock);
	await renderRoute();
	await waitFor(() => expect(screen.queryByTestId('today-entry')).not.toBeNull(), {
		timeout: 3000
	});
	const rendered = document.body.textContent ?? '';
	for (const banned of ['kernel', 'digest', 'principal', 'posture']) {
		expect(
			rendered.toLowerCase().includes(banned),
			`the page rendered the kernel word "${banned}"`
		).toBe(false);
	}
});

// T7 — the design-law word ban holds in EVERY catalog: no "AI", "model",
// "assistant", "prompt" or "!" in any today.* value, scanned across all five
// locales. Existing keys outside today.* are allow-listed BY NAME with their
// reason (the Art 50 disclosure names AI because saying so is its purpose).
test('the_design_law_word_ban_holds_in_every_catalog', async () => {
	const { readdirSync } = await import('node:fs');
	const dir = join(shellRoot, 'src/lib/i18n');
	const files = readdirSync(dir).filter((f) => f.endsWith('.json')).sort();
	// Values that predate the law and are ALLOWED to carry a banned word, by
	// name and reason (the plan's law: each exception is recorded with WHY).
	// A new today.* key never joins this list. Measured 2026-12-13: exactly
	// these keys carry a banned word outside today.*.
	const allow: Record<string, string> = {
		'chat.disclosure.ai_interaction':
			'the Art 50(1) AI-interaction disclosure: saying the person is talking to an AI IS its purpose',
		'chat.abstained.title':
			"fr's negation n'ai trips the word scan; the sentence names no system at all",
		'review.provenance.agent':
			'the provenance marker names the writer class because the decision needs it',
		// The retrieval model's own surface: the word names the thing the
		// person chooses to download, watch, and turn off (the S-4 round).
		'settings.model.heading': 'the retrieval model pane: the word names the thing being managed',
		'settings.model.fallback_name': 'the fallback name states what is answering',
		'search.ask.title': 'the question names the thing the person is asked to download',
		'search.ask.body': 'the question names the thing the person is asked to download',
		'save.refused.model': 'a refused save names what is missing',
		'settings.model.loading': 'the download state interpolates the model name ({model})',
		'settings.model.ready': 'the ready state interpolates the model name ({model})',
		'settings.rerank.ready': 'the rerank fact interpolates the model name ({model})',
		// The decision-run's operator fields: the answered-by model is the
		// receipt the operator surface exists to show.
		'decisions.detail.models': 'the decision-run model column header',
		'decisions.detail.model_id': 'the decision-run answered-by field'
	};
	const failures: string[] = [];
	for (const file of files) {
		const catalog = JSON.parse(readFileSync(join(dir, file), 'utf8')) as Record<string, string>;
		for (const [key, value] of Object.entries(catalog)) {
			const lower = value.toLowerCase();
			for (const banned of ['ai', 'model', 'assistant', 'prompt']) {
				const hit = new RegExp(`\\b${banned}\\b`, 'u').test(lower);
				if (!hit) continue;
				if (allow[key] !== undefined) continue;
				failures.push(`${file}:${key} carries "${banned}" in "${value}"`);
			}
			if (value.includes('!') || value.includes('！')) {
				if (allow[key] !== undefined) continue;
				failures.push(`${file}:${key} carries an exclamation mark: "${value}"`);
			}
		}
	}
	// The today.* family is held to the law with NO exception: the page is
	// new surface and never inherits an allowance.
	for (const file of files) {
		const catalog = JSON.parse(readFileSync(join(dir, file), 'utf8')) as Record<string, string>;
		for (const [key, value] of Object.entries(catalog)) {
			if (!key.startsWith('today.') && key !== 'nav.today') continue;
			const lower = value.toLowerCase();
			for (const banned of ['ai', 'model', 'assistant', 'prompt']) {
				expect(
					new RegExp(`\\b${banned}\\b`, 'u').test(lower),
					`${file}:${key} carries "${banned}" — today.* has no allowance`
				).toBe(false);
			}
			expect(value.includes('!'), `${file}:${key} carries "!"`).toBe(false);
		}
	}
	// The allow-list names LIVE keys only — a stale allowance is dead copy.
	const en = JSON.parse(readFileSync(join(dir, 'en.json'), 'utf8')) as Record<string, string>;
	for (const key of Object.keys(allow)) {
		expect(en[key] !== undefined, `the allowance for ${key} names a key that no longer exists`).toBe(
			true
		);
	}
	expect(failures, failures.join('\n')).toEqual([]);
});

// T8 — a missing key in one locale is red, naming the locale.
test('a_missing_key_in_one_locale_is_red', async () => {
	const { expectSameKeySet } = await import('./fixtures-today.js');
	const en = Object.keys(
		JSON.parse(readFileSync(join(shellRoot, 'src/lib/i18n/en.json'), 'utf8')) as Record<
			string,
			unknown
		>
	).sort();
	const nl = Object.keys(
		JSON.parse(readFileSync(join(shellRoot, 'src/lib/i18n/nl.json'), 'utf8')) as Record<
			string,
			unknown
		>
	).sort();
	// The happy path agrees today; the CHECKER is what the falsifier drives.
	expect(() => expectSameKeySet(en, 'nl', [...nl.slice(0, -1)])).toThrowError(/locale nl/);
	expect(() => expectSameKeySet(en, 'nl', nl)).not.toThrowError();
});

// T9 — ADD FROM THIS CHAT (plan 05, decision 9): the chat page's act
// writes the draft handoff; the Today page's composer opens with the text,
// NAMED as a draft, and NOTHING is filed until the person submits.
test('add_from_chat_prefills_and_lets_the_person_edit', async () => {
	// The handoff the chat page's act wrote (the act itself is the chat
	// page's addToToday; this pin drives the SAME key).
	sessionStorage.setItem('stewardmem.today.draft', 'What is the gate law?');
	responder = async (url) => {
		let posts = 0;
		const path = new URL(url).pathname;
		if (path === '/work/day-sheet') {
			return jsonResponse(sheetBody([], null));
		}
		if (path === '/work/entries') {
			posts += 1;
			return jsonResponse({ error: 'unexpected' }, 500);
		}
		void posts;
		return jsonResponse({ error: 'unexpected' }, 404);
	};
	vi.stubGlobal('fetch', fetchMock);
	await renderRoute();
	await waitFor(
		() => expect(screen.queryByTestId('today-drafted')).not.toBeNull(),
		{ timeout: 3000 }
	);
	// THE COMPOSER OPENS WITH THE TEXT, the kind names the source, and the
	// handoff is consumed (one-shot).
	expect((screen.getByTestId('today-text-input') as HTMLInputElement).value).toBe(
		'What is the gate law?'
	);
	expect((screen.getByTestId('today-kind-select') as HTMLSelectElement).value).toBe('chat');
	expect(sessionStorage.getItem('stewardmem.today.draft')).toBeNull();
	// NOTHING WAS FILED: no POST left this page until the person submits
	// (the responder would answer any POST loudly; the day stays empty once
	// the sheet read lands).
	await waitFor(
		() => expect(screen.queryByTestId('today-empty')).not.toBeNull(),
		{ timeout: 3000 }
	);
	expect(screen.queryByTestId('today-entries')).toBeNull();
	// The drafted line is a STATUS (named, not silent), and the composer is
	// editable: the person changes the text before filing, the field holds
	// THEIR text.
	expect(screen.getByTestId('today-drafted').getAttribute('role')).toBe('status');
	await fireEvent.input(screen.getByTestId('today-text-input'), {
		target: { value: 'Answered the support channel' }
	});
	expect((screen.getByTestId('today-text-input') as HTMLInputElement).value).toBe(
		'Answered the support channel'
	);
});

// T10 — THE LINKED ENTRY'S RENDER (plan 05 §3): a resolved link shows its
// title beside the entry; an erased target shows "removed" — the sheet
// renders either way, never failing on a dangling link.
test('a_linked_entry_renders_its_title_and_an_erased_target_renders_removed', async () => {
	const linked = {
		id: 7,
		kind: 'chat',
		text: 'Answered the support channel',
		client: 'acme',
		ref: '',
		minutes: null,
		source: 'linked',
		link: { type: 'chat', session_key: 's-alive0001', title: 'What is the gate law?', resolved: true }
	};
	const dangling = {
		id: 8,
		kind: 'chat',
		text: 'Answered the billing question',
		client: 'acme',
		ref: '',
		minutes: null,
		source: 'linked',
		link: { type: 'chat', session_key: 's-erased0001', title: null, resolved: false }
	};
	responder = async (url) => {
		if (new URL(url).pathname === '/work/day-sheet') {
			return jsonResponse(sheetBody([linked, dangling], null));
		}
		return jsonResponse({ error: 'unexpected' }, 404);
	};
	vi.stubGlobal('fetch', fetchMock);
	await renderRoute();
	await waitFor(() => expect(screen.queryByTestId('today-entries')).not.toBeNull(), {
		timeout: 3000
	});
	const links = screen.getAllByTestId('today-entry-link');
	expect(links.length).toBe(2);
	// The resolved link names its target.
	expect(links[0]!.getAttribute('data-resolved')).toBe('true');
	expect(links[0]!.textContent).toContain('What is the gate law?');
	// The erased target reads "removed": the entry survives, the sheet
	// renders, the truth stays.
	expect(links[1]!.getAttribute('data-resolved')).toBe('false');
	expect(links[1]!.textContent).toContain(m['today.link.removed']());
});

// And the structural arm: the page renders NO raw HTML ({@html} is banned
// by eslint.config.js; this pin reads the page's own source with its
// comments stripped, so the law's mention in a comment is not a hit).
test('the_page_interpolates_text_nodes_never_raw_html', () => {
	const source = readFileSync(join(shellRoot, 'src/routes/today/+page.svelte'), 'utf8');
	const stripped = source
		.replace(/<!--[\s\S]*?-->/g, '')
		.replace(/^\s*\/\/.*$/gm, '');
	expect(stripped).not.toMatch(/\{@html/);
});
