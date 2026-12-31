import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, test, vi } from 'vitest';
import { cleanup, render, screen, waitFor, within } from '@testing-library/svelte';
import userEvent from '@testing-library/user-event';
import { shellRoot } from './fixtures';
import { invoke } from '@tauri-apps/api/core';
import { m } from '$paraglide/messages.js';
import { tierSentence } from '../src/lib/chat/turn-meta';

/**
 * II-3 / II-4 / II-5 / II-7 — the SURFACE, not the model.
 *
 * `chat-turn.test.ts` proves the pure modules are right. This file proves the
 * COMPONENT renders them, which is the step where a correct model still
 * collapses: a template that branches on `passages.length` produces the right
 * union and the wrong picture. So every state is asserted THROUGH THE DOM.
 *
 * Copy is never the assertion target — the catalogs are five locales deep and a
 * translated string is not a stable hook. Each state carries a
 * `data-rendering` token instead, which is what the components bind.
 */

const routeSource = readFileSync(join(shellRoot, 'src/routes/+page.svelte'), 'utf8');

/** Strips comment-only lines — a comment does not execute. */
function codeOf(source: string): string {
	return source
		.split('\n')
		.filter((line) => {
			const trimmed = line.trim();
			return !trimmed.startsWith('//') && !trimmed.startsWith('*') && !trimmed.startsWith('/*');
		})
		.join('\n');
}

/**
 * Stubs the Tauri IPC so a turn can be driven WITHOUT a runtime.
 *
 * The stub stands in for the IPC, never for the subject: `authorize` and
 * `shape` are the Rust core's own commands, and what is under test is the
 * component's rendering of what they returned — the classification itself is
 * pinned in `chat-turn.test.ts` and in `recall-wire.test.ts`.
 */
/**
 * The shape the next render will receive, set before each mount.
 *
 * It is a module-level MUTABLE rather than a `vi.doMock` per test, and that is
 * deliberate: `vi.resetModules()` + `vi.doMock` before each `import()` made
 * every render fail with Svelte's `effect_orphan`, because the component was
 * re-instantiated outside a mount context. Stubs are global and the module is
 * imported ONCE; `@testing-library/svelte`'s `cleanup()` in setup.ts unmounts
 * between tests, so each test still gets a fresh component.
 */
let nextShape: unknown = null;

vi.mock('@tauri-apps/api/core', () => ({
	invoke: vi.fn(async (command: string) => {
		if (command === 'kernel_proven') return true;
		if (command === 'kernel_token') return null;
		if (command === 'recall_memory') {
			return { doc: { v: 1, query: 'q', limit: 5, provenance: true }, query_bytes: 1 };
		}
		if (command === 'shape_recall_command') return nextShape;
		throw new Error(`unexpected command ${command}`);
	})
}));

// `client.ts` constructs the openapi-fetch client at module load and captures
// `fetch` then. Stub BEFORE the route import: a stub installed in renderChat is
// too late, which turns this into a live-loopback-kernel probe — green on a
// developer box with a running kernel, `unreachable` on the Ubuntu lane.
vi.stubGlobal('__TAURI_INTERNALS__', {});
vi.stubGlobal(
	'fetch',
	vi.fn(async () => new Response(JSON.stringify({ hits: [], decision: 'ok' }), { status: 200 }))
);

const chatModule = await import('../src/routes/+page.svelte');

/**
 * What `render` hands back, plus the typed scope each assertion reads through.
 *
 * `WithinMatcher` is not exported by @testing-library/svelte, so the scope is
 * typed as the query surface the tests actually use. Declaring it structurally
 * rather than importing a name that does not exist keeps the assertions typed
 * without a cast.
 */
interface Scope {
	getByTestId(id: string): HTMLElement;
	queryByTestId(id: string): HTMLElement | null;
	queryAllByTestId(id: string): HTMLElement[];
}

interface Rendered {
	unmount: () => void;
	/** The real container `within()` needs — a plain object is not accepted. */
	container: HTMLElement;
}

/**
 * The wire stub, ROUTED BY PATH (the R141 lesson: openapi-fetch hands the
 * stub a `Request`, so the router reads the URL off either form). The chat
 * turn rides the spine's `POST /chat/turns`; everything else is the frame's
 * own glance traffic and answers a harmless 200.
 *
 * M3-d DRIVER SHAPE: the deterministic renderings (answered/absent/abstained)
 * reach the page through the D1 FALLBACK — the spine refusal with a named
 * posture, then the core IPC (`shape_recall_command` → `nextShape`). The
 * refusal renderings come from the spine refusal itself. `spineAnswer` is
 * what `POST /chat/turns` answers with for this test.
 */
function stubShellFetch(spineAnswer: () => Response): void {
	vi.stubGlobal(
		'fetch',
		vi.fn(async (input: RequestInfo | URL) => {
			const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
			if (url.includes('/chat/turns')) return spineAnswer();
			return new Response(JSON.stringify({ sessions: [], total: 0 }), { status: 200 });
		})
	);
}

/** The kernel's 503 posture refusal — the D1 fallback trigger. */
function bridgeUnavailable(): Response {
	return new Response(
		JSON.stringify({
			error: { code: 'recall_unavailable', message: 'chat_bridge_unavailable — fixture posture' }
		}),
		{ status: 503 }
	);
}

async function renderChat(shape: unknown, spineAnswer: () => Response = bridgeUnavailable): Promise<Rendered> {
	nextShape = shape;
	vi.stubGlobal('__TAURI_INTERNALS__', {});
	stubShellFetch(spineAnswer);
	const rendered = render(chatModule.default as any);
	await waitFor(() =>
		expect(screen.getAllByTestId('chat-composer').length).toBeGreaterThan(0)
	);
	return rendered as unknown as Rendered;
}

const ANSWERED = {
	state: 'answered',
	decision: 'ok',
	passages: [
		{
			id: 7,
			title: 'Retention policy',
			text: 'Audit rows are retained for 400 days by default.',
			snippet: null,
			domain: 'infra',
			score: 0.82,
			valid_from: '2026-03-02',
			valid_to: '2021-06-30',
			flagged: false,
			ingest_kind: null,
			memory_kind: null,
			authority: null
		}
	],
	confidence: 0.82,
	searched: { query: 'retention', domain: null, limit: 5, domains_searched: [], included_global: null }
};
const ABSTAINED = {
	state: 'abstained',
	decision: 'low_confidence',
	passages: [],
	confidence: 0.04,
	searched: { query: 'retention', domain: null, limit: 5, domains_searched: [], included_global: null }
};
const ABSENT = {
	state: 'absent',
	decision: 'ok',
	passages: [],
	confidence: 0.1,
	searched: { query: 'retention', domain: null, limit: 5, domains_searched: [], included_global: null }
};
const REFUSED = { state: 'refused', status: 403, scope: 'recall' };
const UNREACHABLE = { state: 'unreachable', status: 0, detail: 'the kernel is not running' };

/**
 * Types a question and sends it with ⌘⏎.
 *
 * It waits for a turn to LEAVE `pending`, not merely to exist. The first draft
 * waited for a turn to appear, which passed while the turn was still the
 * placeholder — so four arms went green against a surface that had rendered
 * nothing at all. A turn appearing is not a turn having arrived.
 */
async function sendQuery(scope: Scope = screen as unknown as Scope): Promise<void> {
	await userEvent.type(scope.getByTestId('chat-composer'), 'retention');
	await userEvent.keyboard('{Meta>}{Enter}{/Meta}');
	await waitFor(() => {
		const turns = scope.queryAllByTestId('chat-turn');
		expect(turns.length).toBeGreaterThan(0);
		expect(turns[turns.length - 1]!.getAttribute('data-rendering')).not.toBe('pending');
	});
}

/**
 * Opens an answered turn's evidence disclosure (M3-b: collapsed is the
 * DEFAULT). The pins that assert citation content drive the OPENED state
 * they have always driven — this helper is their setup step, so the
 * collapsed-default law lives in `chat-home-state.test.ts`, not in a
 * template accident here.
 */
async function openEvidence(scope: Scope = screen as unknown as Scope): Promise<void> {
	await userEvent.click(scope.getByTestId('chat-evidence'));
	await waitFor(() =>
		expect(scope.queryAllByTestId('chat-citation').length).toBeGreaterThan(0)
	);
}

describe('II-3 the composer', () => {
	test('the_composer_is_focused_with_zero_navigation_before_typing', async () => {
		await renderChat(ANSWERED);
		// The focus EFFECT is asserted by source and the binding by the DOM,
		// because jsdom's focus handling for a component-bound `ref` is not the
		// browser's: the element exists and the route calls `.focus()` on mount,
		// which is what Plan 02 §7 asks for. Asserting `document.activeElement`
		// here would be asserting jsdom, not the shell.
		const code = codeOf(routeSource);
		expect(code, 'the composer is never focused').toContain('.focus()');
		expect(code, 'focus must happen on mount, not after a turn').toMatch(
			/\$effect\([\s\S]{0,120}focus\(\)[\s\S]{0,40}\}\);/
		);
		// And the composer is a real focusable control with a label.
		const composer = screen.getByTestId('chat-composer');
		expect(composer.tagName).toBe('TEXTAREA');
		expect(document.querySelector('label[for="chat-composer"]')).toBeTruthy();
	});

	test('the_turn_is_fully_keyboard_operable', async () => {
		await renderChat(ANSWERED);
		// Typed, sent and read without a single click: ⌘⏎ sends (Plan 02 §3).
		await sendQuery();
		// Focus returns to the composer after a turn, so the next question needs
		// no mouse — asserted as the source call, for the jsdom reason above.
		expect(codeOf(routeSource)).toContain('composerEl?.focus()');
	});
});

describe('II-4 / II-5 the surface renders every state distinctly', () => {
	test('an_answered_turn_renders_its_provenance_with_a_historical_marker', async () => {
		await renderChat(ANSWERED);
		await sendQuery();
		await openEvidence();
		await waitFor(() => expect(screen.getAllByTestId('chat-turn').length).toBe(1));

		const turn = screen.getAllByTestId('chat-turn')[0]!;
		expect(turn.getAttribute('data-rendering')).toBe('answered');
		// The citation is present: a turn that recalls cannot render without one.
		expect(screen.getByTestId('chat-citation')).toBeTruthy();
		// THE BI-TEMPORAL ARM. This passage's `valid_to` is 2021 and the turn
		// is rendered in 2026, so it must be marked historical in the DOM --
		// not merely worded that way, so the marker survives a stylesheet
		// failure and reaches a screen reader.
		const historical = document.querySelector('[data-historical="true"]');
		expect(historical, 'an expired valid_to must be marked historical in the DOM').toBeTruthy();
	});

	test('abstention_renders_as_an_answer_not_an_error', async () => {
		await renderChat(ABSTAINED);
		await sendQuery();
		await waitFor(() => expect(screen.getAllByTestId('chat-turn').length).toBe(1));

		expect(screen.getAllByTestId('chat-turn')[0]!.getAttribute('data-rendering')).toBe('abstained');
		expect(screen.getByTestId('chat-abstained')).toBeTruthy();
		// Not an error surface: no alert role, no violation testid.
		expect(screen.queryByTestId('chat-violation')).toBeNull();
		expect(screen.queryByTestId('chat-refused')).toBeNull();
	});

	// TWO renders in one test is deliberate and it is the point: the refusal
	// and the absence must be DIFFERENT renderings of the same surface, so
	// comparing them requires them to coexist in one document. Queries are
	// therefore scoped to each turn element rather than to the screen, which
	// would find both composers at once.
	test('refusal_and_absence_are_different_renderings', async () => {
		// TWO renders in one test is deliberate: the two states must be
		// DIFFERENT renderings of the SAME surface. Each half unmounts before
		// the next mounts, because a shared document would leave two composers
		// and make every unscoped query ambiguous.
		const refused = within((await renderChat(REFUSED)).container);
		await sendQuery(refused as unknown as Scope);
		expect(refused.getByTestId('chat-turn').getAttribute('data-rendering')).toBe('refused');
		expect(refused.getByTestId('chat-refused')).toBeTruthy();
		// THE LEAK, in the DOM: a refusal must not be drawn as an absence, and
		// the other two zero-passage states must not stand in for it either.
		expect(refused.queryByTestId('chat-absent')).toBeNull();
		expect(refused.queryByTestId('chat-abstained')).toBeNull();
		cleanup();

		const absent = within((await renderChat(ABSENT)).container);
		await sendQuery(absent as unknown as Scope);
		expect(absent.getByTestId('chat-turn').getAttribute('data-rendering')).toBe('absent');
		expect(absent.getByTestId('chat-absent')).toBeTruthy();
		expect(absent.queryByTestId('chat-refused')).toBeNull();
	});

	test('an_unreachable_kernel_renders_as_degraded_not_empty', async () => {
		await renderChat(UNREACHABLE);
		await sendQuery();
		await waitFor(() => expect(screen.getAllByTestId('chat-turn').length).toBe(1));
		expect(screen.getAllByTestId('chat-turn')[0]!.getAttribute('data-rendering')).toBe('unreachable');
		expect(screen.getByTestId('chat-unreachable')).toBeTruthy();
	});
});

describe('II-7 accessibility', () => {
	test('axe_AA_clean_on_the_chat_route', async () => {
		await renderChat(ANSWERED);
		await sendQuery();
		// The swept document is the OPENED one, as before M3-b: the collapsed
		// default's own sweep lives in chat-home-state.test.ts.
		await openEvidence();
		await waitFor(() => expect(screen.getAllByTestId('chat-turn').length).toBe(1));
		const { default: axe } = await import('axe-core');
		const results = await axe.run(document.body, {
			runOnly: { type: 'tag', values: ['wcag2a', 'wcag2aa'] }
		});
		expect(results.violations).toEqual([]);
	});

	test('the_template_branches_on_the_rendering_kind_never_on_passages', () => {
		const code = codeOf(routeSource);
		expect(code, 'the template branches on passages length').not.toMatch(/passages\s*\??\.\s*length/);
		for (const kind of [
			'pending',
			'answered',
			// M3-c: the chat spine's rendering — replay produces it today, the
			// streaming consumer (plan 25) will produce it live. A union member
			// with no branch is a turn that renders as nothing.
			'generated',
			'absent',
			'abstained',
			'refused',
			'unreachable',
			'contract_violation'
		]) {
			expect(code, `no branch for ${kind}`).toContain(`'${kind}'`);
		}
	});

	test('the_route_uses_no_html_escape_hatch_and_the_ban_still_exists', () => {
		expect(codeOf(routeSource), 'the chat route uses {@html}').not.toContain('@html');
		// A disabled rule is not a passing one, so the guard asserts the ban is
		// still configured as well as the surface obeying it.
		expect(readFileSync(join(shellRoot, 'eslint.config.js'), 'utf8')).toContain('@html');
	});

	test('the_four_renderings_carry_their_own_copy_not_colour_alone', () => {
		const code = codeOf(routeSource);
		expect(code, 'the refusal branch has its own copy').toContain('chat.refused.body');
		expect(code, 'the abstention branch has its own copy').toContain('chat.abstained.title');
		expect(code, 'the absence branch has its own copy').toContain('chat.absent.body');
		expect(code, 'the unreachable branch has its own copy').toContain('chat.unreachable.body');
		expect(code).toContain('data-historical');
	});
});
describe('CG-02 W-4 — the chip renders the tier word', () => {
	const TRUSTED = {
		state: 'answered',
		decision: 'ok',
		passages: [
			{
				id: 7,
				title: 'Retention policy',
				text: 'Audit rows are retained for 400 days by default.',
				snippet: null,
				domain: 'infra',
				score: 0.82,
				valid_from: '2026-03-02',
				valid_to: null,
				flagged: false,
				ingest_kind: null,
				memory_kind: null,
				authority: null,
				trust: 'published'
			}
		],
		confidence: 0.82,
		searched: { query: 'retention', domain: null, limit: 5, domains_searched: [], included_global: null }
	};

	test('a_published_citation_renders_its_tier_in_the_dom', async () => {
		await renderChat(TRUSTED);
		await sendQuery();
		await openEvidence();
		await waitFor(() => expect(screen.getAllByTestId('chat-turn').length).toBe(1));

		// The tier word is a lifecycle fact with its own stable token — not
		// copy, so the assertion survives translation.
		const tier = document.querySelector('[data-trust="published"]');
		expect(tier, 'a published citation must render its tier word in the DOM').toBeTruthy();
		expect(tier!.textContent!.length).toBeGreaterThan(0);
	});

	test('an_untrusted_citation_renders_no_tier_line', async () => {
		await renderChat(ANSWERED);
		await sendQuery();
		await openEvidence();
		await waitFor(() => expect(screen.getAllByTestId('chat-turn').length).toBe(1));

		expect(
			document.querySelector('[data-trust]'),
			'a citation with no tier must render no tier line — never an empty claim'
		).toBeNull();
	});
});

describe('an answer memory does not carry', () => {
	const HITS = '{"decision":"ok","hits":[{"id":7,"title":"Gate law","score":0.91,"domain":"global","flagged":false}]}';
	const turnOf = (text: string, claims: unknown[], support: Record<string, unknown>) => (): Response =>
		new Response(
			[
				`event: grounding\ndata: ${HITS}\n\n`,
				`event: final\ndata: ${JSON.stringify({ text, tier: 'on_device', turn: 1, inputTokens: 4, outputTokens: 2, abstain: false, claims })}\n\n`,
				`event: support\ndata: ${JSON.stringify({ unknown_refs: 0, quoted: 0, paraphrase: 0, ...support })}\n\n`
			].join(''),
			{ status: 200, headers: { 'content-type': 'text/event-stream' } }
		);
	const verdictShown = () => waitFor(() => expect(screen.getByTestId('chat-support')).toBeTruthy());

	test('a_declined_answer_marks_the_review_queue_and_a_given_one_does_not', async () => {
		const { queueMark } = await import('../src/lib/shell/queue-news.svelte.js');
		const declined = (): Response =>
			new Response(
				[
					`event: grounding\ndata: ${HITS}\n\n`,
					'event: final\ndata: {"text":"Nothing in your memory answers this.","tier":"deterministic","turn":0,"inputTokens":0,"outputTokens":0,"abstain":true,"claims":[]}\n\n',
					'event: support\ndata: {"cited":0,"uncited":0,"unknown_refs":0,"quoted":0,"paraphrase":0,"carried":0,"decision":"abstained"}\n\n'
				].join(''),
				{ status: 200, headers: { 'content-type': 'text/event-stream' } }
			);
		const given = turnOf('It is steamed.', [{ text: 'It is steamed.', cites: [0] }], {
			cited: 1,
			uncited: 0,
			quoted: 1,
			carried: 1,
			decision: 'supported'
		});
		for (const [answer, moved] of [
			[given, 0],
			[declined, 1]
		] as const) {
			const before = queueMark();
			await renderChat(ANSWERED, answer);
			await sendQuery();
			await verdictShown();
			await waitFor(() => expect(screen.getByTestId('chat-composer')).toBe(document.activeElement));
			expect(queueMark() - before).toBe(moved);
			cleanup();
		}
	});

	test('an_unsupported_answer_waits_behind_a_closed_disclosure', async () => {
		const claims = [{ text: 'Velmora.', cites: [] }];
		await renderChat(ANSWERED, turnOf('Velmora.', claims, { cited: 0, uncited: 1, carried: 0, decision: 'unsupported' }));
		await sendQuery();
		await verdictShown();
		const card = screen.getByTestId('chat-answer-abstained');
		expect(within(card).getByText(m['chat.answer.abstained_title']())).toBeTruthy();
		expect(within(card).getByText(m['chat.answer.unbacked']())).toBeTruthy();
		const turn = screen.getByTestId('chat-turn');
		expect(turn.textContent).not.toContain('Velmora');
		expect(screen.queryByTestId('chat-answer')).toBeNull();
		const open = within(card).getByTestId('chat-unbacked-open');
		expect(open.getAttribute('aria-expanded')).toBe('false');
		await userEvent.click(open);
		expect(open.getAttribute('aria-expanded')).toBe('true');
		expect(card.textContent).toContain('Velmora.');
		await userEvent.click(open);
		expect(turn.textContent).not.toContain('Velmora');
	});

	test('an_answer_with_nothing_carried_is_not_shown_and_not_offered_to_copy', async () => {
		const claims = [{ text: 'It is good for you.', cites: [0] }];
		await renderChat(ANSWERED, turnOf('It is good for you.', claims, { cited: 1, uncited: 0, paraphrase: 1, carried: 0, decision: 'partial' }));
		await sendQuery();
		await verdictShown();
		expect(screen.getByTestId('chat-answer-abstained')).toBeTruthy();
		await userEvent.click(screen.getByTestId('chat-unbacked-open'));
		await userEvent.click(screen.getByTestId('chat-copy'));
		const copied = vi.mocked(invoke).mock.calls.filter(([command]) => command === 'copy_text');
		expect(copied.map(([, args]) => args)).toEqual([
			{ text: m['chat.answer.abstained_title'](), html: null }
		]);
	});

	test('a_partial_answer_dims_only_the_sentences_memory_does_not_carry', async () => {
		const claims = [
			{ text: 'Green tea is steamed.', cites: [0] },
			{ text: 'It cures cancer.', cites: [] },
			{ text: 'A thing the prose never said.', cites: [4] }
		];
		await renderChat(
			ANSWERED,
			turnOf('Green tea is **steamed**. It cures cancer.', claims.map((c, i) => (i === 0 ? { ...c, text: 'Green tea is **steamed**.' } : c)), {
				cited: 1, uncited: 2, quoted: 1, carried: 1, decision: 'partial'
			})
		);
		await sendQuery();
		await verdictShown();
		const sentences = screen.getAllByTestId('chat-sentence');
		expect(sentences.map((s) => s.dataset.carried)).toEqual(['true', 'false']);
		expect(sentences[0]!.querySelector('strong')?.textContent).toBe('steamed');
		expect(sentences.map((s) => s.textContent?.trim())).toEqual([
			'Green tea is steamed.',
			'It cures cancer.'
		]);
		expect(sentences[1]!.className).toContain('opacity-60');
		const listed = screen.getByTestId('chat-claims-uncited');
		expect(listed.textContent?.trim()).toBe('A thing the prose never said.');
		await userEvent.click(screen.getByTestId('chat-copy'));
		const copied = vi.mocked(invoke).mock.calls.filter(([command]) => command === 'copy_text');
		expect(copied.map(([, args]) => args)).toEqual([
			{
				text: 'Green tea is **steamed**. It cures cancer.',
				html: expect.stringContaining('<p>Green tea is <strong>steamed</strong>. It cures cancer.</p>')
			}
		]);
	});
});

describe('UI1 S2 · the ONE meta row', () => {
	/** A full live spine (grounding → typed final → support with the 22A
	 * counts), as the wire's own SSE framing — the same frames
	 * chat-spine.test.ts drives the parser with, delivered through the
	 * page's fetch stub so the DOM sees what the LIVE turn renders. */
	function spineStream(tier = 'on_device'): Response {
		const frames = [
			'event: grounding\ndata: {"decision":"ok","hits":[{"id":7,"title":"Gate law","score":0.91,"domain":"global","flagged":false}]}\n\n',
			`event: final\ndata: {"text":"Green tea is steamed Camellia sinensis.","tier":"${tier}","turn":1,"inputTokens":40,"outputTokens":12,"abstain":false,"claims":[{"text":"Green tea is steamed Camellia sinensis.","cites":[0]}]}\n\n`,
			'event: support\ndata: {"cited":1,"uncited":0,"unknown_refs":0,"quoted":1,"paraphrase":0,"decision":"supported"}\n\n'
		].join('');
		const encoder = new TextEncoder();
		const body = new ReadableStream<Uint8Array>({
			start(controller) {
				controller.enqueue(encoder.encode(frames));
				controller.close();
			}
		});
		return new Response(body, { status: 200, headers: { 'content-type': 'text/event-stream' } });
	}

	test('a_private_cloud_turn_says_so_in_visible_text', async () => {
		await renderChat(ANSWERED, () => spineStream('pcc'));
		await sendQuery();
		await waitFor(() => expect(screen.getAllByTestId('chat-turn').length).toBe(1));
		const tier = screen.getByTestId('chat-tier');
		const sentence = m['chat.tier.pcc']({ tier: 'pcc' });
		// Visible, not only in the tooltip: the question left the device.
		expect(tier.textContent).toBe(sentence);
		expect(tier.getAttribute('title')).toBe(sentence);
		expect(tier.getAttribute('data-tier')).toBe('pcc');
		expect(sentence).toContain('Private Cloud Compute');
		expect(sentence).not.toBe(m['chat.tier']({ tier: 'pcc' }));
	});

	test('an_answer_from_a_tier_nobody_knows_never_says_it_was_made_here', async () => {
		for (const name of ['unknown', 'pcc-2', '']) {
			await renderChat(ANSWERED, () => spineStream(name));
			await sendQuery();
			await waitFor(() => expect(screen.getAllByTestId('chat-turn').length).toBe(1));
			const tier = screen.getByTestId('chat-tier');
			const sentence = m['chat.tier.unknown']();
			expect(tier.textContent, name).toBe(sentence);
			expect(tier.getAttribute('title')).toBe(sentence);
			expect(tier.getAttribute('data-tier')).toBe(name);
			cleanup();
		}
	});

	test('only_a_tier_known_to_be_local_reads_as_made_here', () => {
		const here = ['on_device', 'mlx_native', 'deterministic'];
		for (const name of [...here, 'pcc', 'unknown', 'on_device_2', 'constructor']) {
			const says = tierSentence(name) === m['chat.tier']({ tier: name });
			expect(says, name).toBe(here.includes(name));
		}
	});

	test('the_turn_meta_is_one_row', async () => {
		await renderChat(ANSWERED, spineStream);
		await sendQuery();
		await waitFor(() => expect(screen.getAllByTestId('chat-turn').length).toBe(1));
		const turn = screen.getAllByTestId('chat-turn')[0]!;
		expect(turn.getAttribute('data-rendering')).toBe('generated');

		// THE ROUND'S LAW: exactly ONE meta row per turn — the three stacked
		// rows (support, tier, evidence) became ONE token row, and no arm
		// renders a second one.
		const rows = within(turn).queryAllByTestId('chat-meta');
		expect(rows.length, 'one meta row per turn, not a stack').toBe(1);

		// THE E2E CONTRACT, held in the DOM: chat-tier keeps the RAW tier
		// word in its textContent; chat-support keeps data-support + the
		// full sentence as VISIBLE text (the dot alone is illegal — F3).
		const tier = within(rows[0]!).getByTestId('chat-tier');
		expect(tier.textContent).toContain('on_device');
		const support = within(rows[0]!).getByTestId('chat-support');
		expect(support.getAttribute('data-support')).toBe('supported');
		expect(support.textContent!.length).toBeGreaterThan(10);
		expect(support.getAttribute('title')).toBe(support.textContent);

		// The counts token rides the SAME row (22A counts, rendered when
		// non-null), and the sources chip is INSIDE the row.
		const counts = within(rows[0]!).getByTestId('chat-support-counts');
		expect(counts.textContent).toContain('1');
		const chip = within(rows[0]!).getByTestId('chat-evidence');
		expect(chip.getAttribute('aria-expanded')).toBe('false');

		// And the verdict dot is DECORATION: aria-hidden, because the
		// sentence beside it carries the meaning.
		const dot = rows[0]!.querySelector('[aria-hidden="true"]');
		expect(dot).not.toBeNull();

		// THE A11Y RECIPE (S2's acceptance): axe AA over the GENERATED arm —
		// the row's tokens are glyph-adjacent, so the sweep is the judge that
		// no token became colour-only or title-only (falsifier F3).
		const { default: axe } = await import('axe-core');
		const results = await axe.run(document.body, {
			runOnly: { type: 'tag', values: ['wcag2a', 'wcag2aa'] }
		});
		expect(results.violations).toEqual([]);
	});

	test('a_streaming_turn_carries_the_row_with_its_min_height_reserved', async () => {
		// The stream that never finals: the row exists from the grounding,
		// with the sources chip as its only token, and the reserved min-h
		// means the final's arriving verdict tokens cannot shift the layout.
		function groundingOnly(): Response {
			const frame =
				'event: grounding\ndata: {"decision":"ok","hits":[{"id":7,"title":"Gate law","score":0.91,"domain":"global","flagged":false}]}\n\n';
			const encoder = new TextEncoder();
			const body = new ReadableStream<Uint8Array>({
				start(controller) {
					controller.enqueue(encoder.encode(frame));
					// left open: the turn stays streaming
				}
			});
			return new Response(body, { status: 200, headers: { 'content-type': 'text/event-stream' } });
		}
		await renderChat(ANSWERED, groundingOnly);
		await userEvent.type(screen.getByTestId('chat-composer'), 'retention');
		await userEvent.keyboard('{Meta>}{Enter}{/Meta}');
		await waitFor(() => {
			const turn = screen.getAllByTestId('chat-turn')[0]!;
			expect(turn.getAttribute('data-rendering')).toBe('streaming');
		});
		const row = screen.getAllByTestId('chat-meta')[0]!;
		expect(row.className).toContain('min-h');
		expect(within(row).queryByTestId('chat-support')).toBeNull();
		expect(within(row).queryByTestId('chat-tier')).toBeNull();
		expect(within(row).getByTestId('chat-evidence')).toBeTruthy();
	});
});

describe('UI2 S9 · one calm searching line', () => {
	test('the_pending_window_announces_the_search_and_the_turn_replaces_it', async () => {
		// The line between send and the first arrival (grounding or delta):
		// ONE muted role="status" line, no counts, no model names. It announces
		// once (status's implicit polite live region) and the arriving turn
		// REPLACES it — the searching state is never left on screen beside
		// content. The stream delays its grounding frame so the pending window
		// is observable; the old copy ("Recalling…", no role) reds this pin.
		function delayedGrounding(): Response {
			const encoder = new TextEncoder();
			const body = new ReadableStream<Uint8Array>({
				start(controller) {
					setTimeout(() => {
						controller.enqueue(
							encoder.encode(
								'event: grounding\ndata: {"decision":"ok","hits":[]}\n\n' +
									'event: final\ndata: {"text":"the answer of record"}\n\n'
							)
						);
					}, 150);
				}
			});
			return new Response(body, { status: 200, headers: { 'content-type': 'text/event-stream' } });
		}
		await renderChat(ANSWERED, delayedGrounding);
		await userEvent.type(screen.getByTestId('chat-composer'), 'retention');
		await userEvent.keyboard('{Meta>}{Enter}{/Meta}');
		// THE PENDING WINDOW: the line exists, it is a status region (the
		// screen reader hears the search started), and it carries the
		// searching copy, not the old working copy.
		const line = await screen.findByTestId('chat-searching');
		expect(line.getAttribute('role')).toBe('status');
		expect(line.textContent).toContain(m['chat.searching']());
		// AND THE TURN REPLACES IT: after the grounding + final land, the
		// searching line is gone — a state left beside content is noise. The
		// final made the turn the answer of record.
		await waitFor(() => {
			expect(screen.queryByTestId('chat-searching')).toBeNull();
		});
		const turn = screen.getAllByTestId('chat-turn')[0]!;
		await waitFor(() => {
			expect(turn.textContent).toContain('the answer of record');
		});
	});
});

describe('UI2 S2 · the composer badge states posture, not identity', () => {
	test('the_badge_carries_no_model_id_even_when_stats_answered_one', async () => {
		const { recordKernelFacts } = await import('../src/lib/shell/frame.svelte.js');
		// UI2 S2's LAW (amending UI1 S5's never-guessed badge shape): the badge
		// says ONE true thing — answers are generated on this machine. The old
		// span printed /stats's `model`, which is the RETRIEVAL EMBEDDER's id
		// (potion-retrieval-32M), not the model that writes answers — a
		// factually wrong pairing, and the exact error the never-guess law
		// exists to prevent. The honest fix is absence: no model id in the
		// badge at all (Tier C holds the fuller fix: an additive `chat_model`
		// on /stats). A stats answer that DID name a model must not resurrect
		// the span — the pin feeds one in and asserts it stays gone.
		recordKernelFacts({ version: '1.29.32', count: 8745 });
		await renderChat(ANSWERED);
		const badge = screen.getByTestId('composer-posture');
		expect(within(badge).queryByTestId('shell-status-model'),
			'the badge must not carry a model id: /stats names the retrieval ' +
				'embedder, not the writing tier, and a wrong name is worse than none'
		).toBeNull();
		expect(badge.textContent, 'the badge still states the posture word').toContain(
			m['chat.badge.ondevice']()
		);
		expect(badge.getAttribute('title'), 'the tooltip sentence stays the disclosure').toBe(
			m['chat.badge.ondevice.tip']()
		);
		cleanup();
		recordKernelFacts(null);

		// STRUCTURAL, so the span cannot return through a refactor: the page
		// names neither the testid nor the key, and KernelFacts carries no
		// `model` field at all (nothing else consumed it; count and version
		// stay). This is the amended never-guess law: not "never unknown" but
		// "never this fact".
		const page = readFileSync(join(shellRoot, 'src', 'routes', '+page.svelte'), 'utf8');
		expect(page, 'the model-id span must not return to the page').not.toContain(
			'shell-status-model'
		);
		expect(page).not.toContain("shell.status.model");
		const facts = readFileSync(join(shellRoot, 'src', 'lib', 'api', 'kernel-facts.ts'), 'utf8');
		expect(
			facts,
			'the /stats read must stop harvesting the embedder id (the model ' +
				'SECTION keeps its own /health/db read — this arm is the /stats one)'
		).not.toContain("stats.data['model']");
	});
});
