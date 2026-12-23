import { afterEach, beforeEach, expect, test, vi } from 'vitest';

const TOKEN = 'the-page-bearer';

const core = vi.hoisted(() => ({
	token: (async () => null) as () => Promise<string | null>,
	proven: (async () => true) as (base: string) => Promise<unknown>,
	fault: 'unproven',
	log: [] as string[]
}));

vi.mock('@tauri-apps/api/core', () => ({
	invoke: vi.fn(async (command: string, args?: { base?: string }) => {
		if (command === 'kernel_token') return core.token();
		if (command === 'kernel_proven') {
			core.log.push(`prove ${args?.base}`);
			return core.proven(args?.base ?? '');
		}
		if (command === 'kernel_wire_status') return { kind: core.fault, origin: 'tauri://localhost' };
		return null;
	})
}));

function stream(): Response {
	return new Response('', { status: 200, headers: { 'content-type': 'text/event-stream' } });
}

function bearerOf(input: Request | string, init?: RequestInit): string | null {
	return new Headers(input instanceof Request ? input.headers : init?.headers).get('Authorization');
}

beforeEach(() => {
	vi.resetModules();
	(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
	core.token = async () => TOKEN;
	core.proven = async () => true;
	core.fault = 'unproven';
	core.log = [];
	vi.stubGlobal(
		'fetch',
		vi.fn(async (input: Request | string, init?: RequestInit) => {
			const url = new URL(input instanceof Request ? input.url : input);
			core.log.push(`send ${url.origin} ${bearerOf(input, init)}`);
			return url.pathname.startsWith('/chat/')
				? stream()
				: new Response('[]', { status: 200, headers: { 'content-type': 'application/json' } });
		})
	);
});

afterEach(() => {
	vi.unstubAllGlobals();
	sessionStorage.clear();
	delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
});

type Ending = 'sent' | { fault: string };

const ended = (error: unknown): Ending => ({ fault: (error as { fault?: string }).fault ?? String(error) });

async function readers(): Promise<Record<string, () => Promise<Ending>>> {
	const api = await import('../src/lib/api/client');
	const spine = await import('../src/lib/chat/spine');
	const faults = await import('../src/lib/api/wire-fault');
	const quiet = { onEvent: () => {}, onRefusal: () => {} };
	const streamed = async (
		open: (onTransportFault: (detail: string) => void) => { done: Promise<void> }
	): Promise<Ending> => {
		let fault: string | null = null;
		await open((detail) => (fault = detail)).done;
		return fault === 'wire_error' ? { fault: core.fault } : 'sent';
	};
	return {
		'a typed read': () => api.client.GET('/proposals').then(() => 'sent' as const, ended),
		'a typed write': () =>
			api.client
				.POST('/jobs', { body: { kind: 'import', source: 'shell' } as never })
				.then(() => 'sent' as const, (error) => ({ fault: faults.faultOf(error) })),
		'a chat turn': () =>
			streamed((onTransportFault) =>
				spine.turnSpine({ message: 'hello' }, { ...quiet, onTransportFault } as never)
			),
		'a coding run': () =>
			streamed((onTransportFault) =>
				spine.codingRunSpine({ project: 'p', objective: 'o' }, { ...quiet, onTransportFault })
			)
	};
}

const BASE = 'http://127.0.0.1:8765';

test('no_page_request_leaves_for_a_kernel_that_did_not_prove_itself', async () => {
	const all = await readers();
	for (const answer of [
		async () => false,
		async () => null,
		async () => 'true',
		async () => {
			throw new Error('no such command');
		}
	]) {
		core.proven = answer;
		for (const [name, read] of Object.entries(all)) {
			core.log = [];
			expect(await read(), name).toEqual({ fault: 'unproven' });
			expect(core.log, name).toEqual([`prove ${BASE}`]);
		}
	}
	expect(vi.mocked(fetch)).not.toHaveBeenCalled();
});

test('every_page_request_is_proven_right_before_it_leaves', async () => {
	for (const [name, read] of Object.entries(await readers())) {
		for (const round of [1, 2]) {
			core.log = [];
			expect(await read(), name).toBe('sent');
			expect(core.log, `${name}, round ${round}`).toEqual([`prove ${BASE}`, `send ${BASE} Bearer ${TOKEN}`]);
		}
	}
});

test('a_port_taken_over_after_a_good_answer_gets_nothing_though_no_request_failed', async () => {
	const all = await readers();
	for (const [name, read] of Object.entries(all)) {
		core.proven = async () => true;
		expect(await read(), name).toBe('sent');
		core.proven = async () => false;
		core.log = [];
		expect(await read(), name).toEqual({ fault: 'unproven' });
		expect(core.log, name).toEqual([`prove ${BASE}`]);
	}
});

test('a_token_the_core_withheld_is_asked_for_again_and_used_once_the_kernel_proves_itself', async () => {
	const all = await readers();
	const { bearerWithheld } = await import('../src/lib/api/bootstrap');
	let asked = 0;
	core.token = async () => {
		asked += 1;
		throw 'kernel_unproven';
	};
	for (const read of Object.values(all)) expect(await read()).toEqual({ fault: 'unproven' });
	expect(vi.mocked(fetch)).not.toHaveBeenCalled();
	expect(asked).toBe(4);
	expect(bearerWithheld()).toBe(true);
	core.token = async () => {
		asked += 1;
		return TOKEN;
	};
	for (const read of Object.values(all)) expect(await read()).toBe('sent');
	expect(asked, 'the token is read once more, then kept').toBe(5);
	expect(bearerWithheld()).toBe(false);
	expect(core.log.filter((line) => line.startsWith('send'))).toEqual(
		Array(4).fill(`send ${BASE} Bearer ${TOKEN}`)
	);
});

test('a_kernel_that_is_down_is_named_as_down_and_not_as_unproven', async () => {
	core.proven = async () => false;
	core.fault = 'unreachable';
	const all = await readers();
	expect(await all['a typed read']?.()).toEqual({ fault: 'unreachable' });
	core.fault = 'something new';
	expect(await all['a typed read']?.()).toEqual({ fault: 'unproven' });
});

test('the_proof_is_asked_of_the_origin_the_request_goes_to', async () => {
	const api = await import('../src/lib/api/client');
	expect(api.setApiBase('http://127.0.0.1:18765')).toBe(true);
	await api.client.GET('/proposals');
	expect(core.log).toEqual([
		'prove http://127.0.0.1:18765',
		`send http://127.0.0.1:18765 Bearer ${TOKEN}`
	]);
});

test('without_a_token_the_kernel_still_proves_itself_before_it_is_asked_anything', async () => {
	core.token = async () => null;
	const all = await readers();
	for (const [name, read] of Object.entries(all)) {
		core.proven = async () => true;
		core.log = [];
		expect(await read(), name).toBe('sent');
		expect(core.log, name).toEqual([`prove ${BASE}`, `send ${BASE} null`]);
		core.proven = async () => false;
		core.log = [];
		expect(await read(), name).toEqual({ fault: 'unproven' });
		expect(core.log, name).toEqual([`prove ${BASE}`]);
	}
});

test('without_the_app_the_page_asks_for_no_proof', async () => {
	vi.resetModules();
	delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
	core.log = [];
	const { setBearer } = await import('../src/lib/api/token');
	setBearer('the-serving-origins-token');
	for (const read of Object.values(await readers())) expect(await read()).toBe('sent');
	expect(core.log).toEqual(Array(4).fill(`send ${BASE} Bearer the-serving-origins-token`));
});

test('a_started_kernel_that_is_not_ours_is_refused_before_the_token_is_read', async () => {
	const { startAppKernel } = await import('../src/lib/shell/app-kernel');
	let read = false;
	core.token = async () => {
		read = true;
		return TOKEN;
	};
	const answer = { state: 'alreadyRunning', proven: false };
	expect(await startAppKernel(async () => answer, true)).toEqual({
		kind: 'other',
		status: { state: 'refused', kind: 'unproven', proven: false }
	});
	expect(read).toBe(false);
	expect((await startAppKernel(async () => ({ ...answer, proven: true }), true)).kind).toBe('started');
	expect((await startAppKernel(async () => ({ state: 'started' }), true)).kind).toBe('started');
});
