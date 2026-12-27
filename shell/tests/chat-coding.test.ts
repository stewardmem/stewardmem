import { describe, expect, test, vi } from 'vitest';
import type { CodingEvent, SpineHandlers, SpineRoute } from '../src/lib/chat/spine';

/**
 * The coding path in one conversation, pinned at the module boundary: the
 * memory route's `route` frame, the coding run's own stream, and the
 * change-set verbs. The kernel never runs here; every stream is a fixture.
 *
 * The laws:
 *  1. A `route` frame is TERMINAL and reaches `onRoute`, never a memory
 *     answer and never a contract violation.
 *  2. A consumer without `onRoute` sees the route as a named stream error,
 *     never silence.
 *  3. `fromMemory` rides the wire as `from_memory: true`, and only then.
 *  4. The coding stream parses its own vocabulary, in order, and a stream
 *     that ends without `run_ended` or `error` is a contract violation.
 *  5. A refusal before the coding stream is the kernel's named answer.
 *  6. The approve reports what the kernel applied, or its named refusal.
 */

type FetchMock = (input: RequestInfo | URL, init?: RequestInit) => Promise<Response>;
let responder: FetchMock = async () => new Response('no wire', { status: 599 });
const calls: { url: string; body: string | null; method: string }[] = [];
vi.stubGlobal(
	'fetch',
	vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
		const url = input instanceof Request ? input.url : String(input);
		const method = init?.method ?? (input instanceof Request ? input.method : 'GET');
		const body =
			typeof init?.body === 'string' ? init.body : input instanceof Request ? await input.clone().text() : null;
		calls.push({ url, body, method });
		return responder(input, init);
	})
);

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
	return new Response(body, { status: 200, headers: { 'content-type': 'text/event-stream' } });
}

const frame = (name: string, data: unknown) => `event: ${name}\ndata: ${JSON.stringify(data)}\n\n`;

function memoryHandlers(withRoute: boolean) {
	const seen = {
		routes: [] as SpineRoute[],
		errors: [] as { code: string }[],
		finals: 0
	};
	const handlers: SpineHandlers = {
		onGrounding: () => {},
		onDelta: () => {},
		onFinal: () => {
			seen.finals += 1;
		},
		onSupport: () => {},
		onStreamError: (error) => {
			seen.errors.push(error);
		},
		onRefusal: () => {},
		onTransportFault: () => {},
		...(withRoute ? { onRoute: (route: SpineRoute) => void seen.routes.push(route) } : {})
	};
	return { seen, handlers };
}

const CODING_ROUTE = {
	path: 'coding',
	project: 'garden log',
	objective: 'fix the parser in the garden log',
	message: 'This asks for a change to garden log.'
};

describe('the route frame on the memory turn', () => {
	test('a_route_frame_is_terminal_and_reaches_onRoute', async () => {
		const { turnSpine } = await import('../src/lib/chat/spine');
		responder = async () => sseResponse([frame('route', CODING_ROUTE)]);
		const { seen, handlers } = memoryHandlers(true);
		await turnSpine({ message: 'fix the parser in the garden log' }, handlers).done;
		expect(seen.routes).toEqual([CODING_ROUTE]);
		expect(seen.errors, 'a route is an outcome, not a contract violation').toEqual([]);
		expect(seen.finals).toBe(0);
	});

	test('the_ask_and_unregistered_routes_parse_and_a_malformed_one_does_not', async () => {
		const { turnSpine } = await import('../src/lib/chat/spine');
		const ask = { path: 'ask', candidates: ['a', 'b'], objective: 'fix it', message: 'which?' };
		responder = async () => sseResponse([frame('route', ask)]);
		let run = memoryHandlers(true);
		await turnSpine({ message: 'fix a and b' }, run.handlers).done;
		expect(run.seen.routes).toEqual([ask]);

		const unregistered = { path: 'unregistered', named: '~/x', message: 'not registered' };
		responder = async () => sseResponse([frame('route', unregistered)]);
		run = memoryHandlers(true);
		await turnSpine({ message: 'fix ~/x' }, run.handlers).done;
		expect(run.seen.routes).toEqual([unregistered]);

		responder = async () => sseResponse([frame('route', { path: 'coding', message: 'no project' })]);
		run = memoryHandlers(true);
		await turnSpine({ message: 'fix' }, run.handlers).done;
		expect(run.seen.routes).toEqual([]);
		expect(run.seen.errors.map((e) => e.code)).toEqual(['contract_violation']);
	});

	test('an_interview_reaches_onRoute', async () => {
		const { turnSpine } = await import('../src/lib/chat/spine');
		const interview = { path: 'interview', objective: 'the kettle broke', message: 'a problem' };
		const extra = { worktype: null, tier_ceiling: 'local_model', budget: { output_tokens: 192, seconds: 300 } };
		responder = async () => sseResponse([frame('route', { ...interview, ...extra })]);
		const { seen, handlers } = memoryHandlers(true);
		await turnSpine({ message: 'the kettle broke' }, handlers).done;
		expect(seen.routes).toEqual([interview]);
		expect(seen.errors).toEqual([]);
	});

	test('a_consumer_without_onRoute_sees_a_named_error', async () => {
		const { turnSpine } = await import('../src/lib/chat/spine');
		responder = async () => sseResponse([frame('route', CODING_ROUTE)]);
		const { seen, handlers } = memoryHandlers(false);
		await turnSpine({ message: 'fix the parser in the garden log' }, handlers).done;
		expect(seen.errors.map((e) => e.code)).toEqual(['route_unhandled']);
	});

	test('fromMemory_rides_the_wire_only_when_set', async () => {
		const { turnSpine } = await import('../src/lib/chat/spine');
		responder = async () => sseResponse([frame('route', CODING_ROUTE)]);
		calls.length = 0;
		await turnSpine({ message: 'fix it', fromMemory: true }, memoryHandlers(true).handlers).done;
		await turnSpine({ message: 'fix it' }, memoryHandlers(true).handlers).done;
		const bodies = calls.filter((c) => c.url.endsWith('/chat/turns')).map((c) => JSON.parse(c.body ?? '{}'));
		expect(bodies[0]).toMatchObject({ message: 'fix it', from_memory: true });
		expect(bodies[1]).not.toHaveProperty('from_memory');
	});
});

describe('the coding run stream', () => {
	const PROPOSAL = {
		proposal_id: 7,
		digest: 'd'.repeat(64),
		project: 'garden log',
		files: [{ path: 'note.txt', status: 'added' }],
		diff: '+from the coding run',
		diff_truncated: false,
		diff_digest: 'e'.repeat(64)
	};

	async function run(chunks: string[], status = 200, refusal?: unknown) {
		const { codingRunSpine } = await import('../src/lib/chat/spine');
		responder = async () =>
			status === 200
				? sseResponse(chunks)
				: new Response(JSON.stringify(refusal), { status, headers: { 'content-type': 'application/json' } });
		const events: CodingEvent[] = [];
		const refusals: unknown[] = [];
		calls.length = 0;
		await codingRunSpine(
			{ session: 's1', project: 'garden log', objective: 'write note.txt' },
			{
				onEvent: (event) => void events.push(event),
				onRefusal: (r) => void refusals.push(r),
				onTransportFault: () => {}
			}
		).done;
		return { events, refusals };
	}

	test('the_run_streams_its_own_vocabulary_in_order', async () => {
		const { events } = await run([
			frame('run_started', { session: 's1', project: 'garden log' }),
			': keep-alive\n\n',
			frame('delta', { text: 'Writing the note.' }),
			frame('tool_call', { call_id: 'c1', name: 'write' }),
			frame('tool_effect', { call_id: 'c1', ok: true, preview: '', truncated: false }),
			frame('proposal_ready', PROPOSAL),
			frame('run_ended', { stop_reason: 'Completed', tool_effects: 1, proposal_id: 7 })
		]);
		expect(events.map((e) => e.kind)).toEqual([
			'started',
			'delta',
			'tool_call',
			'tool_effect',
			'proposal',
			'ended'
		]);
		const proposal = events.find((e) => e.kind === 'proposal');
		expect(proposal).toMatchObject({
			proposalId: 7,
			digest: 'd'.repeat(64),
			files: [{ path: 'note.txt', status: 'added' }],
			diffTruncated: false
		});
		const sent = calls.find((c) => c.url.endsWith('/chat/coding/runs'));
		expect(JSON.parse(sent?.body ?? '{}')).toEqual({
			session: 's1',
			project: 'garden log',
			objective: 'write note.txt'
		});
	});

	test('a_tool_call_carries_its_arguments_and_an_old_server_reads_as_none', async () => {
		const { parseCodingPayload } = await import('../src/lib/chat/spine');
		expect(
			parseCodingPayload(
				'tool_call',
				JSON.stringify({
					call_id: 'c1',
					name: 'write',
					arguments: '{"path":"note.txt"}',
					arguments_truncated: true
				})
			)
		).toEqual({
			kind: 'tool_call',
			callId: 'c1',
			name: 'write',
			arguments: '{"path":"note.txt"}',
			argumentsTruncated: true
		});
		expect(parseCodingPayload('tool_call', JSON.stringify({ call_id: 'c1', name: 'read' }))).toEqual({
			kind: 'tool_call',
			callId: 'c1',
			name: 'read',
			arguments: '',
			argumentsTruncated: false
		});
	});

	test('the_arguments_line_is_one_short_plain_line', async () => {
		const { toolArgumentsLine, TOOL_ARGUMENTS_SHOWN } = await import('../src/lib/chat/spine');
		expect(toolArgumentsLine('{"path":\n  "a.rs"}', false)).toBe('{"path": "a.rs"}');
		expect(toolArgumentsLine('{"path":"a.rs"}', true)).toBe('{"path":"a.rs"}…');
		expect(toolArgumentsLine('', true)).toBe('');
		const long = toolArgumentsLine('x'.repeat(500), false);
		expect(Array.from(long).length).toBe(TOOL_ARGUMENTS_SHOWN + 1);
		expect(long.endsWith('…')).toBe(true);
	});

	test('a_stream_without_a_terminal_is_a_contract_violation', async () => {
		const { events } = await run([frame('run_started', { session: 's1', project: 'garden log' })]);
		expect(events.at(-1)).toMatchObject({ kind: 'error', code: 'contract_violation' });
	});

	test('a_refusal_before_the_stream_is_the_kernels_named_answer', async () => {
		const { events, refusals } = await run([], 400, {
			error: { code: 'coding_project_unregistered', message: '"x" is not a registered project' }
		});
		expect(events).toEqual([]);
		expect(refusals).toEqual([
			{ status: 400, code: 'coding_project_unregistered', message: '"x" is not a registered project' }
		]);
	});
});

describe('the change-set verbs', () => {
	const json = (body: unknown, status = 200) =>
		new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } });

	test('approve_reports_what_the_kernel_applied_and_binds_the_digest', async () => {
		const { approveChangeSet } = await import('../src/lib/api/coding');
		responder = async () =>
			json({ id: 7, status: 'approved', kind: 'coding_change_set', project: 'garden log', applied: ['note.txt'] });
		calls.length = 0;
		const outcome = await approveChangeSet(7, 'd'.repeat(64));
		expect(outcome).toEqual({ kind: 'applied', project: 'garden log', paths: ['note.txt'] });
		const sent = calls.find((c) => c.url.includes('/proposals/7/approve'));
		expect(sent?.url).toContain(`digest=${'d'.repeat(64)}`);
	});

	test('a_named_refusal_is_reported_never_a_success', async () => {
		const { approveChangeSet } = await import('../src/lib/api/coding');
		responder = async () =>
			json(
				{ error: { code: 'coding_change_set_conflict', message: 'note.txt changed in your project' } },
				409
			);
		expect(await approveChangeSet(7, 'd'.repeat(64))).toEqual({
			kind: 'refused',
			status: 409,
			code: 'coding_change_set_conflict',
			message: 'note.txt changed in your project'
		});
		responder = async () => json({ id: 7, status: 'approved', chunk_id: 3 });
		expect(
			await approveChangeSet(7, 'd'.repeat(64)),
			'an approve that did not apply a change set is not reported as applied'
		).toEqual({ kind: 'malformed' });
	});

	test('reject_declines_and_reports_a_refusal_by_status', async () => {
		const { rejectChangeSet } = await import('../src/lib/api/coding');
		responder = async () => json({ id: 7, status: 'rejected' });
		expect(await rejectChangeSet(7)).toEqual({ kind: 'rejected' });
		responder = async () => json({ error: { code: 'forbidden' } }, 403);
		expect(await rejectChangeSet(7)).toEqual({ kind: 'refused', status: 403 });
	});
});
