import { describe, expect, test, vi } from 'vitest';
import type { SpineHandlers } from '../src/lib/chat/spine';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { shellRoot } from './fixtures';

/**
 * M3-d — the chat spine's consumer, pinned at the module boundary (the R141
 * pin pattern: the static host import captures the real `fetch`, and every
 * stream is a fixture `ReadableStream` — the kernel never runs here).
 *
 * The laws this file holds, and the red-proof each one owes (every drill is a
 * revert of the named law in `spine.ts`, watched red, then restored):
 *
 *  1. A frame SPLIT ACROSS two reads still parses (the parser's hardest case,
 *     plan 25 READ FIRST ③). Drill: re-assemble the buffer between pushes.
 *  2. axum `KeepAlive` COMMENT frames and blank dispatch lines are tolerated.
 *     Drill: treat a `:`-prefixed line as malformed.
 *  3. CRLF framing parses. Drill: cut on `\n` only.
 *  4. `replace: true` on a delta DISCARDS the accumulated text — appending
 *     blindly is the silent-corruption defect (READ FIRST ④). Drill: `+=`.
 *  5. The terminal is terminal: a second `final` is ignored and counted.
 *     Drill: emit both.
 *  6. Malformed frames are skipped + counted, never fatal below the cap; over
 *     the cap the stream ends as `contract_violation` (the taxonomy's name).
 *     Drill: raise the cap / delete the check.
 *  7. Stop (abort) — NO further handler calls. Drill: let the loop run on.
 *  8. An `error:` frame is a named failure ON THE TURN, never a transport
 *     fault; a mid-stream read failure is the opposite (the M3-b trap,
 *     restated for streams). Drill: swap the two dispatch arms.
 *  9. A stream that ends without a terminal frame is a contract violation.
 *     Drill: delete the end-of-stream check.
 * 10. The pre-stream refusals classify: 503 `chat_bridge_unavailable` and 400
 *     `locale_not_supported` are the TWO fallback postures (plan 25 D1); any
 *     other refusal carries NO posture. Drill: classify by status alone.
 * 11. The flush buffer coalesces: a 200-delta burst issues one flush per
 *     frame, never per delta. Drill: flush per accept.
 * 12. The envelope law: no new dependency, no EventSource, and the built JS
 *     stays within ±0.5 KiB gzipped of the recorded baseline (the M3-f
 *     refactor band; the 3 KiB growth law it replaced is in the register).
 */

// ── fixtures ─────────────────────────────────────────────────────────────

const GROUNDING_FRAME =
	'event: grounding\n' +
	'data: {"decision":"ok","hits":[{"id":7,"title":"Gate law","score":0.91,"domain":"global","flagged":false},{"id":9,"title":null,"score":0.42,"domain":null,"flagged":true}]}\n\n';

const DELTA_FRAME = (text: string, replace = false) =>
	`event: delta\ndata: ${JSON.stringify({ text, ...(replace ? { replace: true } : {}) })}\n\n`;

const FINAL_FRAME =
	'event: final\n' +
	'data: {"text":"The gate is read-first.","tier":"on_device","turn":3,"inputTokens":12,"outputTokens":340}\n\n';

const TYPED_FINAL_FRAME =
	'event: final\n' +
	'data: {"text":"Green tea is steamed Camellia sinensis.","tier":"on_device","turn":1,"inputTokens":40,"outputTokens":12,"abstain":false,"claims":[{"text":"Green tea is steamed Camellia sinensis.","cites":[0,2]}]}\n\n';

const ABSTAIN_FINAL_FRAME =
	'event: final\n' +
	'data: {"text":"Nothing in your memory answers this question, so I am not guessing an answer.","tier":"deterministic","turn":0,"inputTokens":0,"outputTokens":0,"abstain":true,"claims":[]}\n\n';

const SUPPORT_FRAME = (decision = 'partial', extra: Record<string, unknown> = {}) =>
	`event: support\ndata: ${JSON.stringify({ cited: 1, uncited: 1, unknown_refs: 0, decision, ...extra })}\n\n`;

/** The 22A shape: the additive counts ride the verdict. */
const TYPED_SUPPORT_FRAME = (decision = 'partial') =>
	SUPPORT_FRAME(decision, { quoted: 1, paraphrase: 0, carried: 1 });

const ERROR_FRAME = (code: string, message?: string) =>
	`event: error\ndata: ${JSON.stringify(
		message === undefined ? { code } : { code, message }
	)}\n\n`;

/** A 200 `text/event-stream` response whose body emits the given chunks in
 * order and then closes. */
function sseResponse(chunks: string[]): Response {
	const encoder = new TextEncoder();
	let index = 0;
	const body = new ReadableStream<Uint8Array>({
		pull(controller) {
			if (index >= chunks.length) {
				controller.close();
				return;
			}
			controller.enqueue(encoder.encode(chunks[index]!));
			index += 1;
		}
	});
	return new Response(body, {
		status: 200,
		headers: { 'content-type': 'text/event-stream' }
	});
}

/** A 200 stream that emits `before`, then HANGS until the fetch signal
 * aborts — the Stop drill's posture. The stub honors the signal, which the
 * real fetch guarantees and a naive stub silently drops. */
function hangingResponse(before: string[], signal: AbortSignal | null | undefined): Response {
	const encoder = new TextEncoder();
	let index = 0;
	const body = new ReadableStream<Uint8Array>({
		pull(controller) {
			if (index < before.length) {
				controller.enqueue(encoder.encode(before[index]!));
				index += 1;
				return;
			}
			return new Promise<void>((resolve) => {
				if (signal === undefined || signal === null) return; // hangs forever
				signal.addEventListener(
					'abort',
					() => {
						controller.error(new DOMException('This operation was aborted', 'AbortError'));
						resolve();
					},
					{ once: true }
				);
			});
		}
	});
	return new Response(body, {
		status: 200,
		headers: { 'content-type': 'text/event-stream' }
	});
}

/** A 200 stream that emits `before`, then dies the way a TCP reset does. */
function resetResponse(before: string[]): Response {
	const encoder = new TextEncoder();
	let index = 0;
	const body = new ReadableStream<Uint8Array>({
		pull(controller) {
			if (index < before.length) {
				controller.enqueue(encoder.encode(before[index]!));
				index += 1;
				return;
			}
			controller.error(new TypeError('network error: connection reset'));
		}
	});
	return new Response(body, {
		status: 200,
		headers: { 'content-type': 'text/event-stream' }
	});
}

interface Recorder extends SpineHandlers {
	events: string[];
	finals: unknown[];
	supports: unknown[];
	errors: unknown[];
	refusals: unknown[];
	faults: string[];
}

function recorder(): Recorder {
	const record: Recorder = {
		events: [],
		finals: [],
		supports: [],
		errors: [],
		refusals: [],
		faults: [],
		onGrounding(hits, decision) {
			record.events.push(`grounding:${decision}:${hits.length}`);
		},
		onDelta(text, replace) {
			record.events.push(`delta:${replace ? 'replace' : 'append'}:${text}`);
		},
		onFinal(final) {
			record.finals.push(final);
		},
		onSupport(support) {
			record.supports.push(support);
		},
		onStreamError(error) {
			record.errors.push(error);
		},
		onRefusal(refusal) {
			record.refusals.push(refusal);
		},
		onTransportFault(detail) {
			record.faults.push(detail);
		}
	};
	return record;
}

/** Installs the fetch stub and imports the module FRESH — the spine reads
 * `apiBase()`/`authHeaders()` through its own imports, so a stub before the
 * import is the module-boundary posture (R141). */
async function withFetch(
	impl: (url: string, init: RequestInit | undefined) => Response | Promise<Response>
) {
	const fetchMock = vi.fn(impl);
	vi.stubGlobal('fetch', fetchMock);
	const mod = await import('../src/lib/chat/spine');
	return { mod, fetchMock };
}

/** `withFetch` answering every call with one prebuilt response. (The Response
 * is built eagerly; the stub is a FUNCTION — `vi.fn(response)` would mock a
 * non-function and return undefined.) */
function withFetchAnswering(response: () => Response) {
	return withFetch(async () => response());
}

const REQUEST = { message: 'what is the gate law?' };

// ── 1–6 · the parser, pure over chunk strings ────────────────────────────

describe('the SSE parser', () => {
	test('a_frame_split_across_two_reads_still_parses', async () => {
		const { mod } = await withFetchAnswering(() => sseResponse([GROUNDING_FRAME]));
		const parser = mod.createSpineParser();
		const whole = GROUNDING_FRAME;
		// Split INSIDE the JSON payload — the hardest fragment boundary.
		const cut = whole.indexOf('"score"');
		const first = parser.push(whole.slice(0, cut));
		expect(first, 'nothing complete until the frame closes').toEqual([]);
		const second = parser.push(whole.slice(cut));
		expect(second).toHaveLength(1);
		const event = second[0]!;
		expect(event.kind).toBe('grounding');
		if (event.kind === 'grounding') {
			expect(event.decision).toBe('ok');
			expect(event.hits).toHaveLength(2);
			expect(event.hits[0]).toMatchObject({ id: 7, score: 0.91, domain: 'global' });
			expect(event.hits[1]).toMatchObject({ id: 9, flagged: true, title: null });
		}
		expect(parser.malformed).toBe(0);
	});

	test('keepalive_comment_frames_and_blank_dispatch_lines_are_tolerated', async () => {
		const { mod } = await withFetchAnswering(() => sseResponse([GROUNDING_FRAME]));
		const parser = mod.createSpineParser();
		// axum's KeepAlive emits comment-only frames between events.
		const events = parser.push(`: keepalive\n\n\n${DELTA_FRAME('hello')}`);
		expect(events.map((e) => e.kind)).toEqual(['delta']);
		expect(events[0]).toMatchObject({ kind: 'delta', text: 'hello', replace: false });
		expect(parser.malformed, 'a comment frame is not a malformed frame').toBe(0);
	});

	test('crlf_framing_parses', async () => {
		const { mod } = await withFetchAnswering(() => sseResponse([GROUNDING_FRAME]));
		const parser = mod.createSpineParser();
		const crlf = FINAL_FRAME.replaceAll('\n', '\r\n');
		// ...and split BETWEEN the \r and the \n of the closing blank line.
		const cut = crlf.lastIndexOf('\r\n') + 1;
		const first = parser.push(crlf.slice(0, cut));
		const second = parser.push(crlf.slice(cut));
		expect([...first, ...second]).toHaveLength(1);
		expect(parser.closed).toBe(true);
		expect(parser.malformed).toBe(0);
	});

	test('field_values_parse_with_and_without_the_space_after_the_colon', async () => {
		const { mod } = await withFetchAnswering(() => sseResponse([GROUNDING_FRAME]));
		const parser = mod.createSpineParser();
		const events = parser.push('event:delta\ndata:{"text":"tight","replace":true}\n\n');
		expect(events).toEqual([{ kind: 'delta', text: 'tight', replace: true }]);
	});

	test('replace_deltas_arrive_with_their_flag', async () => {
		const { mod } = await withFetchAnswering(() => sseResponse([GROUNDING_FRAME]));
		const parser = mod.createSpineParser();
		const events = parser.push(
			DELTA_FRAME('first draft') + DELTA_FRAME('wholesale revision', true) + DELTA_FRAME(' more')
		);
		expect(events).toEqual([
			{ kind: 'delta', text: 'first draft', replace: false },
			{ kind: 'delta', text: 'wholesale revision', replace: true },
			{ kind: 'delta', text: ' more', replace: false }
		]);
	});

	test('a_second_terminal_is_ignored_and_counted', async () => {
		const { mod } = await withFetchAnswering(() => sseResponse([GROUNDING_FRAME]));
		const parser = mod.createSpineParser();
		const first = parser.push(FINAL_FRAME);
		expect(first).toHaveLength(1);
		expect(parser.closed).toBe(true);
		const after = parser.push(FINAL_FRAME);
		expect(after, 'the terminal is terminal — nothing is emitted after it').toEqual([]);
		expect(parser.terminalOverflow).toBe(1);
	});

	test('malformed_frames_are_skipped_and_counted_not_fatal', async () => {
		const { mod } = await withFetchAnswering(() => sseResponse([GROUNDING_FRAME]));
		const parser = mod.createSpineParser();
		const garbage = [
			'data: {"text":"no event name"}\n\n', // no event field
			'event: delta\ndata: not-json\n\n', // broken payload
			'event: mystery\ndata: {}\n\n', // unknown event name
			'event: delta\ndata: {"replace":true}\n\n', // delta with no text
			'event: final\ndata: {}\n\n' // final with no text
		].join('');
		const events = parser.push(garbage + DELTA_FRAME('still alive'));
		expect(events).toEqual([{ kind: 'delta', text: 'still alive', replace: false }]);
		expect(parser.malformed).toBe(5);
		expect(parser.closed).toBe(false);
	});

	test('the_grounding_payload_is_validated_not_trusted', async () => {
		const { mod } = await withFetchAnswering(() => sseResponse([GROUNDING_FRAME]));
		const parser = mod.createSpineParser();
		// A hit without id/score makes its WHOLE frame malformed; a hit with
		// extraneous fields and null-able strings parses with them normalized.
		const events = parser.push(
			'event: grounding\ndata: {"decision":"ok","hits":[{"title":"no id or score"}]}\n\n' +
				'event: grounding\ndata: {"decision":"degraded","hits":[],"extra":"ignored"}\n\n'
		);
		expect(events, 'the malformed frame is skipped; the valid one parses').toEqual([
			{ kind: 'grounding', decision: 'degraded', hits: [] }
		]);
		expect(parser.malformed).toBe(1);
	});

	// ── LL-04 — the typed final and the trailing support verdict ─────────

	test('the_typed_final_parses_abstain_and_claims_verbatim', async () => {
		const { mod } = await withFetchAnswering(() => sseResponse([TYPED_FINAL_FRAME]));
		const parser = mod.createSpineParser();
		const events = parser.push(TYPED_FINAL_FRAME);
		expect(events).toEqual([
			{
				kind: 'final',
				text: 'Green tea is steamed Camellia sinensis.',
				tier: 'on_device',
				turn: 1,
				inputTokens: 40,
				outputTokens: 12,
				abstain: false,
				claims: [{ text: 'Green tea is steamed Camellia sinensis.', cites: [0, 2] }]
			}
		]);
	});

	test('the_support_verdict_dispatches_after_the_final_and_is_not_overflow', async () => {
		const { mod } = await withFetchAnswering(() =>
			sseResponse([GROUNDING_FRAME, DELTA_FRAME('An answer.'), TYPED_FINAL_FRAME, SUPPORT_FRAME('unsupported')])
		);
		const parser = mod.createSpineParser();
		const events = parser.push(GROUNDING_FRAME + DELTA_FRAME('An answer.') + TYPED_FINAL_FRAME + SUPPORT_FRAME('unsupported'));
		expect(events.map((e) => e.kind)).toEqual(['grounding', 'delta', 'final', 'support']);
		expect(events[3]).toEqual({
			kind: 'support',
			cited: 1,
			uncited: 1,
			unknownRefs: 0,
			quoted: null,
			paraphrase: null,
			carried: null,
			decision: 'unsupported'
		});
		expect(parser.terminalOverflow, 'the contract trailing frame is NOT overflow').toBe(0);
		expect(parser.closed).toBe(true);
		expect(parser.supportDelivered).toBe(true);
	});

	test('a_second_frame_after_the_support_is_still_overflow', async () => {
		const { mod } = await withFetchAnswering(() => sseResponse([TYPED_FINAL_FRAME]));
		const parser = mod.createSpineParser();
		parser.push(TYPED_FINAL_FRAME + SUPPORT_FRAME('supported'));
		const events = parser.push(SUPPORT_FRAME('supported'));
		expect(events).toEqual([]);
		expect(parser.terminalOverflow, 'support follows final EXACTLY once').toBe(1);
	});

	test('a_support_before_any_terminal_is_malformed', async () => {
		const { mod } = await withFetchAnswering(() => sseResponse([SUPPORT_FRAME('supported')]));
		const parser = mod.createSpineParser();
		const events = parser.push(SUPPORT_FRAME('supported'));
		expect(events).toEqual([]);
		expect(parser.malformed, 'the contract shape is support-after-terminal').toBe(1);
	});

	test('a_drifted_support_vocabulary_is_malformed_not_a_sixth_decision', async () => {
		const { mod } = await withFetchAnswering(() => sseResponse([TYPED_FINAL_FRAME]));
		const parser = mod.createSpineParser();
		const events = parser.push(
			TYPED_FINAL_FRAME +
				'event: support\ndata: {"cited":1,"uncited":0,"unknown_refs":0,"decision":"hallucinated"}\n\n'
		);
		expect(events.filter((e) => e.kind === 'support')).toEqual([]);
		expect(parser.malformed).toBe(1);
	});

	test('a_drifted_claim_shape_makes_the_final_malformed', async () => {
		const { mod } = await withFetchAnswering(() => sseResponse([TYPED_FINAL_FRAME]));
		const parser = mod.createSpineParser();
		const events = parser.push(
			'event: final\ndata: {"text":"x","abstain":false,"claims":[{"text":42,"cites":[0]}]}\n\n'
		);
		expect(events).toEqual([]);
		expect(parser.malformed).toBe(1);
	});

	test('an_abstaining_final_parses_with_the_typed_keys_and_no_claims', async () => {
		const { mod } = await withFetchAnswering(() => sseResponse([ABSTAIN_FINAL_FRAME, SUPPORT_FRAME('abstained')]));
		const parser = mod.createSpineParser();
		const abstainedSupport =
			'event: support\ndata: {"cited":0,"uncited":0,"unknown_refs":0,"decision":"abstained"}\n\n';
		const events = parser.push(ABSTAIN_FINAL_FRAME + abstainedSupport);
		expect(events[0]).toMatchObject({ kind: 'final', abstain: true, claims: [] });
		expect(events[1]).toEqual({
			kind: 'support',
			cited: 0,
			uncited: 0,
			unknownRefs: 0,
			quoted: null,
			paraphrase: null,
			carried: null,
			decision: 'abstained'
		});
	});

	test('the_additive_verdict_counts_parse_or_refuse_lawfully', async () => {
		const { mod } = await withFetchAnswering(() => sseResponse([TYPED_FINAL_FRAME]));
		const parser = mod.createSpineParser();
		// The 22A shape: the counts ride the verdict and parse through.
		const events = parser.push(TYPED_FINAL_FRAME + TYPED_SUPPORT_FRAME('supported'));
		expect(events[1]).toEqual({
			kind: 'support',
			cited: 1,
			uncited: 1,
			unknownRefs: 0,
			quoted: 1,
			paraphrase: 0,
			carried: 1,
			decision: 'supported'
		});
		// A PRESENT but unlawful count is a malformed frame, never a silent
		// null — the typed-final precedent applied to the counts.
		const strict = mod.createSpineParser();
		const badFrame =
			'event: support\ndata: ' +
			JSON.stringify({ cited: 1, uncited: 0, unknown_refs: 0, quoted: -1, decision: 'partial' }) +
			'\n\n';
		strict.push(TYPED_FINAL_FRAME + badFrame);
		expect(strict.malformed, 'a present-but-unlawful count is malformed').toBe(1);
		const carriedStrict = mod.createSpineParser();
		carriedStrict.push(TYPED_FINAL_FRAME + SUPPORT_FRAME('partial', { carried: -1 }));
		expect(carriedStrict.malformed, 'an unlawful carried count is malformed').toBe(1);
	});
});

// ── 11 · the flush buffer ────────────────────────────────────────────────

describe('the delta flush buffer', () => {
	/** A manual frame scheduler: `tick()` runs one animation frame. */
	function manualScheduler(): { schedule: (cb: () => void) => void; tick: () => number } {
		const queue: Array<() => void> = [];
		return {
			schedule: (cb) => queue.push(cb),
			tick: () => {
				const frame = queue.splice(0);
				for (const cb of frame) cb();
				return frame.length;
			}
		};
	}

	test('a_200_delta_burst_flushes_at_most_once_per_frame_never_per_delta', async () => {
		const { mod } = await withFetchAnswering(() => sseResponse([GROUNDING_FRAME]));
		const frames = manualScheduler();
		let flushes = 0;
		let last = '';
		const buffer = mod.createDeltaBuffer(
			(committed) => {
				flushes += 1;
				last = committed;
			},
			frames.schedule
		);
		// 200 deltas spread across 10 frames — the token-rate > frame-rate case.
		for (let frame = 0; frame < 10; frame += 1) {
			for (let d = 0; d < 20; d += 1) buffer.accept(`t${frame}-${d} `, false);
			frames.tick();
		}
		expect(flushes, 'one flush per frame — 20 deltas coalesce into it').toBe(10);
		expect(flushes).toBeLessThanOrEqual(60);
		expect(last.split(' ').filter(Boolean)).toHaveLength(200);
	});

	test('replace_resets_the_accumulated_text_committed_and_buffered', async () => {
		const { mod } = await withFetchAnswering(() => sseResponse([GROUNDING_FRAME]));
		const frames = manualScheduler();
		let last = '';
		const buffer = mod.createDeltaBuffer((committed) => (last = committed), frames.schedule);
		buffer.accept('first draft. ', false);
		buffer.accept('more of it ', false);
		buffer.accept('WHOLESALE REVISION', true); // discards BOTH committed and buffered
		frames.tick();
		expect(last, 'the revision is the whole text, not an append').toBe('WHOLESALE REVISION');
		// And the accumulation continues from the revision.
		buffer.accept(' plus', false);
		frames.tick();
		expect(last).toBe('WHOLESALE REVISION plus');
	});

	test('flushNow_coalesces_without_waiting_for_a_frame', async () => {
		const { mod } = await withFetchAnswering(() => sseResponse([GROUNDING_FRAME]));
		const frames = manualScheduler();
		let last = '';
		const buffer = mod.createDeltaBuffer((committed) => (last = committed), frames.schedule);
		buffer.accept('terminal incoming ', false);
		buffer.flushNow();
		expect(last).toBe('terminal incoming ');
		// A final must not leave text stranded in the buffer.
		frames.tick();
		expect(last).toBe('terminal incoming ');
	});

	test('discard_stops_the_scheduled_flush_and_the_accumulation', async () => {
		const { mod } = await withFetchAnswering(() => sseResponse([GROUNDING_FRAME]));
		const frames = manualScheduler();
		let flushes = 0;
		const buffer = mod.createDeltaBuffer(() => (flushes += 1), frames.schedule);
		buffer.accept('cancelled mid-stream', false);
		buffer.discard();
		frames.tick();
		expect(flushes, 'no flush fires after the abort').toBe(0);
		// And a NEW buffer start is clean (the same buffer object is reused by
		// the page only until the turn ends; the assert pins the discard).
		buffer.accept('x', false);
		expect(buffer.committed).toBe('');
	});
});

// ── 7–10 · the consumer over fetch ───────────────────────────────────────

describe('the spine consumer', () => {
	test('the_happy_stream_grounds_deltas_and_finals_in_order', async () => {
		const { mod } = await withFetchAnswering(() =>
			sseResponse([GROUNDING_FRAME, DELTA_FRAME('The gate '), DELTA_FRAME('is read-first.'), FINAL_FRAME])
		);
		const record = recorder();
		const turn = mod.turnSpine({ ...REQUEST, session: 's-abcd1234', locale: 'en' }, record);
		await turn.done;

		expect(record.events).toEqual(['grounding:ok:2', 'delta:append:The gate ', 'delta:append:is read-first.']);
		expect(record.finals).toEqual([
			{
				text: 'The gate is read-first.',
				tier: 'on_device',
				turn: 3,
				inputTokens: 12,
				outputTokens: 340,
				// The pre-LL-04 fixture carries neither typed key: both read
				// null — the additive law, on the consumer side.
				abstain: null,
				claims: null
			}
		]);
		expect(record.errors).toEqual([]);
		expect(record.faults).toEqual([]);
		expect(record.refusals).toEqual([]);
	});

	test('stop_aborts_and_no_further_handler_calls_land', async () => {
		// A holder object, not a bare `let`: TypeScript narrows a captured let
		// to its initializer across the closure assignment, and the final
		// assertion would read `never`.
		const captured: { signal: AbortSignal | null } = { signal: null };
		const { mod } = await withFetch((_url, init) => {
			captured.signal = init?.signal ?? null;
			return hangingResponse([GROUNDING_FRAME, DELTA_FRAME('partial ')], captured.signal);
		});
		const record = recorder();
		const turn = mod.turnSpine(REQUEST, record);
		// Let the first chunks land, then Stop.
		await vi.waitFor(() => expect(record.events.length).toBeGreaterThanOrEqual(1));
		turn.abort();
		await turn.done;
		expect(record.faults, 'an abort is not a transport fault').toEqual([]);
		expect(record.errors).toEqual([]);
		expect(record.finals, 'no terminal arrives after Stop').toEqual([]);
		expect(record.events.every((e) => !e.startsWith('delta:append:after'))).toBe(true);
		expect(captured.signal?.aborted, 'the fetch signal was aborted').toBe(true);
	});

	test('the_verdict_fires_after_the_final_and_before_done', async () => {
		// LL-04 on the LIVE consumer path: final lands the answer of record,
		// the trailing support patches the kernel's label, THEN the turn
		// resolves — and the body is cancelled, the wire over.
		const order: string[] = [];
		const { mod } = await withFetchAnswering(() =>
			sseResponse([GROUNDING_FRAME, TYPED_FINAL_FRAME, SUPPORT_FRAME('partial')])
		);
		const record = recorder();
		record.onFinal = (final) => {
			order.push(`final:${final.abstain === null ? 'untyped' : final.abstain ? 'abstain' : 'claim'}`);
			record.finals.push(final);
		};
		record.onSupport = (support) => {
			order.push(`support:${support.decision}`);
			record.supports.push(support);
		};
		const turn = mod.turnSpine(REQUEST, record);
		await turn.done;
		expect(order).toEqual(['final:claim', 'support:partial']);
		expect(record.faults).toEqual([]);
		expect(record.errors).toEqual([]);
	});

	test('a_stream_without_support_still_completes_cleanly', async () => {
		// An old kernel (pre-LL-04) never sends the verdict: the turn ends at
		// the final, no contract violation, no support.
		const { mod } = await withFetchAnswering(() => sseResponse([GROUNDING_FRAME, FINAL_FRAME]));
		const record = recorder();
		const turn = mod.turnSpine(REQUEST, record);
		await turn.done;
		expect(record.finals).toHaveLength(1);
		expect(record.supports).toEqual([]);
		expect(record.errors, 'no contract violation for a missing verdict').toEqual([]);
	});

	test('a_503_bridge_refusal_classifies_as_the_bridge_posture', async () => {
		const { mod: _unused } = await withFetchAnswering(() => sseResponse([GROUNDING_FRAME]));
		vi.stubGlobal(
			'fetch',
			vi.fn(async () =>
				new Response(
					JSON.stringify({
						error: {
							code: 'recall_unavailable',
							message: 'chat_bridge_unavailable — no brain-afm binary beside the kernel'
						}
					}),
					{ status: 503 }
				)
			)
		);
		const fresh = await import('../src/lib/chat/spine');
		const record = recorder();
		const turn = fresh.turnSpine(REQUEST, record);
		await turn.done;
		expect(record.refusals).toEqual([
			{
				status: 503,
				code: 'recall_unavailable',
				posture: 'bridge_unavailable',
				message: 'chat_bridge_unavailable — no brain-afm binary beside the kernel'
			}
		]);
		expect(record.faults).toEqual([]);
		expect(record.events).toEqual([]);
	});

	test('locale_not_supported_classifies_as_the_locale_posture', async () => {
		await withFetchAnswering(() => sseResponse([GROUNDING_FRAME]));
		vi.stubGlobal(
			'fetch',
			vi.fn(async () =>
				new Response(
					JSON.stringify({
						error: {
							code: 'locale_not_supported',
							message: 'the measured model cannot generate in de; it reports 24 supported languages'
						}
					}),
					{ status: 400 }
				)
			)
		);
		const fresh = await import('../src/lib/chat/spine');
		const record = recorder();
		const turn = fresh.turnSpine(REQUEST, record);
		await turn.done;
		expect(record.refusals[0]).toMatchObject({ status: 400, posture: 'locale_not_supported' });
	});

	test('an_unnamed_refusal_carries_no_posture_and_is_never_the_banner', async () => {
		await withFetchAnswering(() => sseResponse([GROUNDING_FRAME]));
		vi.stubGlobal(
			'fetch',
			vi.fn(async () =>
				new Response(
					JSON.stringify({ error: { code: 'chat_message_too_long', message: 'too long' } }),
					{ status: 400 }
				)
			)
		);
		const fresh = await import('../src/lib/chat/spine');
		const record = recorder();
		const turn = fresh.turnSpine(REQUEST, record);
		await turn.done;
		expect(record.refusals[0]).toMatchObject({ status: 400, posture: null, code: 'chat_message_too_long' });
		expect(record.faults, 'a refusal is an ANSWER, not a fault (the M3-b trap)').toEqual([]);
	});

	test('an_error_event_on_the_stream_is_not_a_transport_fault', async () => {
		const { mod } = await withFetchAnswering(() =>
			sseResponse([
				GROUNDING_FRAME,
				DELTA_FRAME('half an answer'),
				ERROR_FRAME('bridge_exited', 'the AFM bridge closed mid-turn')
			])
		);
		const record = recorder();
		const turn = mod.turnSpine(REQUEST, record);
		await turn.done;
		expect(record.errors).toEqual([
			{ code: 'bridge_exited', message: 'the AFM bridge closed mid-turn', shortfallTokens: null }
		]);
		expect(record.faults, 'a named stream error renders ON THE TURN').toEqual([]);
		expect(record.finals).toEqual([]);
	});

	test('the_shortfall_rides_the_conversation_does_not_fit_error', async () => {
		await withFetchAnswering(() => sseResponse([GROUNDING_FRAME]));
		vi.stubGlobal(
			'fetch',
			vi.fn(async () =>
				new Response(
					new ReadableStream<Uint8Array>({
						start(controller) {
							const encoder = new TextEncoder();
							controller.enqueue(
								encoder.encode(
									'event: error\ndata: {"code":"conversation_does_not_fit","message":"the conversation no longer fits","shortfallTokens":1234}\n\n'
								)
							);
						}
					}),
					{ status: 200, headers: { 'content-type': 'text/event-stream' } }
				)
			)
		);
		const fresh = await import('../src/lib/chat/spine');
		const record = recorder();
		const turn = fresh.turnSpine(REQUEST, record);
		await turn.done;
		expect(record.errors).toEqual([
			{
				code: 'conversation_does_not_fit',
				message: 'the conversation no longer fits',
				shortfallTokens: 1234
			}
		]);
	});

	test('a_mid_stream_transport_failure_reaches_the_fault_path', async () => {
		await withFetchAnswering(() => sseResponse([GROUNDING_FRAME]));
		vi.stubGlobal(
			'fetch',
			vi.fn(async () => resetResponse([GROUNDING_FRAME, DELTA_FRAME('half ')]))
		);
		const fresh = await import('../src/lib/chat/spine');
		const record = recorder();
		const turn = fresh.turnSpine(REQUEST, record);
		await turn.done;
		expect(record.faults.length).toBe(1);
		// Everything that ARRIVED before the wire died was already dispatched —
		// the handlers never lie about what the user saw.
		expect(record.events).toEqual(['grounding:ok:2', 'delta:append:half ']);
		expect(record.errors, 'a wire death is not a named stream error').toEqual([]);
	});

	test('a_stream_ending_without_a_terminal_is_a_contract_violation', async () => {
		await withFetchAnswering(() => sseResponse([GROUNDING_FRAME]));
		vi.stubGlobal(
			'fetch',
			vi.fn(async () => sseResponse([GROUNDING_FRAME, DELTA_FRAME('no terminal follows')]))
		);
		const fresh = await import('../src/lib/chat/spine');
		const record = recorder();
		const turn = fresh.turnSpine(REQUEST, record);
		await turn.done;
		expect(record.errors).toEqual([
			{ code: 'contract_violation', message: expect.stringContaining('without a terminal'), shortfallTokens: null }
		]);
		expect(record.faults).toEqual([]);
	});

	test('more_than_ten_malformed_frames_abort_as_contract_violation', async () => {
		await withFetchAnswering(() => sseResponse([GROUNDING_FRAME]));
		const garbage = Array.from({ length: 11 }, () => 'event: delta\ndata: nope\n\n').join('');
		vi.stubGlobal(
			'fetch',
			vi.fn(async () => sseResponse([garbage, DELTA_FRAME('never seen')]))
		);
		const fresh = await import('../src/lib/chat/spine');
		const record = recorder();
		const turn = fresh.turnSpine(REQUEST, record);
		await turn.done;
		expect(record.errors).toEqual([
			{ code: 'contract_violation', message: expect.stringContaining('unreadable'), shortfallTokens: null }
		]);
		expect(record.events, 'the stream does not continue past the cap').toEqual([]);
	});

	test('the_request_rides_the_kernel_origin_the_bearer_and_the_named_fields', async () => {
		const { mod } = await withFetch(async (url, init) => {
			// The URL is the kernel origin's /chat/turns; the body names exactly
			// the wire's fields — session only when a key is active.
			expect(url).toBe('http://127.0.0.1:8765/chat/turns');
			expect(init?.method).toBe('POST');
			const body = JSON.parse(String(init?.body)) as Record<string, unknown>;
			expect(body).toEqual({ message: 'what is the gate law?', session: 's-abcd1234', locale: 'en' });
			return sseResponse([FINAL_FRAME]);
		});
		const record = recorder();
		const turn = mod.turnSpine({ ...REQUEST, session: 's-abcd1234', locale: 'en' }, record);
		await turn.done;
		expect(record.finals).toHaveLength(1);
	});
});

// ── 10 · the posture table, pure ─────────────────────────────────────────

	describe('postureOfRefusal — the D1 fallback table', () => {
	test('the_two_named_postures_and_nothing_else', async () => {
		const { mod } = await withFetchAnswering(() => sseResponse([GROUNDING_FRAME]));
		// The kernel's real 503 envelope: code `recall_unavailable`, the marker
		// on the MESSAGE (measured off src/handlers/chat.rs — the message
		// prefix IS the name; a future code fix still classifies).
		expect(
			mod.postureOfRefusal(503, 'recall_unavailable', 'chat_bridge_unavailable — no binary')
		).toBe('bridge_unavailable');
		expect(mod.postureOfRefusal(503, 'chat_bridge_unavailable', null)).toBe('bridge_unavailable');
		expect(mod.postureOfRefusal(400, 'locale_not_supported', '…')).toBe('locale_not_supported');
		// Every other refusal carries NO posture: the page renders it as the
		// refusal it is — never as the fallback, never as the banner.
		expect(mod.postureOfRefusal(400, 'chat_message_too_long', 'too long')).toBeNull();
		expect(mod.postureOfRefusal(503, 'recall_unavailable', 'some other 503')).toBeNull();
		expect(mod.postureOfRefusal(401, 'unauthorized', null)).toBeNull();
	});
});

// ── 13 · the web-posture fallback core (D1's browser half) ───────────

	describe('webRecallCore — the browser posture of the D1 fallback', () => {
	const GOOD_HIT = {
		id: 7,
		title: 'Retention policy',
		content: 'Audit rows are retained for 400 days by default.',
		snippet: null,
		domain: 'infra',
		score: 0.82,
		evidence: { valid_from: '2026-03-02', valid_to: null },
		flagged: false
	};

	test('the_mapping_mirrors_the_rust_classifier_arm_for_arm', async () => {
		const { recallMemory, webRecallCore } = await import('../src/lib/api/recall');
		const drive = (status: number, body: string) =>
			recallMemory({ query: 'retention' }, {
				core: webRecallCore,
				transport: async () => ({ status, body })
			});

		// 200 + hits + ok → answered (the Rust arm: Decision::Ok → Answered).
		const answered = await drive(
			200,
			JSON.stringify({ decision: 'ok', hits: [GOOD_HIT], telemetry: { confidence: 0.82 } })
		);
		expect(answered.state).toBe('answered');
		if (answered.state === 'answered') {
			expect(answered.passages[0]).toMatchObject({ id: 7, text: GOOD_HIT.content, valid_from: '2026-03-02' });
			expect(answered.confidence).toBe(0.82);
		}

		// 200 + ok + zero hits → absent (the Rust arm: Ok + empty → Absent).
		expect((await drive(200, JSON.stringify({ decision: 'ok', hits: [] }))).state).toBe('absent');
		// 200 + low_confidence → abstained (Rust: LowConfidence → Abstained).
		expect((await drive(200, JSON.stringify({ decision: 'low_confidence', hits: [GOOD_HIT] }))).state).toBe('abstained');
		// 401/403 → refused with the scope the Rust core names.
		expect(await drive(403, '')).toEqual({ state: 'refused', status: 403, scope: 'recall' });
		// Other non-2xx → unreachable with the Rust sentence.
		expect(await drive(500, '')).toMatchObject({ state: 'unreachable', detail: 'the kernel answered with a non-success status' });
		// An unreadable 200 → contract_violation, never a best-effort answer.
		expect(await drive(200, 'not json')).toMatchObject({ state: 'contract_violation' });
		expect(await drive(200, JSON.stringify({ hits: [] }))).toMatchObject({ state: 'contract_violation' });
		// A hit that fails the shape → the whole body is a contract violation
		// (the Rust serde would refuse it too).
		expect(await drive(200, JSON.stringify({ decision: 'ok', hits: [{ title: 'no id' }] }))).toMatchObject({
			state: 'contract_violation'
		});
	});

	test('the_bounds_mirror_the_rust_gate_and_the_doc_is_what_the_wire_gets', async () => {
		const { recallMemory, webRecallCore } = await import('../src/lib/api/recall');
		let sent: unknown = null;
		const outcome = await recallMemory({ query: 'retention' }, {
			core: webRecallCore,
			transport: async (doc) => {
				sent = doc;
				return { status: 200, body: JSON.stringify({ decision: 'ok', hits: [] }) };
			}
		});
		// The doc is the core's own shape: v1, provenance on, the default limit 5.
		expect(sent).toEqual({ v: 1, query: 'retention', limit: 5, provenance: true });
		expect(outcome.state).toBe('absent');

		// The bounds: an empty query and an over-ceiling query are REFUSED
		// before the wire — the Rust authorize's own two first arms.
		await expect(
			recallMemory({ query: '' }, { core: webRecallCore, transport: async () => ({ status: 200, body: '{}' }) })
		).rejects.toThrow(/empty/);
		await expect(
			recallMemory(
				{ query: 'x'.repeat(2001) },
				{ core: webRecallCore, transport: async () => ({ status: 200, body: '{}' }) }
			)
		).rejects.toThrow(/ceiling/);
	});
});

// ── 12 · the envelope law ────────────────────────────────────────────────

describe('the envelope law', () => {
	test('the_spine_adds_no_dependency_and_reaches_for_no_eventsource', () => {
		const pkg = JSON.parse(
			readFileSync(join(shellRoot, 'package.json'), 'utf8')
		) as { dependencies: Record<string, string>; devDependencies: Record<string, string> };
		for (const deps of [pkg.dependencies, pkg.devDependencies]) {
			for (const name of Object.keys(deps)) {
				expect(
					name.toLowerCase(),
					`no SSE polyfill may enter the dependency set (found ${name})`
				).not.toMatch(/event-?source/);
			}
		}
		// Comment prose is stripped first: the module's doc comments NAME
		// EventSource precisely to say why it is not used (a comment does not
		// execute — the same rule chat-turn.test.ts records).
		const source = readFileSync(join(shellRoot, 'src/lib/chat/spine.ts'), 'utf8');
		const code = source
			.split('\n')
			.filter((line) => {
				const trimmed = line.trim();
				return !trimmed.startsWith('//') && !trimmed.startsWith('*') && !trimmed.startsWith('/*');
			})
			.join('\n');
		expect(code, 'the spine parses SSE by hand — EventSource cannot POST with a bearer').not.toContain(
			'EventSource'
		);
		expect(code, 'the spine adds no streaming library').not.toMatch(
			/from '(eventsource|event-source-polyfill|sse\.js)'/
		);
	});

	test('the_built_js_stays_within_half_a_kib_gzipped_of_the_r0_baseline', { timeout: 180_000 }, async () => {
		// THE REFACTOR BAND (plan 25 §3's envelope law, renamed and re-based
		// as a named act in M3-f), and the pin measures rather than trusts: it
		// builds the client and gzips every emitted JS file with the SAME
		// routine that measured the baseline below. The band is a NAMED act to
		// move — the same shape as the kernel's SQL census.
		const { execFileSync } = await import('node:child_process');
		const { gzipSync } = await import('node:zlib');
		const { readdirSync, statSync, rmSync } = await import('node:fs');
		// THE CLEAR IS THE WHOLE GENERATED TREE (R0a, 2026-10-27): `.svelte-kit`
		// and the adapter's folder are shared state, and the measured defect
		// class is a SECOND build on the same checkout (an operator's
		// `pnpm build`, a second suite run) clearing `.svelte-kit/output`
		// mid-build — the loser surfaces `ENOENT: scandir
		// '.svelte-kit/output/server'` inside `vite build` (or the ENOTEMPTY
		// twin on `build`), both reproduced here by racing two builds. The
		// output-only clear this pin carried before the round provably covers
		// nothing: the kit re-runs `sync.all` and its own rm of `output`
		// inside EVERY build (drilled: with the clear neutered, a deleted
		// `output/server` still builds green). Every byte under both roots is
		// generated intermediate state, never tracked.
		const clearGenerated = (): void => {
			rmSync(join(shellRoot, '.svelte-kit'), { recursive: true, force: true });
			rmSync(join(shellRoot, 'build-test'), { recursive: true, force: true });
		};
		const servedAt = () =>
			statSync(join(shellRoot, 'build', 'index.html'), { throwIfNoEntry: false })?.mtimeMs;
		const before = servedAt();
		// THE BUILD MUST SEE THE LANE'S OWN ENVIRONMENT: inherited `VITEST` /
		// `NODE_ENV=test` flip vite's resolve conditions and produce a SMALLER,
		// DIFFERENT bundle (39 files / 226 KB vs 45 files / 203 KB — measured),
		// which would measure the wrong artifact. The env is stripped to what a
		// plain `pnpm build` on CI would carry.
		const cleanEnv: Record<string, string> = {};
		for (const [key, value] of Object.entries(process.env)) {
			if (value === undefined) continue;
			if (key === 'VITEST' || key === 'NODE_ENV' || key === 'VITEST_POOL_ID') continue;
			cleanEnv[key] = value;
		}
		cleanEnv['SHELL_BUILD_DIR'] = 'build-test';
		// And run it at LOW scheduler priority: a six-second build inside a
		// vitest worker starves the other workers' quick shell-outs (one
		// pre-existing 5 s-bounded pin timed out beside it once — the R135
		// class), and `nice` is the portable way to take the edge off.
		const build = (): void => {
			execFileSync('nice', ['-n', '10', 'pnpm', 'exec', 'vite', 'build'], {
				cwd: shellRoot,
				stdio: 'pipe',
				env: cleanEnv
			});
		};
		// ONE bounded retry, and only on a thrown build: a raced sibling's rm
		// can land between this build's phases no matter what this pin clears
		// (the race is the OTHER process's buildStart). A raced build always
		// THROWS — it never completes into a corrupt tree — so the retry can
		// never measure a wrong artifact: it re-clears and rebuilds alone.
		try {
			clearGenerated();
			build();
		} catch {
			clearGenerated();
			build();
		}
		expect(servedAt(), 'the folder a kernel serves is left alone').toBe(before);
		const dist = join(shellRoot, 'build-test', '_app');
		const jsFiles: string[] = [];
		const walk = (dir: string): void => {
			for (const entry of readdirSync(dir, { withFileTypes: true })) {
				const path = join(dir, entry.name);
				if (entry.isDirectory()) walk(path);
				else if (entry.name.endsWith('.js')) jsFiles.push(path);
			}
		};
		walk(dist);
		expect(jsFiles.length, 'the build emitted JS').toBeGreaterThan(3);
		let total = 0;
		for (const file of jsFiles) {
			if (!statSync(file).isFile()) continue;
			total += gzipSync(readFileSync(file)).length;
		}
		// Baseline measured 2026-10-26 at the pre-round tip (9f5c5be0), 45 JS
		// files, with this pin's own gzip routine (node zlib, default level):
		// 203,185 bytes gzipped. Plan 25 §3 budgeted +3 KiB; the round's
		// deliverable measured +5,067 bytes (the streaming states, the five-
		// locale failure/posture copy, the web-posture fallback core, the
		// spine), so the ceiling became the MEASUREMENT — the budget moved as
		// a NAMED ACT (the SQL-census pattern), recorded in the register.
		//
		// THE LAW IS NOW THE REFACTOR BAND (M3-f, plan 26 §5, named act): the
		// Tier A registry round is a REFACTOR — surface literals move from
		// AppShell/the chat page into `lib/extensions/**` — so the envelope
		// may move ±0.5 KiB around the R0 baseline and NOT ONE BYTE MORE, in
		// BOTH directions (a shrink is a surface silently lost, the same
		// failure a growth is). R0 baseline measured 2026-10-27 at 1effc85d
		// (the repaired pin, R0a), 45 JS files, this pin's own routine:
		// 207,772 bytes gzipped. Moving the band is a named act; the register
		// row carries it.
		//
		// NAMED ACT (M3-g, plan 27 G-3, measured 2026-10-27): the audit
		// principal filter's shell surface — the audit page's ?principal=
		// read + filter chip + clear link, the governance role-row footprint
		// link, the audit.ts wire param, and three message keys × five
		// locales — grew the built JS to 208,726 bytes gzipped (+954 over the
		// R0 midpoint; +626 over the refactor's landed 208,100). The band's
		// midpoint MOVES to the measurement, the same named act the plan-25
		// round made; the register row carries it.
		//
		// NAMED ACT (A-4, the approve-action round, C2 G-6 — the III-6
		// amendment, measured 2026-10-28): the review surface's ONE write —
		// the digest-carrying approve transport (`lib/api/approve.ts`), the
		// affordance + the rendered receipt on the live listing, the parity
		// row's named mutate, and seven message keys × five locales — grew
		// the built JS to 210,568 bytes gzipped (+1,842 over the M3-g
		// midpoint). The amendment is a BUILD round, not a refactor: the
		// surface grew by a named act, the band's midpoint moves to the
		// measurement, and the register row carries it.
		//
		// NAMED ACT (F-2, the audit-filter round, measured 2026-10-28): the
		// audit surface's `since` arm — the URL-read bound + its chip and
		// clear link, the labeled datetime input whose Apply writes the URL
		// and re-reads, the audit.ts wire param, and four message keys ×
		// five locales — grew the built JS to 211,244 bytes gzipped (+676
		// over the A-4 midpoint). The bound is a named act, the band's
		// midpoint moves to the measurement, and the register row carries it.
		//
		// NAMED ACT (LL-04 §1.4, the cite-or-abstain render, measured
		// 2026-10-28): the answer's support surface — the pure claims module
		// (`lib/chat/claims.ts`: the sentence↔claim mapping, index-resolved
		// chips), the spine's typed-final + trailing-support parse, the
		// generated arm's abstained card / provenance chips / dimmed
		// unsupported sentences / verdict line, the replayed verdict, and
		// seven message keys × five locales — grew the built JS to 213,910
		// bytes gzipped (+2,666 over the F-2 midpoint). §1.4 is a BUILD
		// round, not a refactor: the surface grew by a named act, the
		// band's midpoint moves to the measurement, and the register row
		// carries it. AND AGAIN (2026-10-30, the S-4 onboarding round):
		// the retrieval model's download surface (settings section + poll,
		// the Advanced fold, the drag-region fix, 30 message keys × five
		// locales) → 215,696 gzipped (+1,786) — the same law: a named
		// surface act moves the midpoint, the register row carries it.
		// AND AGAIN (2026-10-30, the dsh-harness UX round): the resizable
		// sidebar (the layout store, the divider gesture, the persisted
		// width preference, the settings foot) → 216,921 gzipped (+1,225)
		// — the same law: named act, midpoint moves, register carries it.
		// AND AGAIN (the proof-surface reveal round): the right-click
		// visibility store + the NATIVE context menu + the browser
		// fallback — the nav markup got SMALLER (default-hidden surfaces)
		// → 216,146 gzipped (−775): the band's shrink side is the same
		// law (a shrink beyond the band is a surface change too). AND
		// AGAIN (the settings PAGE round): /settings as a route — the
		// category rail + the content panes + the About facts → 218,526
		// gzipped (+2,380): named act, midpoint moves, register carries it.
		// AND AGAIN (2026-10-31, the W-2 wizard round): the posture decision
		// screen (the one-time gate surface, three postures + progressive
		// disclosure) + the "How StewardMem runs" Settings section + 30
		// message keys × five locales → 225,336 gzipped (+6,810): named act,
		// midpoint moves, register carries it.
		// AND AGAIN (2026-10-31, the W-T2 detections round): the proposal
		// cards (the detection report beside the ONE choice — the shared
		// component the gate and the run-mode section both render) + the
		// shared wire types + 8 message keys × five locales → 227,450
		// gzipped (+2,114, two-build measured): named act, midpoint moves,
		// register carries it.
		// AND AGAIN (2026-11-02, the workspace-import round): the Settings
		// import section (the D3 card's promise made an affordance: the
		// picker by name + the report render + the named act + the undo) +
		// 18 message keys × five locales → 230,956 gzipped (+3,506): named
		// act, midpoint moves, register carries it.
		// AND AGAIN (2026-11-06, the CG-12 rerank round): the rerank tier's
		// fact surface (the settings section + the /health/db echo read +
		// 9 message keys × five locales) → 232,483 gzipped (+1,527): named
		// act, midpoint moves, register carries it. AND AGAIN (2026-11-06,
		// the CG-12 write round): the owned choice (the flip + the disclosed
		// one-time download + 5 message keys × five locales) → 233,200
		// gzipped (+717): named act, midpoint moves, register carries it.
		// AND AGAIN (2026-11-06, the dependency-update round): in-range
		// bumps across the shell tree (no surface change) → 235,144
		// gzipped (+1,944): named act, midpoint moves, register carries it.
		// AND AGAIN (2026-11-11, the provenance-marker round): the queue
		// render's derived_from badge + the producer reference line + 5
		// message keys × five locales → 236,342 gzipped (+1,198): named act,
		// midpoint moves, register carries it.
		// AND AGAIN (2026-11-12, the customer-journey round): the /journey
		// route (the operator's chain-projected transparency read), its api
		// module, the core-journey extension + the sidebar surface, and 28
		// message keys × five locales → 243,077 gzipped (+6,735): named act,
		// midpoint moves, register carries it.
		// AND AGAIN (2026-11-13, the markdown+mermaid round): the chat's
		// answers render as MARKDOWN DOCUMENTS — svelte-exmarkdown (remark +
		// GFM: tables, task lists, strikethrough, autolinks), highlight.js
		// (core + 11 registered grammars), and mermaid (the diagram engine)
		// — with the two whales (mermaid ~1.2 MB, hljs ~150 KB) LAZY-LOADED
		// as separate chunks: the initial bundle stays at the old midpoint,
		// the total payload carries the renderers, the diagram engine mounts
		// under securityLevel 'strict', and the raw-HTML ban holds (HAST →
		// Svelte components; rehype-raw deliberately absent) → 1,806,313
		// gzipped (+1,563,236 — the round's explicit mandate: markdown as
		// structured content, mermaid as an actual graph visualisation):
		// named act, midpoint moves, register carries it.
		// S5 (round 21) re-base, the named act: 1_806_313 → 1_807_430
		// (+1,117 gzipped — the citation-record compaction: the M3-b
		// disclosure pattern for the claim record, the deterministic tier's
		// one-line source naming (`claims_record_collapsed`), the uncited
		// arm that never collapses, and 4 keys ×5 locales).
		// UI1 (the quiet-surface round) re-base, the named act: 1_807_430 →
		// 1_808_365 (+935 gzipped — the round's mandate is NEW SURFACE, and
		// the accounting owns it: ADDED the one-meta-row compile body
		// (turn-meta.ts the pure module, the turnMeta/evidenceChip/
		// evidenceList snippets, metaDotClass/recalledSentence), the
		// composer's posture badge (+LockIcon, +factsTitle re-homing the
		// footer's model fact), the verdict counts through the model
		// (quoted/paraphrase), and 3 keys ×5 locales (chat.support.counts,
		// chat.badge.ondevice[.tip]); REMOVED the three stacked rows' markup
		// (the support/tier <p>s, the old evidenceDisclosure button, the
		// answered heading + inline button, the visible hint <p>, the entire
		// footer + its wireFaultMessage import) — DOM noise, not compiled
		// bytes: every SENTENCE the old rows carried stays rendered by law,
		// so the i18n payload did not shrink, and the quiet came from
		// collapsing STRUCTURE, not from deleting copy).
		// AND AGAIN (2026-12-02, the whole-tree dependency round): in-range
		// bumps with NO surface change — Tauri 2.13 (crate + @tauri-apps/api
		// + cli, one release), SvelteKit 3.4, Svelte 5.59, @zag-js 1.49,
		// vite 8.4, tailwind-variants 4.1 — → 1_814_633 gzipped (+6,268). The
		// growth was BISECTED, not assumed: reverting @zag-js to 1.47 alone
		// gives back ~1.4 KB of it; the rest is spread across ~30 small route
		// chunks (the shared runtime each one imports). mermaid 12.4.0 is NOT
		// in this number — it costs +72 KB on its own and is held off by the
		// override in pnpm-workspace.yaml until it gets its own named act.
		// Named act, midpoint moves, register carries it.
		// AND AGAIN (2026-12-06, the chat-truth-contract round's coding
		// path): NEW SURFACE, named: the spine's `route` frame and the
		// coding run's own reader (`codingRunSpine`, `createCodingParser`),
		// the change-set verbs (`lib/api/coding.ts`: approve and reject),
		// the coding block (`CodingRun.svelte`: the route sentence, the run's
		// progress, the receipt with the diff, approve / discard), and 22
		// keys ×5 locales → 1_819_498 gzipped (+4,865). Named act, midpoint
		// moves, the round's evidence file carries it.
		// AND AGAIN (2026-12-12, the shell-polish round A–G): NEW SURFACE and
		// a REFACTOR, named: the skeleton primitive behind seven loading
		// surfaces (one `common.loading` key ×5 locales), the motion layer
		// (the keyed page-enter wrapper, row-enter with its capped stagger,
		// verdict-enter, and their reduced-motion guard), the audit showcase
		// row (per-domain verdict chips + the newest loaded event + 4 keys ×5
		// locales), and the window-launch/titlebar/icon work (config and
		// asset bytes, not JS) → 1_821_354 gzipped (+1,856): named act,
		// midpoint moves, the plan and its gate record carry it.
		// AND AGAIN (2026-12-12, the shell-polish round B): NEW SURFACE and
		// the audit's fixes, named: the ingest GUI (the typed contract
		// `ingest.ts` + the settings section + 34 keys ×5 locales), the
		// keyboard sidebar resizer, the native View menu bridge and its
		// visibility-filter law, the contrast tokens, and the copy fixes →
		// 1_827_890 gzipped (+6,536). Named act, midpoint moves, the round's
		// handoff carries it.
		// AND AGAIN (2026-12-13, the day sheet round, plan 04, DS-04): NEW
		// SURFACE, named: the Today page (the person's own work record: the
		// composer, the inline correct/remove pair, the targets' progress
		// bars, the share's confirmation dialog), its typed wire
		// (`lib/api/work.ts`), the day helpers (`today-day.ts`), the
		// coreWork extension + the hidden-by-default sidebar surface, the
		// census's method-qualified derivation, and 57 message keys × five
		// locales → 1_836_497 gzipped (+8,607). Named act, midpoint moves,
		// the round's ledger carries it.
		// AND AGAIN (2026-12-13, the day sheet round's plan 05, DS-05):
		// NEW SURFACE, named: the capture links — the typed wire's link
		// shapes, the chat footer's Add-to-Today affordance, the Today
		// page's link title line (type icon + title / removed), the draft
		// handoff, and 5 message keys × five locales → 1_838_330 gzipped
		// (+1,833). Named act, midpoint moves, the round's ledger carries it.
		// RE-BASED 2026-12-15 (a named act, W-P4/HT-9): SafeLink joins the
		// renderer map — the anchor override that allowlists schemes,
		// shows the real host, and opens only through the Rust
		// open_external_url seam after a confirm. Measured +1,292 bytes
		// gzipped over the prior baseline; a security affordance is a
		// surface change, which is exactly what this band exists to name.
		// AND AGAIN (2026-12-15, the W-P4 verification round): the link
		// label decodes — IDN punycode hosts to Unicode, mailto to the
		// bare address (`link-label.ts` + SafeLink's label), the confirm
		// sheet still naming the RAW href → 1_840_045 gzipped (+423).
		// Named act, midpoint moves, the round's ledger carries it.
		// AND AGAIN (2026-12-15, the lookalike closure on that label): an
		// IDN host now names its `xn--` wire form beside the readable name
		// (`idnHref` for the sheet, the paired label) — a decoded lookalike
		// alone was a spoofing aid → 1_840_154 gzipped (+109). Named act,
		// midpoint moves, the round's ledger carries it.
		// AND AGAIN (2026-12-15, the private cloud label): the app stops
		// claiming every answer stays on the device. One new key and three
		// longer sentences × five locales (`chat.tier.pcc`, the badge, its
		// tooltip, the AI disclosure) and the page's `tierSentence` →
		// 1_840_739 gzipped (+585). Named act, midpoint moves.
		//
		// The store edition's own port (2026-12-16): the same day's connect
		// form left again, the gate and Restart follow the port the core
		// names → 1_840_816 gzipped (+77 over 1_840_739). Named act.
		//
		// AND AGAIN (2026-12-17, the native Mac round): NEW SURFACE, named: the
		// system's own icons with their drawn fallbacks (`icons.ts`,
		// `SystemIcon.svelte`; about 4.8 KB of it, measured by building
		// without them), the row under each answer (copy, branch, pin, read
		// aloud, age), the Dictate button, the accent bridge, and 10 keys × five
		// locales → 1_849_780 gzipped (+8,964). Then Settings → Appearance:
		// the iTerm2 theme reader, the appearance store, its pane, and 13
		// keys × five locales → 1_854_376 (+4,596). Then the side chat (its
		// panel, store and button), Talk (the listen-ask-read loop, its button
		// and failure line), and 12 keys × five locales → 1_858_511 (+4,135).
		// Named act, midpoint moves.
		//
		// AND AGAIN (M27-2, the resident shell): the Settings back arrow
		// (1_859_046 at 4656f7c8, +535), then the link router, the menu-bar
		// setting and its first-close notice, the one-memory page, and 9 keys
		// × five locales → 1_862_943 (+3,897). Named act, midpoint moves.
		//
		// AND AGAIN (M27-3, the job ledger's page): the job client, the job
		// store, the status line under the composer and in the import
		// section, and 13 keys × five locales → 1_863_937 (+994). Named act,
		// midpoint moves.
		//
		// AND AGAIN (M27-3, the terminal panel): the panel under the composer
		// (the program picker, its one text field, the output lines), its
		// store, and 14 keys × five locales → 1_866_013 (+2,076), measured on
		// two builds. Named act, midpoint moves.
		//
		// AND AGAIN (M27-4, folders by consent): the folder list in the import
		// section (add a folder, import the folders, the per-folder light, the
		// count sentence and Retry those), and 11 keys × five locales →
		// 1_867_747 (+1,734), measured on two builds. Named act, midpoint moves.
		//
		// AND AGAIN (M27-4, what StewardMem can read): the terminal's move to
		// the window's right edge had left main at 1_868_186 (+439, inside the
		// band); then Settings › General's folder list with Remove and the
		// permission receipt, Settings › Advanced's projects list, the typed
		// grant read, and 16 keys × five locales → 1_870_808 (+2,622 over main,
		// +3,061 over the old midpoint), measured on two builds. Named act,
		// midpoint moves.
		//
		// AND AGAIN (M27-4, the steps by macOS version): the three-branch
		// sentence, the Open Privacy & Security button and its refusal line,
		// and 3 keys × five locales → 1_871_730 (+922), measured on two
		// builds. Named act, midpoint moves.
		//
		// AND AGAIN (2026-12-22, M27-5, a copy of the records as files):
		// Settings › General's copy section (the folder, the line of files,
		// last sync and not shown, Choose folder and Stop keeping a copy, the
		// two sentences before the picker, the store's absence line) and 13
		// keys × five locales → 1_874_557 (+2,827), measured on two builds.
		// Named act, midpoint moves.
		//
		// AND AGAIN (2026-12-23, M27-6, Siri & Spotlight): Settings ›
		// General's four switches with a sentence each, the line that says
		// how much is in Spotlight, the refusal line, and 11 keys × five
		// locales → 1_876_960 (+2,403), measured on two builds. Named act,
		// midpoint moves.
		//
		// AND AGAIN (2026-12-23, a slow start is starting, not failed, merged
		// over main): the rerank switch's six answer sentences and its re-read
		// after an act, the start check's wait for a kernel or service still
		// starting, the run mode's preselection, re-read machine report and
		// its wait to take the folders until the service answers, and 9 keys
		// × five locales → 1_878_659 (+1,699), measured on two builds. Named
		// act, midpoint moves.
		//
		// AND AGAIN (2026-12-23, the bearer only to our own kernel): the
		// start check's start shared with the run mode, which now starts the
		// app's own kernel after Stop and says so, the rerank sentence that
		// turns to applied, and 3 keys × five locales → 1_879_442 (+783),
		// measured on two builds. Named act, midpoint moves.
		//
		// AND AGAIN (2026-12-23, a kernel proves it is ours before the page
		// sends the bearer): the proof asked before each request, the start
		// check's question about a kernel this app did not start, and 2 keys
		// × five locales → 1_880_626 (+1,184), measured on two builds. Named
		// act, midpoint moves.
		//
		// AND AGAIN (2026-12-23, the page lets go of the bearer when its
		// kernel ends): the core's notice, the credential dropped and armed
		// again, the stopped screen, and 2 keys × five locales → 1_881_505
		// (+879, of which 425 came with the diagram that loads nothing from
		// outside), measured on two builds. Named act, midpoint moves.
		//
		// AND AGAIN (2026-12-23, text not yet sent outlives its kernel): the
		// page kept mounted, hidden and inert behind the stopped screen, the
		// focus given to that screen and back, the shortcuts, dialogs, Talk
		// and reading aloud that wait or stop meanwhile, and the 258 of the
		// token the store edition makes itself → 1_882_210 (+705), measured
		// on two builds. Named act, midpoint moves.
		//
		// AND AGAIN (2026-12-24, a program with another signature is named):
		// the notice that lists each refused program, the question asked when
		// the kernel answers and after a refused start in the terminal or
		// Talk, the same sentence in the start check, the run mode and the
		// import, and 3 keys × five locales → 1_883_221 (+1,011), measured on
		// two builds. Named act, midpoint moves.
		//
		// AND AGAIN (2026-12-24, the reason the app's own kernel did not
		// start): Settings gives it in the start check's words with the last
		// error beside it, a reason that had no words has them, the folder
		// lists read again after a run-mode switch, the direct download's
		// line on folders picked for reading, and 2 keys × five locales →
		// 1_884_028 (+807), measured on two builds. Named act, midpoint moves.
		// 2026-12-24, one credential for each store (M27-6, 6.12): the line under
		// the Siri and Spotlight switches that says an old key is not withdrawn
		// yet, 1 key × five locales → 1_884_961 (+933), measured on two
		// builds. Named act, midpoint moves.
		// 2026-12-24, the search model is downloaded only after a yes (M27-4,
		// 4.19): the question, its button in Settings, the reason of a refused
		// save in words, and 7 keys × five locales → 1_887_805 (+2,844),
		// measured on two builds. Named act, midpoint moves.
		// 2026-12-24, the findings in the app: unsent text kept over a full
		// reload, the service that is installed, a sentence for each refusal of
		// it, the dot that says why it is not green, a job's phase in words, what
		// Siri sends to Apple, one form of address in each language, and 20 keys
		// × five locales → 1_890_628 (+2,823), measured on two builds. Named
		// act, midpoint moves.
		// 2026-12-25, the menu at the top of the screen in the page's language:
		// 22 keys × five locales → 1_891_929 (+1,301, of which 174 came with
		// what landed before it), measured on two builds. Named act, midpoint
		// moves.
		// 2026-12-25, faults seen in the built app: one start in every language,
		// the dialog's cross with its own look and close action, one arrow for
		// every way back, the words for a note saved through Siri or Shortcuts,
		// 1 key × five locales → 1_892_737 (+808), measured on two builds.
		// Named act, midpoint moves.
		// 2026-12-25, four small texts: one waiting proposal in the singular,
		// the copy of the records named as Settings names it, the search model
		// called downloading only when the kernel said so, 1 key × five locales
		// → 1_893_480 (+743, of which 498 came with what landed before it),
		// measured on two builds. Named act, midpoint moves.
		// 2026-12-25, the texts that stood in the page itself: the trace and
		// decision tables, the diagram's three lines, how long a record is
		// valid, the word beside a score and the fold-out of Advanced, 27 keys
		// × five locales → 1_895_875 (+2,395, of which 318 came with what
		// landed before it), measured on two builds. Named act, midpoint moves.
		// 2026-12-25, the review list follows what is decided elsewhere: it is
		// read again in place, the reader's row stays put, and an approval that
		// came second says so, 1 key × five locales → 1_896_836 (+961),
		// measured on two builds. Named act, midpoint moves.
		// 2026-12-25, a refused approval gives its own reason, and the list read
		// after it says whether the row changed or left, 4 keys × five locales
		// → 1_897_615 (+779), measured on two builds. Named act, midpoint
		// moves.
		// 2026-12-27, text typed by hand waits in Review on the store edition:
		// the form files a proposal there and says so, 2 keys × five locales
		// → 1_898_170 (+555), measured on two builds. Named act, midpoint
		// moves.
		// 2026-12-27, an answer nothing in memory backs waits behind a closed
		// card, and a sentence memory does not carry is dimmed where it stands,
		// 2 keys × five locales → 1_899_891 (+1,721), measured on two builds.
		// Named act, midpoint moves.
		// 2026-12-27, when the app cannot read its edition, text typed by hand
		// waits in Review and the form says why, 1 key × five locales
		// → 1_900_630 (+739), measured on two builds. Named act, midpoint
		// moves.
		// 2026-12-28, the page says what an interview is when it cannot open one,
		// and an answer whose tier nobody knows no longer reads as made here,
		// 2 keys × five locales → 1_901_173 (+543), measured on two builds.
		// Named act, midpoint moves.
		// 2027-01-01, a chat too long for this Mac asks before it goes to Apple's
		// cloud, in both chats, with a switch in Settings and its texts, 8 keys
		// × five locales → 1_904_143 (+2,970), measured on two builds. Named act,
		// midpoint moves.
		const R0_BASELINE = 1_904_143;
		const BAND = 512;
		expect(
			Math.abs(total - R0_BASELINE),
			`the built JS is ${total} bytes gzipped; the refactor band holds it to ` +
				`${R0_BASELINE} ± ${BAND} — a growth or a shrink beyond the band is a surface change, not a refactor`
		).toBeLessThanOrEqual(BAND);
	});
});
