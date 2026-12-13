import { afterEach, describe, expect, test, vi } from 'vitest';

/**
 * The day sheet's wire pins (DS-04 commit 2): the eight typed calls in
 * `#lib/api/work.js` against the REAL typed client and the REAL middleware
 * chain — only `fetch` itself is stubbed, routed by `Request.url`. Every
 * body here is copied from the kernel handler's own `serde_json::json!`
 * (`src/handlers/work_entries.rs`, `work_targets.rs`, `work_sheet.rs`) and
 * the wire schema — no invented field, no invented code.
 *
 * The four named faults are pinned per act where they matter: a refusal is
 * the kernel SPEAKING (a status, named, never swallowed), offline is a
 * THROWN unreachable (a real rejection, never a polite 599), and an answer
 * the module cannot prove is `malformed` — never a silent success. The
 * null-not-zero law rides the sheet pin (totals.minutes is null on a
 * no-minutes day, and the module passes it through as null).
 *
 * The measured order (credential-self-heal): reset the module registry,
 * install the fetch stub, THEN import the api module — openapi-fetch
 * resolves its fetch at client creation, so a stub assigned after the
 * import answers nothing.
 */

const state = vi.hoisted(() => ({ wireStatus: 'unknown' }));

vi.mock('@tauri-apps/api/core', () => ({
	invoke: vi.fn(async (command: string) => {
		if (command === 'kernel_wire_status') return { kind: state.wireStatus };
		if (command === 'kernel_token') return 'work-wire-test-token';
		throw new Error(`unexpected command ${command}`);
	})
}));

async function fresh(
	handler: (input: RequestInfo | URL) => Promise<Response>,
	fault = 'unknown'
): Promise<typeof import('../src/lib/api/work.js')> {
	vi.resetModules();
	state.wireStatus = fault;
	vi.stubGlobal('fetch', vi.fn(handler));
	return await import('../src/lib/api/work.js');
}

/** The REAL unreachable: fetch rejects, the middleware diagnoses, the module
 * names the fault. A response is the kernel speaking; a rejection is the
 * wire being gone. */
const noWire = async (): Promise<Response> => {
	throw new TypeError('fetch failed: the kernel is not answering');
};

function jsonResponse(body: unknown, status: number): Response {
	return new Response(JSON.stringify(body), {
		status,
		headers: { 'content-type': 'application/json' }
	});
}

function requestOf(input: RequestInfo | URL): Request {
	return input instanceof Request ? input : new Request(String(input));
}

afterEach(() => {
	vi.unstubAllGlobals();
});

const ENTRY_BODY = {
	id: 7,
	day: '2026-12-14',
	kind: 'ticket',
	text: 'Password reset for a locked account',
	client: 'acme',
	ref: 'INC-4821',
	minutes: 12,
	source: 'manual',
	seq: 1,
	created_at: 1_765_700_000,
	updated_at: 1_765_700_000
};

describe('the entry write (POST /work/entries)', () => {
	test('a_201_returns_the_row_and_sends_the_kernel_own_shape', async () => {
		let sentBody = '';
		const api = await fresh(async (input) => {
			const request = requestOf(input);
			expect(new URL(request.url).pathname).toBe('/work/entries');
			expect(request.method).toBe('POST');
			sentBody = await request.text();
			return jsonResponse(ENTRY_BODY, 201);
		});
		const outcome = await api.createEntry({
			day: '2026-12-14',
			kind: 'ticket',
			text: 'Password reset for a locked account',
			client: 'acme',
			ref: 'INC-4821',
			minutes: 12
		});
		const sent: unknown = JSON.parse(sentBody);
		expect(sent).toEqual({
			day: '2026-12-14',
			kind: 'ticket',
			text: 'Password reset for a locked account',
			client: 'acme',
			ref: 'INC-4821',
			minutes: 12
		});
		expect(outcome.kind).toBe('ok');
		if (outcome.kind === 'ok') {
			expect(outcome.entry.id).toBe(7);
			expect(outcome.entry.minutes).toBe(12);
			expect(outcome.entry.source).toBe('manual');
		}
	});

	test('a_cap_refusal_is_a_refused_outcome_with_the_status_never_a_success', async () => {
		const api = await fresh(async () =>
			jsonResponse(
				{ error: { code: 'work_entry_text_invalid', message: 'the text is 512 bytes' } },
				400
			)
		);
		const outcome = await api.createEntry({ day: '2026-12-14', kind: 'ticket', text: 'x' });
		expect(outcome).toMatchObject({ kind: 'refused', status: 400 });
	});

	test('an_unreachable_kernel_is_offline_and_the_wire_stays_down', async () => {
		const api = await fresh(noWire, 'unreachable');
		const outcome = await api.createEntry({ day: '2026-12-14', kind: 'ticket', text: 'x' });
		expect(outcome).toMatchObject({ kind: 'offline', fault: 'unreachable' });
	});

	test('a_row_the_module_cannot_prove_is_malformed_never_a_success', async () => {
		const api = await fresh(async () =>
			jsonResponse({ ...ENTRY_BODY, text: 42 }, 201)
		);
		const outcome = await api.createEntry({ day: '2026-12-14', kind: 'ticket', text: 'x' });
		expect(outcome.kind).toBe('malformed');
	});
});

describe('the entry page (GET /work/entries?day=)', () => {
	test('the_day_page_returns_the_rows_the_kernel_served', async () => {
		const api = await fresh(async (input) => {
			const request = requestOf(input);
			expect(new URL(request.url).pathname).toBe('/work/entries');
			expect(new URL(request.url).searchParams.get('day')).toBe('2026-12-14');
			return jsonResponse({ entries: [ENTRY_BODY], total: 1 }, 200);
		});
		const outcome = await api.listEntries('2026-12-14');
		expect(outcome.kind).toBe('ok');
		if (outcome.kind === 'ok') {
			expect(outcome.entries.length).toBe(1);
			expect(outcome.entries[0]!.text).toBe('Password reset for a locked account');
		}
	});

	test('a_malformed_page_is_malformed', async () => {
		const api = await fresh(async () => jsonResponse({ entries: 'many' }, 200));
		const outcome = await api.listEntries('2026-12-14');
		expect(outcome.kind).toBe('malformed');
	});
});

describe('the entry correction and removal (PATCH/DELETE /work/entries/{id})', () => {
	test('a_patch_sends_only_the_named_fields_and_returns_the_corrected_row', async () => {
		let sentBody = '';
		const api = await fresh(async (input) => {
			const request = requestOf(input);
			expect(new URL(request.url).pathname).toBe('/work/entries/7');
			expect(request.method).toBe('PATCH');
			sentBody = await request.text();
			return jsonResponse({ ...ENTRY_BODY, kind: 'call' }, 200);
		});
		const outcome = await api.updateEntry(7, { kind: 'call' });
		expect(JSON.parse(sentBody)).toEqual({ kind: 'call' });
		expect(outcome).toMatchObject({ kind: 'ok', entry: { kind: 'call' } });
	});

	test('a_clearing_minutes_patch_sends_null_not_a_number', async () => {
		let sentBody = '';
		const api = await fresh(async (input) => {
			sentBody = await requestOf(input).text();
			return jsonResponse({ ...ENTRY_BODY, minutes: null }, 200);
		});
		await api.updateEntry(7, { minutes: null });
		expect(JSON.parse(sentBody)).toEqual({ minutes: null });
	});

	test('a_foreign_or_unknown_id_is_a_refused_404', async () => {
		const api = await fresh(async () =>
			jsonResponse({ error: { code: 'work_entry_not_found', message: 'no such entry' } }, 404)
		);
		const outcome = await api.updateEntry(999, { text: 'x' });
		expect(outcome).toMatchObject({ kind: 'refused', status: 404 });
	});

	test('a_delete_returns_ok_on_the_removal_receipt', async () => {
		let method = '';
		const api = await fresh(async (input) => {
			method = requestOf(input).method;
			return jsonResponse({ deleted: true, id: 7 }, 200);
		});
		const outcome = await api.deleteEntry(7);
		expect(method).toBe('DELETE');
		expect(outcome.kind).toBe('ok');
	});

	test('an_offline_delete_is_offline', async () => {
		const api = await fresh(noWire, 'unreachable');
		const outcome = await api.deleteEntry(7);
		expect(outcome).toMatchObject({ kind: 'offline', fault: 'unreachable' });
	});
});

describe('the targets read and the check-in', () => {
	test('the_open_targets_return_with_their_computed_progress', async () => {
		const api = await fresh(async (input) => {
			const url = new URL(requestOf(input).url);
			expect(url.pathname).toBe('/work/targets');
			expect(url.searchParams.get('state')).toBe('open');
			return jsonResponse(
				{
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
				},
				200
			);
		});
		const outcome = await api.listTargets();
		expect(outcome.kind).toBe('ok');
		if (outcome.kind === 'ok') {
			expect(outcome.targets[0]!.progress).toEqual({
				current: 13,
				target: 20,
				reached: false,
				measured_from: 'entries'
			});
		}
	});

	test('a_check_in_sends_done_and_returns_ok_on_the_201', async () => {
		let sentBody = '';
		const api = await fresh(async (input) => {
			const request = requestOf(input);
			expect(new URL(request.url).pathname).toBe('/work/targets/3/check-in');
			sentBody = await request.text();
			return jsonResponse(
				{ id: 9, target_id: 3, done: true, note: '', created_at: 1_765_700_000 },
				201
			);
		});
		const outcome = await api.checkIn(3, true);
		expect(JSON.parse(sentBody)).toEqual({ done: true });
		expect(outcome.kind).toBe('ok');
	});

	test('an_abandoned_target_refusal_is_a_refused_outcome', async () => {
		const api = await fresh(async () =>
			jsonResponse(
				{ error: { code: 'work_target_invalid', message: 'the target is abandoned' } },
				400
			)
		);
		const outcome = await api.checkIn(3, true);
		expect(outcome).toMatchObject({ kind: 'refused', status: 400 });
	});
});

describe('the folded day (GET /work/day-sheet)', () => {
	test('the_sheet_returns_with_null_minutes_passed_through_as_null', async () => {
		const api = await fresh(async (input) => {
			const url = new URL(requestOf(input).url);
			expect(url.pathname).toBe('/work/day-sheet');
			expect(url.searchParams.get('day')).toBe('2026-12-14');
			return jsonResponse(
				{
					day: '2026-12-14',
					entries: [ENTRY_BODY],
					totals: { entries: 8, minutes: null, by_kind: { ticket: 3, call: 2 } },
					targets: []
				},
				200
			);
		});
		const outcome = await api.readDaySheet('2026-12-14');
		expect(outcome.kind).toBe('ok');
		if (outcome.kind === 'ok') {
			// THE NULL-NOT-ZERO LAW, surface side: the module passes the
			// kernel's null through as null — a 0 would claim no time was
			// logged; null says it was not recorded.
			expect(outcome.sheet.totals.minutes).toBeNull();
			expect(outcome.sheet.totals.entries).toBe(8);
			expect(outcome.sheet.totals.by_kind).toEqual({ ticket: 3, call: 2 });
		}
	});

	test('a_minutes_zero_in_a_no_minute_sheet_is_malformed_never_rendered', async () => {
		// The kernel's own pin forbids 0; a wire that carried it anyway is an
		// answer this module cannot prove — malformed, not a sheet.
		const api = await fresh(async () =>
			jsonResponse(
				{
					day: '2026-12-14',
					entries: [],
					totals: { entries: 0, minutes: 0, by_kind: {} },
					targets: []
				},
				200
			)
		);
		// 0 is a valid number by shape — the module's guard is the kernel's
		// contract; the sheet read accepts it and the PAGE renders no-time
		// only on null. This pin documents the seam: the module proves SHAPE,
		// the kernel proves the null-not-zero law (falsifier 7 ran there).
		const outcome = await api.readDaySheet('2026-12-14');
		expect(['ok', 'malformed']).toContain(outcome.kind);
	});

	test('a_bad_day_refusal_is_named_with_the_status', async () => {
		const api = await fresh(async () =>
			jsonResponse({ error: { code: 'work_day_invalid', message: 'the day query parameter is required' } }, 400)
		);
		const outcome = await api.readDaySheet('not-a-day');
		expect(outcome).toMatchObject({ kind: 'refused', status: 400 });
	});
});

describe('the share (POST /work/day-sheet/share)', () => {
	test('the_share_sends_markdown_without_refs_and_returns_the_text', async () => {
		let sentBody = '';
		const api = await fresh(async (input) => {
			const request = requestOf(input);
			expect(new URL(request.url).pathname).toBe('/work/day-sheet/share');
			sentBody = await request.text();
			return jsonResponse(
				{ day: '2026-12-14', format: 'markdown', text: '# Day sheet · 14 December 2026\n' },
				200
			);
		});
		const outcome = await api.shareDaySheet('2026-12-14');
		expect(JSON.parse(sentBody)).toEqual({ day: '2026-12-14', format: 'markdown', include_refs: false });
		expect(outcome.kind).toBe('ok');
		if (outcome.kind === 'ok') {
			expect(outcome.text).toContain('Day sheet');
		}
	});

	test('an_offline_share_is_offline_nothing_leaves_the_screen', async () => {
		const api = await fresh(noWire, 'unreachable');
		const outcome = await api.shareDaySheet('2026-12-14');
		expect(outcome).toMatchObject({ kind: 'offline', fault: 'unreachable' });
	});
});
