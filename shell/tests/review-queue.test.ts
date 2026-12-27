import { existsSync, readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { afterEach, expect, test, vi } from 'vitest';
import { cleanup, render, screen, waitFor } from '@testing-library/svelte';
import { m } from '$paraglide/messages.js';
import { shellRoot } from './fixtures';
import { CENSUS_ROUTES, ROUTE_FLOOR } from './route-census';
import { QUEUE_CACHE_KEY } from '../src/lib/queue/model.js';

/**
 * III-6, AS AMENDED — the human review queue: DISPLAY for everyone; APPROVE
 * for the authorized, digest-bound, audited. No reject, no edit.
 *
 * The amendment (the approve-action round, C2 G-6) is an ACT, not a drift:
 * the surface grew ONE write — the approve affordance on a LIVE row, whose
 * call carries the row's DISPLAYED `content_digest`, decided by the kernel's
 * own role gates and audit chain. The pins below hold the amended law:
 *
 *   P1  the queue renders the kernel's pending rows, with the digest visible
 *   P2  the offline render shows the last-known METADATA and NO content —
 *       and NO affordance (no displayed digest, no approve)
 *   P3  the surface carries EXACTLY ONE decision path — the digest-carrying
 *       approve — and no reject, no edit, no other write
 *   P4  a refused queue renders a REFUSAL, not an empty queue — and no
 *       affordance renders on a refused listing
 *   P5  the census, the parity row, the sweep arm and the catalogs carry it
 *   P6  the parity rows for /decisions and /decisions/[id] are TRUE
 *   P7  the affordance: authorized-listing-only, digest-carrying, and the
 *       outcome RENDERED (the humanGated law — a decision the surface
 *       carries is a decision the surface shows)
 *
 * **P3 is still the pin that matters most** — but what it pins changed BY
 * NAME. It is the II-6 `humanGated` pattern applied to a surface: a promise
 * is held by CONSTRAINING IT, not by observing it. The amended promise is
 * narrower and sharper than the old one: the ONE write that exists is the
 * approve, the transport's contract types the digest as REQUIRED, and the
 * scan bans every other decision verb from the route and EVERY module it
 * imports. `reject` and `edit` did not ride along — the amendment's scope
 * is the approve alone.
 *
 * **P2's guard is a TYPE.** The cache's row type declares `content?: never`,
 * so a row carrying the proposal text is not assignable to it; and the cache
 * READER takes only the fields it knows, so a tampered entry cannot put the
 * text on the screen either. Two layers, and the pin holds both.
 */

const state = vi.hoisted(() => ({ wireStatus: 'unreachable' }));

// The Rust core answers "which fault is the webview hitting?". The queue's
// offline arm is driven by a REAL unreachable, not by a mocked flag.
vi.mock('@tauri-apps/api/core', () => ({
	invoke: vi.fn(async (command: string) => {
		if (command === 'kernel_wire_status') return { kind: state.wireStatus };
		if (command === 'kernel_proven') return true;
		if (command === 'kernel_token') return null;
		throw new Error(`unexpected command ${command}`);
	})
}));

const heard = new Map<string, () => void>();
vi.mock('@tauri-apps/api/event', () => ({
	listen: vi.fn(async (event: string, run: () => void) => {
		heard.set(event, run);
		return () => heard.delete(event);
	})
}));

type Responder = (url: string, init: RequestInit | undefined, method: string) => Promise<Response>;
const noWire: Responder = async () => new Response('no wire', { status: 599 });
let responder: Responder = noWire;
const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
	const url = input instanceof Request ? input.url : String(input);
	const method = init?.method ?? (input instanceof Request ? input.method : 'GET');
	return responder(url, init, method);
});
vi.stubGlobal('fetch', fetchMock);

function jsonResponse(body: unknown, status = 200): Response {
	return new Response(JSON.stringify(body), {
		status,
		headers: { 'content-type': 'application/json' }
	});
}

/** One wire row — the kernel's `ProposalView`, as the queue serves it. */
function proposalRow(overrides: Record<string, unknown> = {}): Record<string, unknown> {
	return {
		id: 42,
		kind: 'capture',
		content: 'the bench wiring is lead-safe and labelled',
		content_digest: 'a'.repeat(64),
		source: 'vector',
		authority: 0.8,
		novelty: 0.9137,
		conflict_with: null,
		salience: 0.512,
		created_at: 1750000000,
		screen_verdict: 'clean',
derived_from: 'operator',
producer_ref: null,
shared_pending_count: 1,
		edited_at: null,
		decided_at: null,
		expires_at: 1750003600,
		warn_secs: 600,
		critical_secs: 300,
		owner: 'operator',
		qa_note: null,
		qa_score: 90,
		domain: 'global',
		title: 'Lead-safe wiring note',
		...overrides
	};
}

async function renderRoute(): Promise<void> {
	const module = await import('../src/routes/review/+page.svelte');
	render(module.default);
}

/**
 * Wait for a render proof.
 *
 * The waitFor bound (2 s) sits INSIDE vitest's default 5 s test bound on
 * purpose: with the default on both, a route that never renders fails as
 * `Test timed out in 5000ms` — the arm reddens, but the reader learns nothing
 * about WHY. A proof arm whose failure message is a stopwatch has not spoken,
 * and the P4 drill (the 403 arm collapsing into the empty state) is exactly
 * the case that would have been reported that way.
 */
async function waitForTestId(testId: string): Promise<void> {
	await waitFor(
		() => {
			expect(
				screen.queryByTestId(testId),
				`the render proof "${testId}" never appeared — a surface that renders nothing must FAIL here, never read as an empty queue`
			).not.toBeNull();
		},
		{ timeout: 3000 }
	);
}

/**
 * The source's CODE — comment-only lines removed.
 *
 * This is the II-6 precedent, and it is applied for the same reason: a
 * comment does not execute, so a path that exists only inside one is not a
 * path to the wire. Excluding comment-only lines cannot hide a bypass — the
 * CODE line that would carry it is never excluded.
 *
 * The exclusion is deliberately NARROW: only lines that ARE comments go. A
 * naive strip-from-the-first-`//` would be WORSE, because `"http://…"`
 * contains `//` and it would delete the host out of a real URL and quietly
 * weaken the scan.
 */
function codeOf(source: string): string {
	return source
		.split('\n')
		.filter((line) => {
			const trimmed = line.trim();
			return !trimmed.startsWith('//') && !trimmed.startsWith('*') && !trimmed.startsWith('/*');
		})
		.join('\n');
}

afterEach(() => {
	responder = noWire;
	state.wireStatus = 'unreachable';
	try {
		sessionStorage.clear();
	} catch {
		// no storage
	}
	cleanup();
	Reflect.deleteProperty(window, '__TAURI_INTERNALS__');
	vi.clearAllMocks();
});

// ── P1 · the queue renders the kernel's pending rows ────────────────────────

test('P1 the queue renders the pending rows with the digest visible', async () => {
	responder = async () => jsonResponse([proposalRow()]);
	await renderRoute();
	await waitForTestId('review-list-row');

	const row = screen.getByTestId('review-list-row');
	expect(row.textContent).toContain('42');
	expect(screen.getByTestId('review-row-kind').textContent).toContain('capture');
	expect(screen.getByTestId('review-row-domain').textContent).toContain('global');
	expect(screen.getByTestId('review-row-novelty').textContent).toContain('0.9137');
	expect(screen.getByTestId('review-row-salience').textContent).toContain('0.5120');
	expect(screen.getByTestId('review-row-clean')).toBeTruthy();
	// The content is the reviewer's copy …
	expect(screen.getByTestId('review-row-content').textContent).toContain('lead-safe');
	// … and the digest is the reviewer's COPY HANDLE, because the approve
	// verb is digest-bound: a decision made elsewhere binds to the bytes the
	// reviewer was shown. A display without the digest cannot be used to make
	// a decision elsewhere with any confidence.
	expect(screen.getByTestId('review-row-digest').textContent).toContain('a'.repeat(64));

	// And the request the surface made is the READ, with the pending filter.
	const requested = fetchMock.mock.calls.map(([input]) =>
		input instanceof Request ? input.url : String(input)
	);
	expect(requested.some((url) => new URL(url).pathname === '/proposals')).toBe(true);
	const query = new URL(requested[0]!).searchParams;
	expect(query.get('status')).toBe('pending');
	expect(query.get('limit')).toBe('50');
});

test('P1 one waiting proposal is counted in the singular, online and offline', async () => {
	responder = async () => jsonResponse([proposalRow()]);
	await renderRoute();
	await waitForTestId('review-count');
	expect(screen.getByTestId('review-count').textContent).toBe('1 proposal is waiting for review.');
	cleanup();
	responder = async () => {
		throw new TypeError('fetch failed');
	};
	await renderRoute();
	await waitForTestId('review-offline-count');
	expect(screen.getByTestId('review-offline-count').textContent).toBe('1 proposal is waiting for review.');
	cleanup();
	responder = async () => jsonResponse([proposalRow(), proposalRow({ id: 43 })]);
	await renderRoute();
	await waitForTestId('review-count');
	expect(screen.getByTestId('review-count').textContent).toBe('2 proposals are waiting for review.');
});

test('P1 a quarantined row is visibly marked', async () => {
	responder = async () => jsonResponse([proposalRow({ screen_verdict: 'quarantine' })]);
	await renderRoute();
	await waitForTestId('review-list-row');
	expect(screen.getByTestId('review-row-quarantine')).toBeTruthy();
	expect(screen.queryByTestId('review-row-clean')).toBeNull();
});

test('P1 a note saved through Siri or Shortcuts is not called the work of the model', async () => {
	const digits = '00ff00ff00ff00ff';
	const owners = [
		['stewardmem-surface', 'agent', 'surface'],
		[`stewardmem-surface-${digits}`, 'agent', 'surface'],
		[`stewardmem-surface-text-${digits}`, 'agent', 'agent'],
		[`stewardmem-surface-${digits}0`, 'agent', 'agent'],
		['stewardmem-surface-00ff', 'agent', 'agent'],
		['stewardmem-surfaces', 'agent', 'agent'],
		['my-stewardmem-surface', 'agent', 'agent'],
		[null, 'agent', 'agent'],
		['stewardmem-surface', 'watch', 'watch']
	] as const;
	responder = async () =>
		jsonResponse(owners.map(([owner, derived_from], id) => proposalRow({ id, owner, derived_from })));
	await renderRoute();
	await waitFor(() => expect(screen.getAllByTestId('review-list-row')).toHaveLength(owners.length));
	expect(screen.getAllByTestId('review-row-derived-from').map((said) => said.textContent?.trim())).toEqual(
		owners.map(([, , said]) => m[`review.provenance.${said}`]())
	);
	expect(m['review.provenance.surface']()).toBe('Saved through Siri or Shortcuts: awaiting your decision.');
});

// ── P2 · the offline render shows METADATA and NO content ───────────────────

test('P2 the offline render shows the last-known METADATA and NO content', async () => {
	// A live read first: the cache is written from it.
	responder = async () => jsonResponse([proposalRow()]);
	await renderRoute();
	await waitForTestId('review-list-row');

	const raw = sessionStorage.getItem(QUEUE_CACHE_KEY);
	expect(raw, 'a live read must leave a cache behind').not.toBeNull();
	// THE LAW, on the bytes: the proposal text is NOT in the cache.
	expect(raw).not.toContain('lead-safe');
	const parsed = JSON.parse(raw!) as { cachedAt: number; rows: Array<Record<string, unknown>> };
	expect(parsed.rows).toHaveLength(1);
	expect('content' in (parsed.rows[0] ?? {})).toBe(false);
	expect('contentDigest' in (parsed.rows[0] ?? {})).toBe(false);

	// Now the kernel goes away.
	cleanup();
	responder = async () => {
		throw new Error('the port is dead');
	};
	state.wireStatus = 'unreachable';
	await renderRoute();
	await waitForTestId('review-offline');

	// The offline state is NAMED and states the age of what it shows.
	expect(screen.getByTestId('review-offline-age').textContent).not.toBe('');
	// The cached METADATA is shown …
	expect(screen.getByTestId('review-list-row').textContent).toContain('42');
	expect(screen.getByTestId('review-row-domain').textContent).toContain('global');
	// … and the content column reads as UNAVAILABLE, never as absent.
	expect(screen.getByTestId('review-row-content').textContent).toContain('Not available offline');
	// And no cached content is anywhere on the screen.
	expect(document.body.textContent).not.toContain('lead-safe');
	// And the offline state is NOT the empty state: "nothing is waiting" and
	// "we could not ask" are different facts and must never share a rendering.
	expect(screen.queryByTestId('review-empty')).toBeNull();
	expect(document.body.textContent).not.toContain('no proposals waiting');
});

test('P2 the cache type cannot hold the content and the reader drops it', async () => {
	// The TYPE is the guard: `content?: never` makes a row carrying the
	// proposal text unassignable to the cache's row type.
	const model = readFileSync(join(shellRoot, 'src/lib/queue/model.ts'), 'utf8');
	expect(model).toMatch(/interface QueueRowMetadata[\s\S]*?readonly content\?: never;/);

	// And the READER is the second layer: a cache entry that was tampered
	// with, or written by a build without the law, contributes its metadata
	// and nothing else.
	sessionStorage.setItem(
		QUEUE_CACHE_KEY,
		JSON.stringify({
			cachedAt: 1750000000,
			rows: [
				{
					id: 42,
					kind: 'capture',
					domain: 'global',
					novelty: 0.9,
					salience: 0.5,
					createdAt: 1750000000,
					screenVerdict: 'clean',
					content: 'the bench wiring is lead-safe and labelled',
					contentDigest: 'a'.repeat(64)
				}
			]
		})
	);
	responder = async () => {
		throw new Error('the port is dead');
	};
	state.wireStatus = 'unreachable';
	await renderRoute();
	await waitForTestId('review-offline');
	expect(document.body.textContent).not.toContain('lead-safe');
	expect(document.body.textContent).not.toContain('a'.repeat(64));
});

test('P2 the cache is sessionStorage and nothing else', async () => {
	const model = codeOf(readFileSync(join(shellRoot, 'src/lib/queue/model.ts'), 'utf8'));
	expect(model).toContain("export const QUEUE_CACHE_KEY = 'brain-queue-cache:'");
	expect(model).toContain('window.sessionStorage');
	expect(model).not.toContain('localStorage');
	expect(model).not.toContain('document.cookie');
	expect(model).not.toContain('indexedDB');
});

// ── P3 · the surface contains NO decision-posting path ──────────────────────

/** The route and EVERY module it imports, resolved from its own specifiers. */
function queueImportClosure(): string[] {
	const routeFile = join(shellRoot, 'src', 'routes', 'review', '+page.svelte');
	const seen = new Set<string>([routeFile]);
	const queue: string[] = [routeFile];
	while (queue.length > 0) {
		const file = queue.pop()!;
		const source = readFileSync(file, 'utf8');
		for (const m of source.matchAll(/from\s*'([^']+)'/g)) {
			const specifier = m[1]!;
			let candidates: string[];
			if (specifier.startsWith('#lib/')) {
				const rel = specifier.slice('#lib/'.length).replace(/\.js$/, '');
				candidates = [
					join(shellRoot, 'src', 'lib', `${rel}.ts`),
					join(shellRoot, 'src', 'lib', rel, 'index.ts')
				];
			} else if (specifier.startsWith('.')) {
				const base = join(dirname(file), specifier.replace(/\.js$/, ''));
				candidates = [`${base}.ts`, join(base, 'index.ts')];
			} else {
				continue;
			}
			for (const candidate of candidates) {
				if (existsSync(candidate) && !seen.has(candidate)) {
					seen.add(candidate);
					queue.push(candidate);
				}
			}
		}
	}
	return [...seen].sort();
}

test('P3 the surface carries EXACTLY ONE decision path — the digest-carrying approve — and no reject, no edit, no other write', () => {
	const files = queueImportClosure();

	// ANTI-VACUITY: the scan must have found the surface at all, and the
	// module that holds the read — plus the module that holds the ONE write.
	expect(files.length).toBeGreaterThan(1);
	expect(files).toContain(join(shellRoot, 'src', 'routes', 'review', '+page.svelte'));
	expect(files).toContain(join(shellRoot, 'src', 'lib', 'queue', 'client.ts'));
	expect(files).toContain(join(shellRoot, 'src', 'lib', 'api', 'approve.ts'));

	for (const file of files) {
		const source = codeOf(readFileSync(file, 'utf8'));
		const label = file.slice(shellRoot.length + 1);

		// THE AMENDMENT'S SCOPE, HELD: the approve is the ONE decision verb
		// this surface may name — as the typed path it rides and the symbol
		// that carries it. `reject` and `edit` did not ride along: no path,
		// no symbol, anywhere in the closure.
		expect(source, `${label} names the reject path`).not.toMatch(/\/reject\b/);
		expect(source, `${label} names the edit path`).not.toMatch(/\/edit\b/);
		expect(source, `${label} names a reject or edit verb`).not.toMatch(
			/\b(?:reject|edit)_proposal\b|\b(?:reject|edit)Proposal\b/
		);
		// The verbs the amendment did not grant, as raw client writes: the
		// surface's writes go through the typed approve transport only.
		expect(source, `${label} can write raw`).not.toMatch(/\bclient\.(?:PUT|PATCH|DELETE)\b/);
	}

	// The ONE raw POST in the closure is the approve's, and it REQUIRES the
	// digest: the generated contract types it required, the transport passes
	// the caller's digest through, and a digest-less call is not expressible.
	const approveModule = codeOf(
		readFileSync(join(shellRoot, 'src', 'lib', 'api', 'approve.ts'), 'utf8')
	);
	const posts = [...approveModule.matchAll(/client\.(GET|POST|PUT|PATCH|DELETE)\(\s*'([^']+)'/g)];
	expect(posts).toHaveLength(1);
	expect(posts[0]![1]).toBe('POST');
	expect(posts[0]![2]).toBe('/proposals/{id}/approve');
	expect(approveModule).toMatch(
		/params:\s*\{\s*path:\s*\{\s*id\s*\},\s*query:\s*\{\s*digest\s*\}/
	);

	// And the queue's own read module still makes exactly ONE typed-wire
	// call, and it is a READ of the queue.
	const queueModule = codeOf(readFileSync(join(shellRoot, 'src', 'lib', 'queue', 'client.ts'), 'utf8'));
	const calls = [...queueModule.matchAll(/client\.(GET|POST|PUT|PATCH|DELETE)\(\s*'([^']+)'/g)];
	expect(calls).toHaveLength(1);
	expect(calls[0]![1]).toBe('GET');
	expect(calls[0]![2]).toBe('/proposals');
});

// ── P4 · a refused queue renders a REFUSAL ──────────────────────────────────

test('P4 a refused queue renders a REFUSAL, not an empty queue', async () => {
	responder = async () => jsonResponse({ error: 'forbidden' }, 403);
	await renderRoute();
	await waitForTestId('review-refused');

	expect(screen.getByTestId('review-refused-reason').textContent).toContain('403');
	// The refusal is not the empty state, and it does not read like one.
	expect(screen.queryByTestId('review-empty')).toBeNull();
	expect(screen.queryByTestId('review-list')).toBeNull();
	expect(document.body.textContent).not.toContain('no proposals waiting');
});

test('P4 an unauthorized queue is named as such', async () => {
	responder = async () => jsonResponse({ error: 'unauthorized' }, 401);
	await renderRoute();
	await waitForTestId('review-refused');
	expect(screen.getByTestId('review-refused-reason').textContent).toContain('401');
	expect(screen.queryByTestId('review-empty')).toBeNull();
});

test('P4 an empty queue is the kernel saying so, not a refusal', async () => {
	responder = async () => jsonResponse([]);
	await renderRoute();
	await waitForTestId('review-empty');
	expect(screen.queryByTestId('review-refused')).toBeNull();
	expect(screen.queryByTestId('review-offline')).toBeNull();
});

// ── P5 · the four artifacts carry the route ─────────────────────────────────

/** One census row's source block, as the table holds it. */
function parityRowBlock(source: string, route: string): string {
	const start = source.indexOf(`route: '${route}',`);
	expect(start, `the census table has no row for ${route}`).toBeGreaterThan(-1);
	const open = source.lastIndexOf('{', start);
	// A row closes at its own `\n\t}` (with a comma, or the table's last
	// row without one). Reading to the end of the file instead let any later
	// text in the test file count as this row's claims.
	const close = source.indexOf('\n\t}', start);
	return source.slice(open, close === -1 ? undefined : close);
}

test('P5 the census, the census row, the sweep arm and the catalogs carry the route', () => {
	// The census — and its floor, which is a floor on the walk, not on the list.
	expect([...CENSUS_ROUTES]).toContain('/review');
	expect(ROUTE_FLOOR).toBe(CENSUS_ROUTES.length);

	// The census row — and its SHAPE, not just its presence. The amendment
	// is IN the row: the surface NAMES its kernel wire paths (the Read the
	// queue rides, the ONE Write the amendment granted), and the parity
	// cells retired with the Dioxus workspace (2026-11-13) cannot come back.
	const parity = readFileSync(join(shellRoot, 'tests', 'route-parity.test.ts'), 'utf8');
	const row = parityRowBlock(parity, '/review');
	expect(row).toContain("'/proposals': 'Read'");
	expect(row).toContain("'/proposals/{id}/approve': 'Write'");
	expect(row).toContain("mutates: {");
	expect(row).toContain("path: '/proposals/{id}/approve'");
	// The authz CLAIMS name the amendment's exact scope — the approve only.
	// (The `because` prose MAY name reject/edit: the row states what it
	// excludes. The claims must not grant them.)
	const authzBlock = row.slice(row.indexOf('authz:'));
	expect(authzBlock.toLowerCase()).not.toContain('reject');
	expect(authzBlock).not.toContain("'/proposals/{id}/reject'");
	expect(authzBlock).not.toContain("'/proposals/{id}/edit'");
	// The retired counterpart cell cannot return: there is no other side
	// left to claim against.
	expect(row, 'the retired dioxus cell must not return to the census row').not.toContain(
		'dioxus:'
	);

	// The sweep arm.
	const sweep = readFileSync(join(shellRoot, 'tests', 'route-a11y.test.ts'), 'utf8');
	expect(sweep).toContain("'/review': {");
	expect(sweep).toContain("value: 'review-list-row'");

	// The five catalogs.
	for (const locale of ['en', 'de', 'fr', 'es', 'nl']) {
		const catalog = JSON.parse(
			readFileSync(join(shellRoot, 'src', 'lib', 'i18n', `${locale}.json`), 'utf8')
		) as Record<string, string>;
		expect(Object.keys(catalog), `${locale} carries no review queue key`).toContain('review.title');
		expect(Object.keys(catalog), `${locale} carries no review nav key`).toContain('nav.review');
	}
});

// ── P6 · the decision rows name their wire and claim only what they serve ────

test('P6 the census rows for /decisions and /decisions/[id] name their wire, never the queue', () => {
	const parity = readFileSync(join(shellRoot, 'tests', 'route-parity.test.ts'), 'utf8');

	for (const route of ['/decisions', '/decisions/[id]']) {
		const block = parityRowBlock(parity, route);

		// The row NAMES the surface it actually serves …
		expect(block, `${route}'s row does not name its own wire path`).toContain(
			'/workflow/decision-runs'
		);
		// … and does NOT claim the proposal queue. This is the claim that was
		// FALSE (the III-6 false rename — a false counterpart reads as
		// coverage), and the row is the record of the correction.
		expect(block.toLowerCase(), `${route}'s row still claims the proposal queue`).not.toContain(
			'review queue'
		);
		// … and the retired counterpart cell cannot return: the correction is
		// carried by the row naming its OWN wire, not by pointing at the
		// retired side.
		expect(block, `${route}'s row resurrects the retired dioxus cell`).not.toContain('dioxus:');

		// And the route's OWN wire call is the decision-run listing, not the
		// proposal queue. The row and the code must agree.
		const page = readFileSync(
			join(shellRoot, 'src', 'routes', route.replace(/^\//, ''), '+page.svelte'),
			'utf8'
		);
		expect(page, `${route} does not read the decision-run listing`).toContain(
			"client.GET('/workflow/decision-runs"
		);
		expect(page, `${route} reads the proposal queue`).not.toContain('/proposals');
	}
});

// ── P7 · the affordance: authorized-only, digest-carrying, receipt shown ───

test('P7 the affordance renders on a live listing and the call carries the DISPLAYED digest', async () => {
	responder = async () => jsonResponse([proposalRow()]);
	await renderRoute();
	await waitForTestId('review-row-approve');

	// THE CALL IS THE DISPLAYED BYTES: the digest the row rendered beside the
	// content is the digest the approve carries — the same value, captured on
	// the wire. The displayed-digest law is a WIRE fact here, not a claim.
	const digestTestid = screen.getByTestId('review-row-digest');
	expect(digestTestid.textContent).toContain('a'.repeat(64));
	const posted = fetchMock.mock.calls
		.map(([input]) => (input instanceof Request ? input : String(input)))
		.map((input) => String(input))
		.filter((url) => url.includes('/proposals/42/approve'));
	expect(posted).toHaveLength(0);

	// The affordance is a BUTTON the authorized caller can act on.
	const button = screen.getByTestId('review-row-approve') as HTMLButtonElement;
	expect(button.disabled).toBe(false);
	button.click();

	// The wire call: POST /proposals/42/approve?digest=<the displayed digest>.
	await waitFor(() => {
		const calls = fetchMock.mock.calls.filter(
			([input]) => String(input instanceof Request ? input.url : input).includes('/approve')
		);
		expect(calls.length).toBeGreaterThan(0);
	});
	const [url, init] = fetchMock.mock.calls.find(([input]) =>
		String(input instanceof Request ? input.url : input).includes('/approve')
	)!;
	expect(url instanceof Request ? url.method : init?.method).toBe('POST');
	const called = new URL(url instanceof Request ? url.url : String(url));
	expect(called.pathname).toBe('/proposals/42/approve');
	expect(called.searchParams.get('digest')).toBe('a'.repeat(64));
});

test('P7 the approve outcome is RENDERED — the receipt, not a silent success', async () => {
	const posts: string[] = [];
	responder = async (url: string, _init: RequestInit | undefined, method: string) => {
		const u = new URL(url);
		if (method === 'POST') {
			posts.push(u.searchParams.get('digest') ?? '');
			return jsonResponse({ proposal_id: 42, chunk_id: 7, status: 'approved' });
		}
		return jsonResponse([proposalRow()]);
	};
	await renderRoute();
	await waitForTestId('review-row-approve');
	(screen.getByTestId('review-row-approve') as HTMLButtonElement).click();

	// The receipt: the outcome is NAMED on the surface (the humanGated law —
	// a decision the surface carries is a decision the surface shows). The
	// wait is for the DECISION, not the busy line — the affordance moves
	// through both before the kernel answers.
	await waitFor(
		() => {
			expect(screen.getByTestId('review-approve-outcome').textContent).toContain('Approved into memory.');
		},
		{ timeout: 3000 }
	);

	// And the digest the call carried is the one the row displayed.
	expect(posts[0]).toBe('a'.repeat(64));
});

test('P7 an approval onto a record that is not active says so, and says it after the row has left', async () => {
	let waiting = [proposalRow(), proposalRow({ id: 43 })];
	let answer: Record<string, unknown> = { proposal_id: 42, chunk_id: 7, status: 'approved', current: false };
	responder = async (_url: string, _init: RequestInit | undefined, method: string) => {
		if (method !== 'POST') return jsonResponse(waiting);
		waiting = waiting.slice(1);
		return jsonResponse(answer);
	};
	const said = () => screen.queryByTestId('review-approve-outcome')?.textContent?.trim();
	const inactive = 'Approved. The record with this text is not active, so search does not show it.';
	await renderRoute();
	((await screen.findAllByTestId('review-row-approve'))[0] as HTMLButtonElement).click();
	await waitFor(() => expect(screen.getAllByTestId('review-row-approve')).toHaveLength(1), { timeout: 3000 });
	expect(said()).toBe(inactive);

	(screen.getByTestId('review-row-approve') as HTMLButtonElement).click();
	await waitForTestId('review-empty');
	expect(said()).toBe(inactive);

	cleanup();
	waiting = [proposalRow()];
	answer = { ...answer, current: true };
	responder = async (_url: string, _init: RequestInit | undefined, method: string) =>
		jsonResponse(method === 'POST' ? answer : waiting);
	await renderRoute();
	await waitForTestId('review-row-approve');
	(screen.getByTestId('review-row-approve') as HTMLButtonElement).click();
	await waitFor(() => expect(said()).toBe('Approved into memory.'), { timeout: 3000 });
});

test('P7 the first of two approvals is not called approved into memory', async () => {
	const second = 'Your approval counts. Someone else has to approve this too.';
	let listed = (): Response => jsonResponse([proposalRow(), proposalRow({ id: 43 })]);
	responder = async (_url: string, _init: RequestInit | undefined, method: string) =>
		method === 'POST' ? jsonResponse({ id: 42, status: 'pending_second' }) : listed();

	await renderRoute();
	await waitFor(() => expect(rowTitles()).toEqual(titled(42, 43)));
	approveButton(0).click();
	await waitFor(() => expect(outcome()).toBe(second), { timeout: 3000 });
	expect(rowTitles(), 'the proposal still waits').toEqual(titled(42, 43));
	expect(approveButton(0).disabled).toBe(true);
	expect(approveButton(1).disabled).toBe(false);

	listed = () => jsonResponse([proposalRow({ id: 43 })]);
	window.dispatchEvent(new Event('focus'));
	await waitFor(() => expect(rowTitles()).toEqual(titled(43)));
	expect(outcome(), 'nobody has to approve a row that left').toBeUndefined();

	cleanup();
	listed = () => jsonResponse([proposalRow(), proposalRow({ id: 43 })]);
	await renderRoute();
	await waitFor(() => expect(rowTitles()).toEqual(titled(42, 43)));
	listed = () => jsonResponse({ error: 'forbidden' }, 403);
	approveButton(0).click();
	await waitForTestId('review-refused');
	expect(outcome(), 'the list was not read, the approval still counts').toBe(second);
});

test('P7 an approval refused for want of the search model says so in words', async () => {
	responder = async (_url: string, _init: RequestInit | undefined, method: string) =>
		method === 'POST'
			? jsonResponse({ error: { code: 'model_not_ready', message: 'raw' } }, 503)
			: jsonResponse([proposalRow()]);
	await renderRoute();
	await waitForTestId('review-row-approve');
	(screen.getByTestId('review-row-approve') as HTMLButtonElement).click();
	const said = () => screen.getByTestId('review-approve-outcome').textContent;
	await waitFor(() => expect(said()).toContain('the search model is not ready'), { timeout: 3000 });
	expect(said()).not.toMatch(/503|raw/);
});

test('P7 a drift answer (409) is NAMED as reload-and-re-decide, never a success', async () => {
	responder = async (_url: string, _init: RequestInit | undefined, method: string) => {
		if (method === 'POST') {
			return new Response(null, { status: 409 });
		}
		return jsonResponse([proposalRow()]);
	};
	await renderRoute();
	await waitForTestId('review-row-approve');
	(screen.getByTestId('review-row-approve') as HTMLButtonElement).click();
	await waitFor(
		() => {
			expect(screen.getByTestId('review-approve-outcome').textContent).toContain('changed');
		},
		{ timeout: 3000 }
	);
	expect(screen.getByTestId('review-approve-outcome').textContent).not.toContain('Approved');
});

test('P7 a refused queue renders NO affordance — a 403 listing cannot grow a button', async () => {
	responder = async () => jsonResponse({ error: 'forbidden' }, 403);
	await renderRoute();
	await waitForTestId('review-refused');
	expect(screen.queryByTestId('review-row-approve')).toBeNull();
	expect(screen.queryByTestId('review-approve-outcome')).toBeNull();
});

test('P7 the offline render shows NO affordance — metadata only, no displayed digest', async () => {
	// A live read first: the cache is written from it.
	responder = async () => jsonResponse([proposalRow()]);
	await renderRoute();
	await waitForTestId('review-row-approve');
	cleanup();
	// The kernel goes away: the offline render holds METADATA and no digest.
	responder = async () => {
		throw new Error('the port is dead');
	};
	state.wireStatus = 'unreachable';
	await renderRoute();
	await waitForTestId('review-offline');
	expect(screen.queryByTestId('review-row-approve')).toBeNull();
	expect(screen.queryByTestId('review-approve-outcome')).toBeNull();
});

// ── P8 · the list follows a decision made elsewhere ─────────────────────────

const rowTitles = () => screen.queryAllByTestId('review-row-title').map((row) => row.textContent?.trim());
const titled = (...ids: number[]) => ids.map((id) => m['review.row.title']({ id: String(id) }));
const outcome = () => screen.queryByTestId('review-approve-outcome')?.textContent?.trim();
const approveButton = (at: number) => screen.getAllByTestId('review-row-approve')[at] as HTMLButtonElement;
const reads = () =>
	fetchMock.mock.calls.filter(([input, init]) => {
		const method = init?.method ?? (input instanceof Request ? input.method : 'GET');
		return method === 'GET' && String(input instanceof Request ? input.url : input).includes('/proposals?');
	}).length;

test('P8 the list follows a focus, a synced copy and an ended job stream, without a flash', async () => {
	Object.assign(window, { __TAURI_INTERNALS__: {} });
	const { jobs } = await import('../src/lib/shell/jobs.svelte.js');
	let waiting = [44, 43, 42].map((id) => proposalRow({ id }));
	responder = async () => jsonResponse(waiting);
	await renderRoute();
	await waitFor(() => expect(rowTitles()).toEqual(titled(44, 43, 42)));
	const last = screen.getAllByTestId('review-list-row')[2];
	const flashes: string[] = [];
	const watcher = new MutationObserver(() => {
		if (screen.queryByTestId('review-loading') !== null) flashes.push('loading');
	});
	watcher.observe(document.body, { childList: true, subtree: true });

	waiting = waiting.slice(1);
	window.dispatchEvent(new Event('focus'));
	await waitFor(() => expect(rowTitles()).toEqual(titled(43, 42)));

	waiting = waiting.slice(1);
	await waitFor(() => expect(heard.has('mirror://synced')).toBe(true));
	heard.get('mirror://synced')!();
	await waitFor(() => expect(rowTitles()).toEqual(titled(42)));

	waiting = [proposalRow({ id: 45 }), ...waiting];
	jobs.ended = 'job_stream_closed';
	await waitFor(() => expect(rowTitles()).toEqual(titled(45, 42)));

	expect(screen.getAllByTestId('review-list-row')[1], 'the row that stays is the same row').toBe(last);
	watcher.disconnect();
	expect(flashes).toEqual([]);
	jobs.ended = null;
	cleanup();
	await waitFor(() => expect(heard.has('mirror://synced'), 'a page that is gone does not listen').toBe(false));
});

test('P8 a kernel that is away for a moment does not take the list, a refusal does', async () => {
	responder = async () => jsonResponse([proposalRow()]);
	await renderRoute();
	await waitForTestId('review-list-row');
	const before = reads();
	responder = async () => {
		throw new Error('the port is dead');
	};
	window.dispatchEvent(new Event('focus'));
	await waitFor(() => expect(reads()).toBe(before + 1));
	await new Promise((resolve) => setTimeout(resolve, 50));
	expect(rowTitles()).toEqual(titled(42));
	expect(screen.queryByTestId('review-offline')).toBeNull();

	responder = async () => jsonResponse({ error: 'forbidden' }, 403);
	window.dispatchEvent(new Event('focus'));
	await waitForTestId('review-refused');
	expect(rowTitles()).toEqual([]);
});

test('P8 nothing is read again while an approval is under way, and one read follows it', async () => {
	let waiting = [proposalRow(), proposalRow({ id: 43 })];
	let answerRead = (): void => {};
	let answerApproval = (): void => {};
	responder = async () => jsonResponse(waiting);
	await renderRoute();
	await waitFor(() => expect(rowTitles()).toEqual(titled(42, 43)));

	responder = async (_url: string, _init: RequestInit | undefined, method: string) => {
		if (method === 'POST') {
			await new Promise<void>((resolve) => (answerApproval = resolve));
			waiting = [proposalRow({ id: 43 })];
			return jsonResponse({ proposal_id: 42, chunk_id: 7, status: 'approved', current: false });
		}
		const now = waiting;
		await new Promise<void>((resolve) => (answerRead = resolve));
		return jsonResponse(now);
	};
	const start = reads();
	window.dispatchEvent(new Event('focus'));
	await waitFor(() => expect(reads()).toBe(start + 1));
	const lateRead = answerRead;
	waiting = [];
	approveButton(0).click();
	await waitFor(() => expect(outcome()).toBe(m['review.approve.busy']()));
	lateRead();
	window.dispatchEvent(new Event('focus'));
	await new Promise((resolve) => setTimeout(resolve, 50));
	expect(reads(), 'the focus waits for the approval').toBe(start + 1);
	expect(rowTitles(), 'a read from before the approval changes nothing').toEqual(titled(42, 43));
	expect(outcome()).toBe(m['review.approve.busy']());

	const { queueMark } = await import('../src/lib/shell/queue-news.svelte.js');
	const mark = queueMark();
	answerApproval();
	await waitFor(() => expect(reads()).toBe(start + 2));
	expect(queueMark(), 'the frame is told that the queue moved').toBe(mark + 1);
	answerRead();
	await waitFor(() => expect(rowTitles()).toEqual(titled(43)));
	expect(outcome()).toBe(m['review.approve.inactive']());

	window.dispatchEvent(new Event('focus'));
	await waitFor(() => expect(reads()).toBe(start + 3));
	answerRead();
	await new Promise((resolve) => setTimeout(resolve, 50));
	expect(outcome(), 'the message outlives a later read').toBe(m['review.approve.inactive']());
});

test('P8 a row that was just decided elsewhere says so and leaves', async () => {
	const elsewhere = 'This proposal was already decided elsewhere. Nothing changed.';
	const decided = [
		jsonResponse({ error: { code: 'not_found', message: 'no pending proposal with id 42' } }, 404),
		jsonResponse({ error: { code: 'conflict', message: 'proposal 42 was already decided' } }, 409)
	];
	for (const answer of decided) {
		let waiting = [proposalRow(), proposalRow({ id: 43 })];
		responder = async (_url: string, _init: RequestInit | undefined, method: string) => {
			if (method !== 'POST') return jsonResponse(waiting);
			waiting = waiting.slice(1);
			return answer;
		};
		await renderRoute();
		await waitFor(() => expect(rowTitles()).toEqual(titled(42, 43)));
		approveButton(0).click();
		await waitFor(() => expect(rowTitles()).toEqual(titled(43)), { timeout: 3000 });
		expect(outcome()).toBe(elsewhere);
		expect(document.body.textContent).not.toMatch(/404|409|no pending/);
		cleanup();
	}
});

test('P8 a changed row is shown anew, and nobody is said to have decided it without knowing', async () => {
	let queue = (): Response => jsonResponse([proposalRow()]);
	responder = async (_url: string, _init: RequestInit | undefined, method: string) =>
		method === 'POST' ? new Response(null, { status: 409 }) : queue();
	await renderRoute();
	await waitForTestId('review-row-approve');
	queue = () => jsonResponse([proposalRow({ content: 'the new words', content_digest: 'b'.repeat(64) })]);
	approveButton(0).click();
	await waitFor(() => expect(screen.getByTestId('review-row-content').textContent).toBe('the new words'));
	expect(screen.getByTestId('review-row-digest').textContent).toContain('b'.repeat(64));
	expect(outcome()).toBe('This row changed since it was shown. Read it again and decide.');

	queue = () => jsonResponse({ error: 'forbidden' }, 403);
	approveButton(0).click();
	await waitForTestId('review-refused');
	expect(outcome(), 'the list was not read, so nothing is known').toBeUndefined();
});

async function refusedApproval(
	status: number,
	code: string,
	after: (rows: Record<string, unknown>[]) => Response = (rows) => jsonResponse(rows)
): Promise<{ sent: () => number }> {
	const rows = [proposalRow(), proposalRow({ id: 43 })];
	let sent = 0;
	responder = async (_url: string, _init: RequestInit | undefined, method: string) => {
		if (method !== 'POST') return sent === 0 ? jsonResponse(rows) : after(rows);
		sent += 1;
		return jsonResponse({ error: { code, message: 'raw words of the kernel' } }, status);
	};
	await renderRoute();
	await waitFor(() => expect(rowTitles()).toEqual(titled(42, 43)));
	const before = reads();
	approveButton(0).click();
	await waitFor(() => expect(reads()).toBe(before + 1));
	await new Promise((resolve) => setTimeout(resolve, 20));
	expect(document.body.textContent).not.toContain('raw words');
	return { sent: () => sent };
}

test('P8 a refusal that leaves the row waiting is not called a decision or a change', async () => {
	for (const [status, code] of [
		[404, 'not_found'],
		[409, 'conflict'],
		[409, 'kcs_state_invalid'],
		[409, 'registry_transition_illegal'],
		[409, 'registry_row_changed'],
		[409, 'public_slug_taken'],
		[409, 'coding_change_set_workspace_gone'],
		[409, 'constructor'],
		[400, 'kcs_translate_invalid']
	] as const) {
		await refusedApproval(status, code);
		expect(rowTitles(), code).toEqual(titled(42, 43));
		expect(outcome(), code).toBe(`The kernel refused the approval (HTTP ${status} ${code}).`);
		cleanup();
	}
});

test('P8 a refusal with a plain reason gives that reason', async () => {
	const reasons = {
		kcs_article_quarantined: 'Not approved: the content check holds this text back.',
		kcs_translation_quarantined: 'Not approved: the content check holds this text back.',
		kcs_article_superseded: 'Not approved: a newer version has replaced this article.',
		kcs_article_expired: 'Not approved: this article has expired.',
		quorum_same_principal: 'Your approval counts. Someone else has to approve this too.'
	};
	for (const [code, reason] of Object.entries(reasons)) {
		await refusedApproval(409, code);
		expect(rowTitles(), code).toEqual(titled(42, 43));
		expect(outcome(), code).toBe(reason);
		cleanup();
	}
});

test('P8 only the read that follows says that a row changed or has left', async () => {
	const changed = 'This row changed since it was shown. Read it again and decide.';
	const elsewhere = 'This proposal was already decided elsewhere. Nothing changed.';
	const renewed = { content: 'the new words', content_digest: 'b'.repeat(64) };

	await refusedApproval(409, 'conflict', ([, other]) => jsonResponse([proposalRow(renewed), other]));
	expect(screen.getAllByTestId('review-row-content')[0]?.textContent).toBe('the new words');
	expect(outcome()).toBe(changed);
	cleanup();

	for (const [status, code] of [
		[404, 'not_found'],
		[409, 'conflict'],
		[409, 'proposal_not_pending']
	] as const) {
		await refusedApproval(status, code, (rows) => jsonResponse(rows.slice(1)));
		expect(rowTitles(), code).toEqual(titled(43));
		expect(outcome(), code).toBe(elsewhere);
		cleanup();

		await refusedApproval(status, code, () => jsonResponse({ error: 'forbidden' }, 403));
		await waitForTestId('review-refused');
		expect(outcome(), 'the list was not read, so only the refusal is known').toBe(
			`The kernel refused the approval (HTTP ${status} ${code}).`
		);
		cleanup();
	}

	await refusedApproval(400, 'proposal_expired', (rows) => jsonResponse(rows.slice(1)));
	expect(rowTitles()).toEqual(titled(43));
	expect(outcome(), 'the row does not leave without a word').toBe(
		'The kernel refused the approval (HTTP 400 proposal_expired).'
	);
});

test('P8 a text that changed elsewhere is never approved unread', async () => {
	let waiting = [proposalRow(), proposalRow({ id: 43 })];
	const sent: string[] = [];
	responder = async (url: string, _init: RequestInit | undefined, method: string) => {
		if (method !== 'POST') return jsonResponse(waiting);
		const digest = new URL(url).searchParams.get('digest') ?? '';
		sent.push(digest);
		return digest === 'a'.repeat(64)
			? new Response(null, { status: 409 })
			: jsonResponse({ proposal_id: 42, chunk_id: 7, status: 'approved' });
	};
	await renderRoute();
	await waitFor(() => expect(rowTitles()).toEqual(titled(42, 43)));
	const texts = () => screen.getAllByTestId('review-row-content').map((said) => said.textContent);
	const read = texts()[0];

	waiting = [proposalRow({ content: 'words nobody has read', content_digest: 'b'.repeat(64) })];
	window.dispatchEvent(new Event('focus'));
	await waitFor(() => expect(rowTitles(), 'the list itself did follow').toEqual(titled(42)));
	expect(texts(), 'the text under the reader stays').toEqual([read]);

	approveButton(0).dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 1 }));
	await waitFor(() => expect(texts()).toEqual(['words nobody has read']));
	expect(sent, 'the call carried what was read').toEqual(['a'.repeat(64)]);
	expect(outcome()).toBe(m['review.approve.drift']());

	approveButton(0).dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 2 }));
	await new Promise((resolve) => setTimeout(resolve, 50));
	expect(sent, 'the second half of a double click decides nothing').toHaveLength(1);

	approveButton(0).dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 1 }));
	await waitFor(() => expect(sent).toEqual(['a'.repeat(64), 'b'.repeat(64)]));
});

test('P8 the row being read stays where it is when rows above it come and go', async () => {
	let waiting = [44, 43, 42].map((id) => proposalRow({ id }));
	responder = async () => jsonResponse(waiting);
	const column = document.createElement('main');
	column.dataset['slot'] = 'scroll-column';
	document.body.append(column);
	const module = await import('../src/routes/review/+page.svelte');
	const rects = vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function (this: Element) {
		const at = [...column.querySelectorAll('[data-testid="review-list-row"]')].indexOf(this);
		return at < 0 ? new DOMRect(0, 0, 100, 500) : new DOMRect(0, 200 + at * 300 - column.scrollTop, 100, 280);
	});
	render(module.default, { target: column });
	await waitFor(() => expect(rowTitles()).toEqual(titled(44, 43, 42)));

	column.scrollTop = 550;
	waiting = waiting.slice(1);
	window.dispatchEvent(new Event('focus'));
	await waitFor(() => expect(rowTitles()).toEqual(titled(43, 42)));
	await waitFor(() => expect(column.scrollTop, 'one row less above').toBe(250));

	waiting = [46, 45, 43, 42].map((id) => proposalRow({ id }));
	window.dispatchEvent(new Event('focus'));
	await waitFor(() => expect(rowTitles()).toEqual(titled(46, 45, 43, 42)));
	await waitFor(() => expect(column.scrollTop, 'two rows more above').toBe(850));

	column.scrollTop = 0;
	waiting = [47, 46, 45, 43, 42].map((id) => proposalRow({ id }));
	window.dispatchEvent(new Event('focus'));
	await waitFor(() => expect(rowTitles()).toEqual(titled(47, 46, 45, 43, 42)));
	expect(column.scrollTop, 'the top shows what is new').toBe(0);
	rects.mockRestore();
	column.remove();
});
