import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { beforeEach, describe, expect, test, vi } from 'vitest';
import { render, screen } from '@testing-library/svelte';
import userEvent from '@testing-library/user-event';
import { shellRoot } from './fixtures';
import { INGEST_MAX_BYTES } from '../src/lib/api/ingest';

/**
 * The ingest section's surface pins. The kernel's two success arms are the
 * subject: a 200 that lands rows renders the landed sentence, while a 202
 * renders "Filed for review" and can NEVER carry a stored/stored-away
 * wording — the human gate is the product's law, so the GUI's own test
 * refuses to let the copy blur it. A refusal always names a reason (the
 * kernel's message, the fault's sentence, or the status), an over-cap text
 * is refused BEFORE any wire call, and an unreachable kernel is honest
 * about nothing being stored or lost.
 *
 * The catalogs are REAL (no paraglide mock): the copy law is pinned in the
 * same stroke as the behavior. Only `fetch` and the Tauri core are stubbed.
 *
 * MEASURED (credential-self-heal, re-measured here): openapi-fetch captures
 * `globalThis.fetch` at CLIENT CREATION (dist line 12), so the stub must
 * exist BEFORE the client module's first import. It is installed once in a
 * hoisted block and its HANDLER mutates per test; resetting the module
 * registry was tried and rejected (it poisons paraglide's compiled state).
 */

/** The hoisted stub state, mutated per test. */
const fetchState = vi.hoisted(() => ({
	calls: 0,
	handler: (_url: string, _request: Request): Promise<Response> =>
		Promise.resolve(new Response('{}', { status: 404 }))
}));

vi.hoisted(() => {
	vi.stubGlobal(
		'fetch',
		vi.fn(async (input: RequestInfo | URL) => {
			fetchState.calls += 1;
			const request = input instanceof Request ? input : new Request(String(input));
			return await fetchState.handler(request.url, request);
		})
	);
});

function stubFetch(handler: (url: string, request: Request) => Promise<Response>): void {
	fetchState.calls = 0;
	fetchState.handler = handler;
}

function jsonResponse(body: unknown, status = 200): Response {
	return new Response(JSON.stringify(body), {
		status,
		headers: { 'content-type': 'application/json' }
	});
}

/** The Tauri core: only the wire diagnosis and the token read. */
let wireStatusKind: string = 'unknown';
let channel: string | null = 'direct';

vi.mock('@tauri-apps/api/core', () => ({
	invoke: vi.fn(async (command: string) => {
		if (command === 'kernel_wire_status') return { kind: wireStatusKind };
		if (command === 'kernel_proven') return true;
		if (command === 'build_channel') {
			if (channel === null) throw new Error('the core did not answer');
			return channel;
		}
		if (command === 'kernel_token') return 'ingest-section-test-token';
		throw new Error(`unexpected command ${command}`);
	})
}));

import IngestSection from '../src/lib/components/settings/ingest-section.svelte';

/** Comment-stripped source, for structural pins (import-section's idiom). */
const componentSource = readFileSync(
	join(shellRoot, 'src/lib/components/settings/ingest-section.svelte'),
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

/** Set a bound field's value without a keystroke-by-keystroke type (the
 * over-cap text is over a megabyte); the input event drives Svelte's bind. */
function setValue(testId: string, value: string): void {
	const field = screen.getByTestId(testId) as HTMLTextAreaElement | HTMLInputElement;
	field.value = value;
	field.dispatchEvent(new Event('input', { bubbles: true }));
}

const tauriWindow = window as unknown as Record<string, unknown>;

beforeEach(() => {
	wireStatusKind = 'unknown';
	channel = 'direct';
});

describe('the ingest surface', () => {
	test('memory_landed_renders_the_counts_and_sends_the_raw_text', async () => {
		const user = userEvent.setup();
		let sentBody = '';
		stubFetch(async (url, request) => {
			expect(url).toContain('/ingest/memory');
			sentBody = await request.text();
			return jsonResponse({
				status: 'success',
				chunk_id: 7,
				chunk_ids: [7, 8],
				entries_added: 2,
				duplicates_skipped: 0,
				quarantined_chunk_ids: []
			});
		});
		render(IngestSection);
		setValue('settings-ingest-text', 'two facts to keep');
		await user.click(screen.getByTestId('settings-ingest-submit'));
		const outcome = await screen.findByTestId('settings-ingest-outcome');
		// The wire carried the TEXT ITSELF (text/plain), not a JSON string.
		expect(sentBody).toBe('two facts to keep');
		// The real catalog sentence carries the kernel's own numbers.
		expect(outcome.textContent).toContain('Stored: 2 memories');
	});

	test('a_202_proposal_is_filed_not_stored', async () => {
		const user = userEvent.setup();
		stubFetch(async () =>
			jsonResponse({ success: true, status: 'proposal_pending', proposal_id: 5 }, 202)
		);
		render(IngestSection);
		setValue('settings-ingest-text', 'a fact awaiting approval');
		await user.click(screen.getByTestId('settings-ingest-submit'));
		const proposed = await screen.findByTestId('settings-ingest-proposed');
		expect(proposed.textContent).toContain('Filed for review');
		expect(proposed.textContent).toContain('5');
		// THE COPY LAW: a pending proposal is never worded as stored.
		expect(proposed.textContent).not.toMatch(/Stored/);
		expect(screen.queryByTestId('settings-ingest-outcome')).toBeNull();
	});

	test('the_store_channel_proposes_and_the_direct_channel_stores', async () => {
		const user = userEvent.setup();
		const sent: { path: string; body: string }[] = [];
		stubFetch(async (url, request) => {
			const path = new URL(url).pathname;
			sent.push({ path, body: await request.text() });
			if (path === '/ingest/proposal') return jsonResponse({ id: 5, status: 'pending' });
			return jsonResponse({
				status: 'success',
				chunk_id: 7,
				chunk_ids: [7],
				entries_added: 1,
				duplicates_skipped: 0,
				quarantined_chunk_ids: []
			});
		});
		tauriWindow.__TAURI_INTERNALS__ = {};
		try {
			const direct = render(IngestSection);
			setValue('settings-ingest-text', 'one fact');
			await user.click(screen.getByTestId('settings-ingest-submit'));
			await screen.findByTestId('settings-ingest-outcome');
			expect(sent).toEqual([{ path: '/ingest/memory', body: 'one fact' }]);
			expect(screen.getByTestId('settings-ingest-note').textContent).not.toMatch(/On this edition/);
			direct.unmount();

			channel = 'mas';
			sent.length = 0;
			render(IngestSection);
			setValue('settings-ingest-text', 'one fact');
			await user.click(screen.getByTestId('settings-ingest-submit'));
			const filed = await screen.findByTestId('settings-ingest-proposed');
			expect(filed.textContent).toBe('Saved for your review.');
			expect(screen.queryByTestId('settings-ingest-outcome')).toBeNull();
			expect(screen.getByTestId('settings-ingest-note').textContent).toBe(
				'On this edition what you add waits in Review until you approve it.'
			);
			expect(sent.map(({ path, body }) => ({ path, body: JSON.parse(body) }))).toEqual([
				{ path: '/ingest/proposal', body: { content: 'one fact', kind: 'fact' } }
			]);

			sent.length = 0;
			await user.selectOptions(screen.getByTestId('settings-ingest-kind'), 'markdown');
			setValue('settings-ingest-markdown', '# Notes\n\ntyped by hand');
			setValue('settings-ingest-title', 'My notes');
			await user.click(screen.getByTestId('settings-ingest-submit'));
			await vi.waitFor(() => expect(sent.length).toBe(1));
			expect(sent[0]!.path).toBe('/ingest/proposal');
			expect(JSON.parse(sent[0]!.body)).toEqual({
				content: '# Notes\n\ntyped by hand',
				kind: 'fact',
				title: 'My notes'
			});

			await user.selectOptions(screen.getByTestId('settings-ingest-kind'), 'pdf');
			expect(screen.getByTestId('settings-ingest-note').textContent).not.toMatch(/On this edition/);
		} finally {
			delete tauriWindow.__TAURI_INTERNALS__;
		}
	});

	test.each([
		['the edition call rejects', null],
		['the edition call gives an unexpected answer', 'testflight']
	])('an_unreadable_edition_waits_in_review_and_says_why: %s', async (_case, answer) => {
		channel = answer;
		const user = userEvent.setup();
		const sent: { path: string; body: Record<string, unknown> }[] = [];
		stubFetch(async (url, request) => {
			sent.push({ path: new URL(url).pathname, body: await request.json() });
			return jsonResponse({ id: 5, status: 'pending' });
		});
		tauriWindow.__TAURI_INTERNALS__ = {};
		try {
			render(IngestSection);
			await vi.waitFor(() =>
				expect(screen.getByTestId('settings-ingest-note').textContent).toMatch(/waits in Review/)
			);
			setValue('settings-ingest-text', 'one fact');
			await user.click(screen.getByTestId('settings-ingest-submit'));
			const filed = await screen.findByTestId('settings-ingest-proposed');
			expect(filed.textContent).toBe(
				'Saved for your review, because the app could not tell which edition it is.'
			);
			expect(screen.queryByTestId('settings-ingest-outcome')).toBeNull();

			await user.selectOptions(screen.getByTestId('settings-ingest-kind'), 'markdown');
			setValue('settings-ingest-markdown', '# Notes\n\ntyped by hand');
			setValue('settings-ingest-title', 'My notes');
			await user.click(screen.getByTestId('settings-ingest-submit'));
			await vi.waitFor(() => expect(sent.length).toBe(2));

			const why = 'The app could not read its edition, so this text waits in Review.';
			expect(sent).toEqual([
				{
					path: '/ingest/proposal',
					body: { content: 'one fact', kind: 'fact', source_prompt: why }
				},
				{
					path: '/ingest/proposal',
					body: {
						content: '# Notes\n\ntyped by hand',
						kind: 'fact',
						title: 'My notes',
						source_prompt: why
					}
				}
			]);

			await vi.waitFor(() =>
				expect(screen.getByTestId('settings-ingest-submit').hasAttribute('disabled')).toBe(false)
			);
			setValue('settings-ingest-markdown', 'x'.repeat(10_001));
			await user.click(screen.getByTestId('settings-ingest-submit'));
			const refusal = await screen.findByTestId('settings-ingest-refusal');
			expect(refusal.textContent).toContain('10 kB');
			expect(sent.length, 'a refused text goes nowhere').toBe(2);
		} finally {
			delete tauriWindow.__TAURI_INTERNALS__;
		}
	});

	test('on_the_store_channel_a_text_over_the_proposal_cap_is_refused_and_never_cut', async () => {
		channel = 'mas';
		const user = userEvent.setup();
		stubFetch(async () => jsonResponse({ id: 5, status: 'pending' }));
		tauriWindow.__TAURI_INTERNALS__ = {};
		try {
			render(IngestSection);
			setValue('settings-ingest-text', 'x'.repeat(10_001));
			await user.click(screen.getByTestId('settings-ingest-submit'));
			const refusal = await screen.findByTestId('settings-ingest-refusal');
			expect(refusal.textContent).toContain('10 kB');
			expect(fetchState.calls).toBe(0);
		} finally {
			delete tauriWindow.__TAURI_INTERNALS__;
		}
	});

	test('a_named_400_refusal_carries_the_kernel_message', async () => {
		const user = userEvent.setup();
		stubFetch(async () =>
			jsonResponse(
				{
					success: false,
					status: 'error',
					code: 'entry_too_large',
					message: 'memory entry too large (20000 chars; limit 10000)'
				},
				400
			)
		);
		render(IngestSection);
		setValue('settings-ingest-text', 'too much');
		await user.click(screen.getByTestId('settings-ingest-submit'));
		const refusal = await screen.findByTestId('settings-ingest-refusal');
		expect(refusal.textContent).toContain('memory entry too large (20000 chars; limit 10000)');
	});

	test('a_save_refused_for_want_of_the_search_model_says_so_in_words', async () => {
		stubFetch(async () =>
			jsonResponse({ error: { code: 'model_not_ready', message: 'embedder load failed: raw' } }, 503)
		);
		render(IngestSection);
		setValue('settings-ingest-text', 'Plant the beans.');
		await userEvent.setup().click(screen.getByTestId('settings-ingest-submit'));
		const refusal = await screen.findByTestId('settings-ingest-refusal');
		expect(refusal.textContent).toContain('the search model is not ready');
		expect(refusal.textContent).not.toMatch(/raw|model_not_ready|503/);
	});

	test('an_unreachable_kernel_is_offline_and_honest', async () => {
		const user = userEvent.setup();
		wireStatusKind = 'unreachable';
		stubFetch(async () => {
			throw new TypeError('fetch failed');
		});
		render(IngestSection);
		setValue('settings-ingest-text', 'anything');
		await user.click(screen.getByTestId('settings-ingest-submit'));
		const offline = await screen.findByTestId('settings-ingest-offline');
		expect(offline.textContent).toContain('not answering');
		expect(offline.textContent).not.toMatch(/Stored/);
	});

	test('an_over_cap_text_is_refused_before_any_wire_call', async () => {
		const user = userEvent.setup();
		stubFetch(async () => jsonResponse({ status: 'success' }));
		render(IngestSection);
		setValue('settings-ingest-text', 'a'.repeat(INGEST_MAX_BYTES + 1));
		await user.click(screen.getByTestId('settings-ingest-submit'));
		const refusal = await screen.findByTestId('settings-ingest-refusal');
		expect(refusal.textContent).toContain('Too large');
		expect(refusal.textContent).toContain('1 MB');
		expect(fetchState.calls).toBe(0);
	});

	test('markdown_without_a_document_id_is_malformed', async () => {
		const user = userEvent.setup();
		stubFetch(async () => jsonResponse({ success: true, id: 1, chunks_inserted: 1 }));
		render(IngestSection);
		await user.selectOptions(screen.getByTestId('settings-ingest-kind'), 'markdown');
		setValue('settings-ingest-markdown', '# no id');
		await user.click(screen.getByTestId('settings-ingest-submit'));
		await screen.findByTestId('settings-ingest-malformed');
		expect(fetchState.calls).toBe(1);
	});

	test('markdown_landed_carries_the_title_and_names_the_document', async () => {
		const user = userEvent.setup();
		let sentBody: Record<string, unknown> = {};
		stubFetch(async (url, request) => {
			expect(url).toContain('/ingest/markdown');
			sentBody = (await request.json()) as Record<string, unknown>;
			return jsonResponse({
				success: true,
				id: 41,
				document_id: 'a1b2c3d4e5f60718',
				chunks_inserted: 5,
				chunks_duplicate: 0,
				edges_skipped: 1,
				total_chunks: 5
			});
		});
		render(IngestSection);
		await user.selectOptions(screen.getByTestId('settings-ingest-kind'), 'markdown');
		setValue('settings-ingest-markdown', '# a document');
		setValue('settings-ingest-title', 'a document');
		await user.click(screen.getByTestId('settings-ingest-submit'));
		const outcome = await screen.findByTestId('settings-ingest-outcome');
		expect(sentBody['content']).toBe('# a document');
		expect(sentBody['title']).toBe('a document');
		expect(outcome.textContent).toContain('a1b2c3d4e5f60718');
	});

	test('a_pdf_uploads_as_base64_in_json_and_lands_with_its_facts', async () => {
		const user = userEvent.setup();
		let sentBody: Record<string, unknown> = {};
		stubFetch(async (url, request) => {
			expect(url).toContain('/ingest/document');
			sentBody = (await request.json()) as Record<string, unknown>;
			return jsonResponse({
				success: true,
				status: 'created',
				document_id: 9,
				tier: 'text-layer',
				pages: 3,
				entries_added: 4,
				duplicates_skipped: 1,
				quarantined_chunk_ids: [],
				chunk_ids: []
			});
		});
		render(IngestSection);
		await user.selectOptions(screen.getByTestId('settings-ingest-kind'), 'pdf');
		const pdfBytes = new Uint8Array([0x25, 0x50, 0x44, 0x46]);
		await user.upload(
			screen.getByTestId('settings-ingest-file'),
			new File([pdfBytes], 'scan.pdf', { type: 'application/pdf' })
		);
		setValue('settings-ingest-title', 'a scan');
		await user.click(screen.getByTestId('settings-ingest-submit'));
		const outcome = await screen.findByTestId('settings-ingest-outcome');
		// base64-in-JSON is the wire (the auth.rs idiom): '%PDF' rides encoded.
		expect(sentBody['data']).toBe('JVBERg==');
		expect(sentBody['title']).toBe('a scan');
		expect(outcome.textContent).toContain('3 pages');
		expect(outcome.textContent).toContain('4 memories');
	});

	test('a_pdf_without_a_title_is_refused_before_any_wire_call', async () => {
		const user = userEvent.setup();
		stubFetch(async () => jsonResponse({ status: 'created' }));
		render(IngestSection);
		await user.selectOptions(screen.getByTestId('settings-ingest-kind'), 'pdf');
		const pdfBytes = new Uint8Array([0x25, 0x50, 0x44, 0x46]);
		await user.upload(
			screen.getByTestId('settings-ingest-file'),
			new File([pdfBytes], 'scan.pdf', { type: 'application/pdf' })
		);
		await user.click(screen.getByTestId('settings-ingest-submit'));
		const refusal = await screen.findByTestId('settings-ingest-refusal');
		expect(refusal.textContent).toContain('title');
		expect(fetchState.calls).toBe(0);
	});

	test('the_section_reaches_the_kernel_only_through_the_typed_contract', () => {
		const code = codeOf(componentSource);
		// The one-wire law (D5): no raw fetch, no hand-named endpoint, no
		// invoke — the three doors ride `#lib/api/ingest.js`, and the store
		// edition's review door rides `#lib/api/propose.js`, and nothing else.
		expect(code.includes('fetch(')).toBe(false);
		expect(code.includes('/ingest/')).toBe(false);
		expect(code.includes('invoke')).toBe(false);
		expect(code.includes('ingestMemory')).toBe(true);
		expect(code.includes('ingestMarkdown')).toBe(true);
		expect(code.includes('ingestDocument')).toBe(true);
		expect(code.includes('proposeMemory')).toBe(true);
	});
});
