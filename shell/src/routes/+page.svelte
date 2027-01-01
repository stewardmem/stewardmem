<script lang="ts">
	// II-3 — the chat surface.
	//
	// Plan 02 §2's layout: the conversation is the page and every other
	// surface is a drawer over it. This route is deliberately thin — it holds
	// composer focus, a transcript, and a per-turn rendering token — because
	// every DECISION about what a turn means lives in `lib/chat/turn.ts` and
	// every fact about what to show lives in `lib/chat/provenance.ts`.
	//
	// WHY THE MODULE SPLIT, stated because the temptation is to inline it: the
	// highest-risk step in this phase is a renderer collapsing abstention into
	// absence. A rule that lives in a component is a rule a refactor can
	// delete silently; a rule that lives in a pure module is a rule the pins
	// can drive directly, and one the compiler narrows.
	//
	// NO `{@html}` anywhere, per `eslint.config.js` and Plan 04 §3: every
	// interpolated value below is a text node.
	import { m } from '$paraglide/messages.js';
	import {
		recallMemory,
		typedRecallTransport,
		webRecallCore,
		type AuthorizedRecall,
		type RecallCore,
		type RecallRequest,
		type Passage
	} from '#lib/api/recall.js';
	import { renderTurn, renderingToken, streamFailureToken, generatedFromFinal, streamingTurn, streamFailedTurn, withSupportLabel, isUnbacked, type TurnRendering, type SupportLabel } from '#lib/chat/turn.js';
	import { buildTurnMeta, tierSentence, tierShown, type TurnMetaToken } from '#lib/chat/turn-meta.js';
	import { provenanceBlock, type ProvenanceBlock } from '#lib/chat/provenance.js';
	import type { TrustTier } from '#lib/api/recall.js';
	import { hitToPassage } from '#lib/chat/replay.js';
	import { citeTitles, partitionClaims, sentencesOf } from '#lib/chat/claims.js';
	import AbstainCard from '#lib/components/chat/AbstainCard.svelte';
	import Markdown from '#lib/components/chat/Markdown.svelte';
	import {
		turnSpine,
		createDeltaBuffer,
		type SpinePosture,
		type SpineRoute,
		type SpineTurn
	} from '#lib/chat/spine.js';
	import { approveChangeSet, rejectChangeSet } from '#lib/api/coding.js';
	import AnswerActions from '#lib/components/chat/AnswerActions.svelte';
	import CloudQuestion from '#lib/components/chat/CloudQuestion.svelte';
	import CodingRun from '#lib/components/chat/CodingRun.svelte';
	import JobStatus from '#lib/components/JobStatus.svelte';
	import { wireFaultMessage } from '#lib/api/wire-fault.js';
	import { followKernel, type WireFault } from '#lib/api/client.js';
	import {
		classifyWireFault,
		clearWireFault,
		currentWireFault,
		healInFlight
	} from '#lib/chat/wire-status.svelte.js';
	import {
		verifyClaim,
		typedVerifyTransport,
		type AuthorizedVerify,
		type VerifyCore,
		type VerifyOutcome,
		type VerifyRequest
	} from '#lib/api/verify.js';
	import {
		forgetRecord,
		typedForgetTransport,
		type AuthorizedForget,
		type ForgetCore,
		type ForgetOutcome
	} from '#lib/api/forget.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import { Input } from '#lib/components/ui/input/index.js';
	import { Textarea } from '#lib/components/ui/textarea/index.js';
	import {
		ArrowUpIcon,
		CalendarCheckIcon,
		LockIcon,
		MicrophoneIcon,
		PinnedIcon,
		SquareIcon,
		TalkIcon,
		TerminalIcon
	} from '#lib/icons.js';
	import { native } from '#lib/shell/native.js';
	import { cloud } from '#lib/shell/cloud.svelte.js';
	import { startTalk, stopTalk, talk, talkAvailable } from '#lib/shell/talk.svelte.js';
	import { currentLocaleCode } from '#lib/shell/locale.svelte.js';
	import { spokenText } from '#lib/chat/answer-text.js';
	import { onDestroy, onMount, tick } from 'svelte';
	import { isPinned, togglePin } from '#lib/shell/pins.svelte.js';
	import { emptyChips } from '#lib/extensions/registry.js';
	import { currentConversationEpoch } from '#lib/shell/frame.svelte.js';
	import { pageHeld } from '#lib/shell/page-held.js';
	import { queueChanged } from '#lib/shell/queue-news.svelte.js';
	import { keepUnsent, unsentText } from '#lib/shell/unsent.js';
	import { reasonOf } from '#lib/reason.js';
	import {
		currentActiveKey,
		fresh,
		noteFinal
	} from '#lib/shell/sessions.svelte.js';
	import { branch, copyChat, fetchTurns, storedAnswerSeq } from '#lib/shell/sessions.svelte.js';
	import { openSideChat, showTerminal, terminalShown } from '#lib/shell/side-chat.svelte.js';
	import { terminal } from '#lib/shell/terminal.svelte.js';
	import { replayTurns } from '#lib/chat/replay.js';
	import { getLocale } from '$paraglide/runtime.js';
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { captureFrom } from '#lib/shell/deep-link.svelte.js';

		interface Turn {
			id: number;
			rendering: TurnRendering;
			provenance: ProvenanceBlock | null;
			/** The D1 fallback's posture notice (plan 25 §4): the answer below came
			 * from deterministic recall because the named posture refused. `null`
			 * on every other turn. */
			notice: { posture: SpinePosture; locale: string } | null;
			/** The kernel routed this message to the coding path (or asked, or
			 * named an unregistered path): the turn renders the coding block. */
			coding?: SpineRoute;
			/** When the answer landed (unix seconds), and its number in the
			 * stored session; a live answer learns its number when asked. */
			at?: number;
			seq?: number;
			/** The turn was asked as a memory question. */
			fromMemory?: boolean;
		}

	/**
	 * II-7g — the per-citation affordances: `[correct]` and `[forget]`.
	 *
	 * Both go through their own core in the SAME order the recall turn does
	 * (authorize → wire → shape), and neither decision is made in this
	 * component: the six `/verify` states and the five `/ump/forget` states are
	 * classified in Rust, and this file only draws what came back. That is the
	 * whole reason these are affordances rather than inline fetches — an inline
	 * `/verify` would put a content-confirmation oracle in the renderer with the
	 * core's bounds nowhere in it.
	 *
	 * State is keyed by CITATION id, so two citations in one turn cannot
	 * overwrite each other's verdicts.
	 */
	interface CitationAction {
		verify: 'idle' | 'busy' | VerifyOutcome;
		forget: 'idle' | 'busy' | ForgetOutcome;
	}

	let actions = $state<Record<number, CitationAction>>({});
	/** The open `[correct]` form, or null. One at a time, so the transcript
	 * cannot fill with expanded forms nobody asked for. */
	let verifying = $state<number | null>(null);
	let claimDrafts = $state<Record<number, string>>({});

	function actionFor(citationId: number): CitationAction {
		return actions[citationId] ?? { verify: 'idle', forget: 'idle' };
	}

	const verifyCore: VerifyCore = {
		authorize: async (request: VerifyRequest): Promise<AuthorizedVerify> => {
			const response = await import('@tauri-apps/api/core').catch(() => null);
			if (response && typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window) {
				return (await response.invoke('verify_claim_command', { request })) as AuthorizedVerify;
			}
			throw new Error('no Tauri runtime: the core is only reachable inside the shell');
		},
		shape: async (
			exchange: { status: number; body: string },
			doc: AuthorizedVerify['doc']
		): Promise<unknown> => {
			const response = await import('@tauri-apps/api/core').catch(() => null);
			if (response && typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window) {
				return response.invoke('shape_verify_command', { exchange, requested: doc });
			}
			throw new Error('no Tauri runtime: the core is only reachable inside the shell');
		}
	};

	const forgetCore: ForgetCore = {
		// `unknown`, not a request type: the CORE takes `hard` in order to refuse
		// it, so a narrower type here would hide the field this affordance must
		// be unable to express. `forgetRecord` is given the id and nothing else.
		authorize: async (request: unknown): Promise<AuthorizedForget> => {
			const response = await import('@tauri-apps/api/core').catch(() => null);
			if (response && typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window) {
				return (await response.invoke('forget_memory', { request })) as AuthorizedForget;
			}
			throw new Error('no Tauri runtime: the core is only reachable inside the shell');
		},
		shape: async (exchange: { status: number; body: string }, doc: { id: string }): Promise<unknown> => {
			const response = await import('@tauri-apps/api/core').catch(() => null);
			if (response && typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window) {
				return response.invoke('shape_forget_command', { exchange, requested: doc });
			}
			throw new Error('no Tauri runtime: the core is only reachable inside the shell');
		}
	};

	function setAction(citationId: number, patch: Partial<CitationAction>): void {
		actions = { ...actions, [citationId]: { ...actionFor(citationId), ...patch } };
	}

	function openVerify(citationId: number, prefill: string): void {
		verifying = citationId;
		claimDrafts = { ...claimDrafts, [citationId]: prefill };
	}

	async function runVerify(citationId: number): Promise<void> {
		const claim = (claimDrafts[citationId] ?? '').trim();
		// An empty claim is the CORE's refusal (`claim_empty`), not a guard
		// here: duplicating the bound in the renderer is how two copies drift.
		// The button is simply not enabled for an empty draft, which is an
		// affordance, not the bound.
		if (claim.length === 0) return;
		setAction(citationId, { verify: 'busy' });
		try {
			const outcome = await verifyClaim(
				{ chunk_id: citationId, claim },
				{ core: verifyCore, transport: typedVerifyTransport }
			);
			setAction(citationId, { verify: outcome });
		} catch (error) {
			// A core that cannot be reached is DEGRADED and STATED. It becomes
			// `unreachable` rather than a silent "not found" — a surface that
			// reported "not found in this source" when it never asked would be the
			// exact conflation the six states exist to prevent.
			setAction(citationId, {
				verify: {
					state: 'unreachable',
					status: 0,
					detail: reasonOf(error)
				}
			});
		}
	}

	async function runForget(citationId: number): Promise<void> {
		setAction(citationId, { forget: 'busy' });
		try {
			// `{id}` and nothing else. There is no `hard` key at this call site,
			// which is the affordance's half of the core's boundary.
			const outcome = await forgetRecord(
				{ id: String(citationId) },
				{ core: forgetCore, transport: typedForgetTransport }
			);
			setAction(citationId, { forget: outcome });
		} catch (error) {
			setAction(citationId, {
				forget: {
					state: 'unavailable',
					status: 0,
					detail: reasonOf(error)
				}
			});
		}
	}

	const held = pageHeld();
	let composer = $state(unsentText());
	$effect(() => keepUnsent(held() ? composer : ''));
	/** The composer's phase (plan 25 §4): `asking` is pre-grounding, `streaming`
	 * from the grounding event to the terminal. `idle` is the only phase the
	 * Send button answers. Stop replaces Send in `streaming`. */
	let streamPhase = $state<'idle' | 'asking' | 'streaming'>('idle');
	/** The live spine turn — the Stop affordance's handle, and the thing an
	 * epoch or session switch aborts (a stream belongs to the conversation it
	 * was asked in). */
	let activeStream: SpineTurn | null = null;
	let activeDeltaBuffer: ReturnType<typeof createDeltaBuffer> | null = null;
	let activeTurnId = -1;
	let turns = $state<Turn[]>([]);
	let nextId = 0;

	// The composer takes focus on mount with NO navigation first — Plan 02 §7's
	// "Opening the app focuses the composer; zero navigation before typing".
	//
	// This is a `$effect` INSIDE the component's initialisation, which is what
	// Svelte 5 requires; the first draft put it at the top level of the module
	// script and every render failed with `effect_orphan`. Focus is applied
	// imperatively rather than via an `autofocus` attribute because the
	// attribute only wins when the element is inserted before the document has
	// focus, which a Svelte mount does not guarantee.
	// `ref`, not `bind:this`: the shadcn Textarea takes its element through a
	// bindable `ref` prop (`ref = $bindable(null)`), and `bind:this` on a
	// COMPONENT is not a thing in Svelte 5. The first draft used `bind:this`,
	// which compiled and then failed every render with `effect_orphan`.
	let composerEl = $state<HTMLTextAreaElement | null>(null);
	$effect(() => {
		composerEl?.focus();
	});

	$effect(() => {
		if (!page.url.searchParams.has('capture')) return;
		const captured = captureFrom(page.url.searchParams);
		if (captured !== null) composer = captured;
		void goto(resolve('/'), { replaceState: true });
	});

	// "New chat" in the sidebar bumps the conversation epoch; this surface
	// answers by dropping its transcript and every per-citation state with
	// it, then handing focus back to the composer. The first run only
	// records the epoch it mounted under — a mount is not a reset.
	let seenEpoch = currentConversationEpoch();
	$effect(() => {
		const epoch = currentConversationEpoch();
		if (epoch === seenEpoch) return;
		seenEpoch = epoch;
		// A stream belongs to the conversation it was asked in — "New chat"
		// cancels it (the kernel cancels the TURN; the bridge session survives).
		activeStream?.abort();
		activeDeltaBuffer?.discard();
		turns = [];
		actions = {};
		verifying = null;
		claimDrafts = {};
		evidenceOpen = {};
		composerEl?.focus();
	});

	// ── the session switch (plan 23 §2 D5/D6) ──────────────────────────
	//
	// The sidebar's row click moves the session store's active pointer; this
	// surface answers by fetching the stored turns and mapping them through
	// the PURE replay module — the page never shapes raw rows. A null key
	 // (a fresh chat, a first load) opens the live conversation, not a
	// fetch. The loaded transcript replaces the live one: switching is
	// total, like dsh — and the composer keeps focus (the chrome law).
	let seenSessionKey = currentActiveKey();
	$effect(() => {
		const key = currentActiveKey();
		if (key === seenSessionKey) return;
		seenSessionKey = key;
		// Switching is total (dsh): the live stream belongs to the previous
		// conversation view and is cancelled with it.
		activeStream?.abort();
		activeDeltaBuffer?.discard();
		actions = {};
		verifying = null;
		claimDrafts = {};
		evidenceOpen = {};
		if (key === null) {
			turns = [];
			composerEl?.focus();
			return;
		}
		void (async () => {
			const stored = await fetchTurns(key);
			// A fetch that failed (offline/refused) leaves the transcript as it
			// was — an empty transcript would LIE that the session is empty.
			if (stored === null || key !== currentActiveKey()) return;
			turns = replayTurns(stored).map((replayed) => ({
				// One counter for replayed and live turns: a shared id would
				// make the next question overwrite a replayed one.
				id: nextId++,
				rendering: replayed.rendering,
				at: replayed.at,
				seq: replayed.seq,
				// Provenance for EVERY replayed turn — the grounding event is the
				// turn's evidence of record, and a zero-hit turn shows a zero
				// count rather than a fabricated block-less shape (the branch
				// never reads a length; the union carries the passages).
				provenance: provenanceBlock(replayed.passages, null, Date.now()),
				// A replayed turn is finished history: no posture notice ever.
				notice: null
			}));
		})();
	});

	// The core is injected so the surface is pinnable without a Tauri runtime.
	// Production passes the real core; the pin passes a stub that answers with
	// each of the six states in turn.
	//
	// Typed as `RecallCore` rather than left to inference: the IPC boundary
	// returns `unknown`, and `shape` MUST return `unknown` because
	// `assertOutcome` is what validates it. Declaring the return type is what
	// keeps the compiler honest here instead of letting an `any` leak in and
	// quietly turn the core's six-state classification into `any` downstream.
	const core: RecallCore = {
		authorize: async (request: RecallRequest): Promise<AuthorizedRecall> => {
			const response = await import('@tauri-apps/api/core').catch(() => null);
			if (response && typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window) {
				return (await response.invoke('recall_memory', { request })) as AuthorizedRecall;
			}
			throw new Error('no Tauri runtime: the core is only reachable inside the shell');
		},
		shape: async (
			exchange: { status: number; body: string },
			doc: AuthorizedRecall['doc']
		): Promise<unknown> => {
			const response = await import('@tauri-apps/api/core').catch(() => null);
			if (response && typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window) {
				return response.invoke('shape_recall_command', { exchange, requested: doc });
			}
			throw new Error('no Tauri runtime: the core is only reachable inside the shell');
		}
	};

	/** One turn's re-render. Appends to THIS turn only — a delta never re-maps
	 * the transcript list (plan 25 §3's perf law). `undefined` patches leave a
	 * field untouched. */
	function updateTurn(
		id: number,
		patch: {
			rendering?: TurnRendering;
			provenance?: ProvenanceBlock | null;
			notice?: Turn['notice'];
			coding?: SpineRoute;
			at?: number;
			seq?: number;
		}
	): void {
		turns = turns.map((turn) =>
			turn.id === id
				? {
						...turn,
						...(patch.rendering !== undefined ? { rendering: patch.rendering } : {}),
						...(patch.provenance !== undefined ? { provenance: patch.provenance } : {}),
						...(patch.notice !== undefined ? { notice: patch.notice } : {}),
						...(patch.coding !== undefined ? { coding: patch.coding } : {}),
						...(patch.at !== undefined ? { at: patch.at } : {}),
						...(patch.seq !== undefined ? { seq: patch.seq } : {})
				  }
				: turn
		);
	}

	// ── LL-04 §1.4 — the support render ──────────────────────────────────
	//
	// The kernel's verdict arrives as the trailing support event and is
	// patched onto the generated turn AS A LABEL — the shell renders the
	// decision, it never re-derives it from the claims (two gates drift).
	// The sentence mapping (which sentence carries a provenance chip, which
	// renders dimmed with the `unsupported` chip) is `lib/chat/claims.ts`'s
	// pure work; this file only draws it.

	/** The grounding hits, as the claim chips resolve them — the passages the
	 * turn already carries, by INDEX (a cite is an index into the hits, the
	 * kernel's own universe). */
	function hitsOf(turnId: number): { id: number; title: string | null; domain: string | null }[] {
		const turn = turns.find((t) => t.id === turnId);
		if (turn === undefined || turn.provenance === null) return [];
		return turn.provenance.citations.map((citation) => ({
			id: citation.id,
			title: citation.title.kind === 'present' ? citation.title.value : null,
			domain: citation.domain.kind === 'present' ? citation.domain.value : null
		}));
	}

	/** The verdict's sentence. Copy maps by label — a label the shell does
	 * not know cannot reach here (the vocabulary is the type). */
	function supportSentence(label: SupportLabel): string {
		switch (label) {
			case 'supported':
				return m['chat.support.supported']();
			case 'partial':
				return m['chat.support.partial']();
			case 'unsupported':
				return m['chat.support.unsupported']();
			case 'abstained':
				return m['chat.support.abstained']();
			case 'degraded':
				return m['chat.support.degraded']();
		}
	}

	/** UI1 S2 — the answered arm's recalled sentence, the exact composition
	 * the old heading carried: the count, then the confidence WORD (plan 06
	 * §2) or the honest “not stated”. A fact re-homed, never dropped. */
	function recalledSentence(token: { count: number; confidence: 'high' | 'medium' | 'low' | null }): string {
		const head = m['chat.recalled']({ count: token.count });
		const tail = token.confidence === null
			? m['chat.confidence.unknown']()
			: m['chat.confidence']({ word: token.confidence });
		return `${head} · ${tail}`;
	}

	function countsSentence({ quoted, words, paraphrase }: Extract<TurnMetaToken, { kind: 'counts' }>): string {
		return words === 0
			? m['chat.support.counts']({ quoted, paraphrase })
			: m['chat.support.counts_words']({ quoted, words, paraphrase });
	}

	/** UI1 S2 — the verdict dot's colour, CSS vars only (no new palette):
	 * the dot is DECORATION (aria-hidden — falsifier F3); the SENTENCE
	 * beside it carries the meaning, so the colour never has to. */
	function metaDotClass(label: SupportLabel): string {
		switch (label) {
			case 'supported':
				return 'bg-ok';
			case 'partial':
				return 'bg-warn-border';
			case 'unsupported':
				return 'bg-destructive';
			case 'degraded':
				// Degraded evidence is a HOLLOW warning: the amber ring on the
				// surface colour, distinct from partial's solid amber at a
				// glance and from unsupported's red by kind, never by guesswork.
				return 'bg-surface ring-1 ring-warn-border';
			case 'abstained':
				return 'bg-muted-foreground/50';
		}
	}

	/** The tier's sentence (CG-02): the lifecycle word, mapped by the type's
	 * own vocabulary — same discipline as `supportSentence`. */
	function trustSentence(tier: TrustTier): string {
		switch (tier) {
			case 'published':
				return m['chat.trust.published']();
			case 'approved':
				return m['chat.trust.approved']();
			case 'raw':
				return m['chat.trust.raw']();
		}
	}

	/**
	 * D1 — THE FALLBACK IS A DECISION, NOT A FAILURE (plan 25 §4, the round's
	 * law change). A named posture renders the DETERMINISTIC `/recall` answer —
	 * today's full answer, the same wire the plugin ships — with one notice
	 * naming the posture. Chat stays USEFUL without the model: the PWA posture,
	 * model-less machines and a locale outside the model's measured roster all
	 * land here, and the composer stays alive. The alternative — a dead composer
	 * on a model-less machine — buys zero security for the "chat is the app" law.
	 */
	async function fallbackTurn(
		id: number,
		query: string,
		posture: SpinePosture,
		locale: string
	): Promise<boolean> {
		try {
			// THE CORE FOLLOWS THE POSTURE: the app classifies in Rust (the P2
			// law, unchanged); the PWA/dev/e2e browser has no runtime to ask, and
			// plan 25 D1 names THAT posture as a fallback customer too — so there
			// the recall rides the typed wire with the web core, whose bounds and
			// six-arm mapping mirror the Rust classifier and are pinned against
			// its fixtures.
			const fallbackCore: RecallCore = inTauri()
				? core
				: webRecallCore;
			const outcome = await recallMemory({ query }, { core: fallbackCore, transport: typedRecallTransport });
			const rendering = renderTurn(outcome, query);
			// Provenance ONLY for the answered arm (the same rule as the spine's
			// final): fabricated evidence beside any other state is the opposite
			// failure of omitting one.
			const provenance =
				rendering.kind === 'answered'
					? provenanceBlock(rendering.passages, rendering.confidence, Date.now())
					: null;
			// An unreachable FALLBACK is the transport arm — the wire failed while
			// the core answered — so it buys the banner's sentence.
			if (rendering.kind === 'unreachable') void classifyWireFaultByProbe();
			updateTurn(id, { rendering, provenance, notice: { posture, locale }, at: unixNow() });
			return true;
		} catch (error) {
			// A core that cannot be reached is DEGRADED and STATED; the wire
			// failure is the dominant fact, so the posture notice stands down
			// rather than diluting it (the banner carries the sentence).
			updateTurn(id, {
				rendering: {
					kind: 'unreachable',
					query,
					status: 0,
					detail: reasonOf(error)
				},
				provenance: null,
				notice: null
			});
			return false;
		}
	}

	onMount(() => void cloud.load());

	/** `memory` re-asks a message as a memory question: the user's answer to
	 * the kernel's route question ("answer from memory instead"). */
	/** Send the composer, a passage to answer from memory, or a spoken question. */
	async function send(memory?: string, spoken?: string): Promise<void> {
		const query = memory ?? spoken ?? composer.trim();
		if (query.length === 0 || streamPhase !== 'idle' || held()) return;
		if (memory === undefined && spoken === undefined) composer = '';
		const id = nextId++;
		// The PENDING arm is rendered rather than showing nothing, so a turn is
		// never an empty region: Plan 02 §4's first-paint rule is that the
		// surface is never blank while it works. `chat.working` is accurate —
		// the spine's FIRST phase is the grounding recall.
		const fromMemory = memory !== undefined;
		turns = [...turns, { id, rendering: { kind: 'pending', query }, provenance: null, notice: null, fromMemory }];
		streamPhase = 'asking';

		// The session key rides every turn (plan 23: rows exist because a turn
		// NAMED their key — a fresh chat's minted key is sent the moment it has
		// something to say). The locale is paraglide's CURRENT one; the kernel
		// fences generation against the model's measured roster (the `de`
		// retrieval-only precedent) and refuses by name.
		const locale = getLocale();
		// The first question after the app opens, or after the open chat was
		// deleted, has no key yet: without one the kernel adds the turn to one
		// shared chat, with that chat's whole history behind an empty page.
		const session = currentActiveKey() ?? (seenSessionKey = fresh());

		let passages: Passage[] = [];
		let evidence: ProvenanceBlock | null = null;
		let answered = false;
		let declined = false;

		// Deltas land in a buffer; ONE flush per animation frame coalesces the
		// token-rate > frame-rate bursts. The flush re-renders THIS turn's text
		// only — never the transcript list.
		const buffer = createDeltaBuffer((committed) => {
			updateTurn(id, { rendering: streamingTurn(query, committed, passages) });
		});

		const stream = turnSpine({ message: query, session, locale, fromMemory, cloud: cloud.allowed }, {
			onRoute: (route) => {
				// The kernel routed the message away from memory: the coding
				// block takes the turn (it runs, shows and asks on its own).
				buffer.discard();
				updateTurn(id, { coding: route });
			},
			onGrounding: (hits) => {
				// The grounding hits ARE the turn's evidence (the same mapping the
				// replay path uses, so replay == live). The citations card is built
				// HERE, collapsed by default (the M3-b law), before any text.
				passages = hits.map(hitToPassage);
				evidence = provenanceBlock(passages, null, Date.now());
				streamPhase = 'streaming';
				updateTurn(id, { rendering: streamingTurn(query, buffer.committed, passages), provenance: evidence });
			},
			onDelta: (text, replace) => buffer.accept(text, replace),
			onFinal: (final) => {
				// A final must not leave text stranded in the buffer — flush, then
				// REPLACE the streaming text with the answer of record.
				buffer.flushNow();
				answered = true;
				declined = final.abstain === true;
				updateTurn(id, { rendering: generatedFromFinal(query, final, passages), at: unixNow() });
			},
			onSupport: (support) => {
				// THE KERNEL'S VERDICT (LL-04): patch the label on, render it,
				// never re-derive it. The turn is already `generated` — the
				// final always precedes the verdict on the wire. UI1 S1: the
				// verdict's counts (quoted/paraphrase) ride the SAME patch —
				// the meta row renders them, replay omits them (the omit law).
				const current = turns.find((t) => t.id === id);
				if (current !== undefined && current.rendering.kind === 'generated') {
					updateTurn(id, {
						rendering: withSupportLabel(current.rendering, support.decision, {
							quoted: support.quoted,
							paraphrase: support.paraphrase,
							carried: support.carried
						})
					});
				}
			},
			onStreamError: (err) => {
				buffer.flushNow();
				// A named error ON THE STREAM is an answer about the model, not a
				// wire fault — it renders ON THE TURN (plan 25 trap 1).
				updateTurn(id, { rendering: streamFailedTurn(query, err.code, err.message, buffer.committed, err.shortfallTokens) });
			},
			onRefusal: (refusal) => {
				buffer.discard();
				if (refusal.posture !== null) {
					// The kernel spoke and named a fallback posture — D1 runs.
					void fallbackTurn(id, query, refusal.posture, locale).then((ok) => {
						if (ok) answered = true;
					});
				} else {
					// Every other refusal is the kernel refusing THIS reader (or the
					// message): the refused rendering, never the banner (the M3-b trap).
					updateTurn(id, { rendering: { kind: 'refused', query, status: refusal.status, scope: 'chat' } });
				}
			},
			onTransportFault: (detail) => {
				buffer.flushNow();
				// The ONE stream end that is a WIRE fault: the banner classifies
				// it, and the turn keeps the partial text with a named line.
				void classifyWireFaultByProbe();
				updateTurn(id, { rendering: streamFailedTurn(query, 'transport', detail, buffer.committed, null) });
			}
		});
		activeTurnId = id;
		activeDeltaBuffer = buffer;
		activeStream = stream;
		try {
			await stream.done;
		} finally {
			buffer.discard();
			if (activeStream === stream) {
				activeStream = null;
				activeDeltaBuffer = null;
			}
			streamPhase = 'idle';
			composerEl?.focus();
			// The glance law's fourth trigger (plan 23 §2 D5) — after a turn's
			// FINAL (the pair persisted inside it), or a fallback answer's end.
			// A failed, refused or stopped turn persisted nothing.
			if (answered) noteFinal();
			if (declined) queueChanged();
		}
	}

	/** The same question again, in the place of the turn that failed. */
	function sendAgain(turn: Turn, query: string): void {
		if (streamPhase !== 'idle' || held()) return;
		turns = turns.filter((other) => other.id !== turn.id);
		void (turn.fromMemory === true ? send(query) : send(undefined, query));
	}

	/** Stop: the user's abort. No further handler calls land (the spine's
	 * abort pin); the turn keeps the partial text and the named stopped line. */
	function stop(): void {
		if (activeStream === null) return;
		activeStream.abort();
		const id = activeTurnId;
		const partial = activeDeltaBuffer?.committed ?? '';
		activeDeltaBuffer?.discard();
		turns = turns.map((turn) =>
			turn.id === id && (turn.rendering.kind === 'streaming' || turn.rendering.kind === 'pending')
				? { ...turn, rendering: streamFailedTurn(turn.rendering.query, 'cancelled', null, partial, null) }
				: turn
		);
	}

	// ── the row under each answer: pin, branch, and its age ──────────────

	const unixNow = (): number => Math.floor(Date.now() / 1000);

	/** The clock the ages are counted from, one tick a minute. */
	let now = $state(Date.now());
	$effect(() => {
		const tick = setInterval(() => (now = Date.now()), 60_000);
		return () => clearInterval(tick);
	});

	/** Run an act that needs the answer's stored number, asking the kernel for
	 * it the first time. */
	async function withSeq(
		turn: Turn,
		act: (session: string, seq: number) => boolean | Promise<boolean>
	): Promise<boolean> {
		const session = currentActiveKey();
		if (session === null) return false;
		const later = turns
			.slice(turns.findIndex((t) => t.id === turn.id) + 1)
			.filter((t) => t.rendering.kind === 'generated').length;
		const seq = turn.seq ?? (await storedAnswerSeq(session, later));
		if (seq === null || session !== currentActiveKey()) return false;
		updateTurn(turn.id, { seq });
		return act(session, seq);
	}

	const pinnedTurns = $derived(
		turns.filter((turn) => isPinned(currentActiveKey(), turn.seq ?? null))
	);

	/** The system's Dictation, offered only where macOS has it. */
	let canDictate = $state(false);
	$effect(() => {
		void native<boolean>('dictation', { start: false }).then((yes) => (canDictate = yes === true));
	});

	/** Talk, offered only where the Mac can listen in this language. */
	let canTalk = $state(false);
	$effect(() => {
		void talkAvailable(currentLocaleCode()).then((yes) => (canTalk = yes));
	});
	$effect(() => {
		if (held()) stopTalk();
	});
	onDestroy(stopTalk);

	/** Ask a spoken question; the answer's words to read aloud, or `null`. */
	async function askAloud(question: string): Promise<string | null> {
		const before = turns.length;
		await send(undefined, question);
		const turn = turns.at(-1);
		if (turns.length === before || turn?.rendering.kind !== 'generated') return null;
		if (isUnbacked(turn.rendering.support, turn.rendering.carried)) return m['chat.answer.abstained_title']();
		await tick();
		const body = [...document.querySelectorAll('[data-testid="chat-turn"]')]
			.at(-1)
			?.querySelector<HTMLElement>('.chat-markdown');
		return (body && spokenText(body)) || turn.rendering.answer;
	}

	function toggleTalk(): void {
		if (talk.phase !== 'off') return stopTalk();
		void startTalk(askAloud, currentLocaleCode());
	}

	const talkHint = $derived(
		talk.phase === 'off'
			? null
			: talk.percent !== null
				? m['chat.talk.downloading']({ percent: String(talk.percent) })
				: talk.heard || (talk.phase === 'speaking' ? m['chat.talk.speaking']() : m['chat.talk.listening']())
	);

	// ── M3-b: the fault banner (exception chrome, plan 21 §1) ─────────────
	//
	// The renderer cannot name a wire failure — the browser engine reports a
	// blocked response, a rejected bearer and a dead port identically — so
	// classification asks the core ONCE, at the fault moment (`diagnoseWire`'s
	// vocabulary, kept local because client.ts's copy is not exported; the
	// list is the named `WireFault` literals and drift is impossible without
	// the type changing too). One bounded probe per fault event: no polling,
	// no interval, no watchdog (plan 22 R2).
	const NAMED_FAULTS: readonly WireFault[] = [
		'unreachable',
		'origin_not_allowed',
		'no_credential',
		'unauthorized',
		'unproven',
		'unexpected'
	];

	async function classifyWireFaultByProbe(): Promise<void> {
		try {
			const { invoke } = await import('@tauri-apps/api/core');
			const dto = await invoke<{ kind: string }>('kernel_wire_status');
			const named = dto?.kind as WireFault;
			classifyWireFault(NAMED_FAULTS.includes(named) ? named : 'unknown');
		} catch {
			// No core to ask (the PWA posture): the honest answer is `unknown`,
			// whose sentence names the situation without inventing a cause.
			classifyWireFault('unknown');
		}
	}

	/**
	 * The one-line sentence for a turn that ended in a NAMED failure. Copy
	 * maps through `streamFailureToken` — a code the shell does not know renders
	 * the generic sentence with the code named, never another failure's words.
	 */
	function streamFailureSentence(rendering: Extract<TurnRendering, { kind: 'stream_failed' }>): string {
		switch (streamFailureToken(rendering.code)) {
			case 'bridge_exited':
				return m['chat.stream.bridge_exited']();
			case 'conversation_does_not_fit':
				return m['chat.stream.does_not_fit']();
			case 'escalation_failed':
				return m['chat.stream.escalation_failed']();
			case 'generation_failed':
				return m['chat.stream.generation_failed']();
			case 'contract_violation':
				return m['chat.stream.contract_violation']();
			case 'cancelled':
				return m['chat.stream.cancelled']();
			case 'transport':
				return m['chat.stream.transport']();
			case 'generic':
				return m['chat.stream.generic']({ code: rendering.code });
		}
	}

	const bannerFault = $derived(currentWireFault());
	// (UI2 S2: the page no longer derives kernelFacts — the badge states
	// posture only, and the frame store's facts feed the rail dot and the
	// about pane, not this page.)

	function inTauri(): boolean {
		return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
	}

	let restarting = $state(false);

	/**
	 * Restart re-runs the EXISTING gate flow — `kernel_status`, then
	 * `kernel_start` from `notRunning` only, then the gate's own health read.
	 * The consent marker and the data root already exist from the first run,
	 * so there is no second consent dialog; a probe that answers `ready` is
	 * the one thing that dismisses the banner, and any other outcome leaves
	 * the fault on the screen because it is still the live fact.
	 */
	async function restartKernel(): Promise<void> {
		if (restarting) return;
		restarting = true;
		try {
			const { invoke } = await import('@tauri-apps/api/core');
			const status = await invoke<{ state: string }>('kernel_status');
			if (status.state === 'notRunning') {
				followKernel(await invoke<{ base?: string | null }>('kernel_start', { consent: true }));
			}
			const probe = await invoke<{ state: string; proven?: boolean | null }>('kernel_status');
			if (probe.state === 'ready' && probe.proven !== false) clearWireFault();
		} catch {
			// The banner stays: a restart that could not even ask the core has
			// not changed the fact the banner names.
		} finally {
			restarting = false;
		}
	}

	// ── M3-b: the collapsed evidence disclosure (plan 21 §3) ──────────────
	//
	// Collapsed is the DEFAULT (absent key = closed); the affordances render
	// INSIDE the opened disclosure, and `receipt` is untouched — it reads the
	// provenance block, never the DOM's expansion state.
	let evidenceOpen = $state<Record<number, boolean>>({});

	function evidenceIsOpen(turnId: number): boolean {
		return evidenceOpen[turnId] ?? false;
	}

	function toggleEvidence(turnId: number): void {
		evidenceOpen = { ...evidenceOpen, [turnId]: !evidenceIsOpen(turnId) };
	}

	// ── S5 (round 21): the citation RECORD compacts ───────────────────────
	//
	// The same disclosure law as M3-b, for the claim record: collapsed is
	// the DEFAULT; the list renders INSIDE the opened disclosure with its
	// testids intact. An UNCITED claim never collapses — it renders below
	// the answer, dimmed with the `unsupported` chip (the honest disclosure
	// is never compacted away).
	let claimsOpen = $state<Record<number, boolean>>({});

	function claimsRecordIsOpen(turnId: number): boolean {
		return claimsOpen[turnId] ?? false;
	}

	function toggleClaimsRecord(turnId: number): void {
		claimsOpen = { ...claimsOpen, [turnId]: !claimsRecordIsOpen(turnId) };
	}

	/** The unique cited titles of a turn, in first-hit order — the compact
	 * provenance line's `{titles}` (S5). A cite is an index into the hits;
	 * an index past the hits resolves to nothing (the kernel's universe). */
	function citedTitleSet(turnId: number): string[] {
		const turn = turns.find((t) => t.id === turnId);
		const claims =
			turn !== undefined && turn.rendering.kind === 'generated'
				? turn.rendering.claims
				: null;
		const wanted = new Set((claims ?? []).flatMap((c) => c.cites));
		const titles: string[] = [];
		hitsOf(turnId).forEach((hit, i) => {
			if (wanted.has(i) && hit.title !== null && !titles.includes(hit.title)) {
				titles.push(hit.title);
			}
		});
		return titles;
	}

	function onKeydown(event: KeyboardEvent): void {
		// ⌘⏎ sends; a bare Enter inserts a newline. Plan 02 §3's gesture set, and
		// the one a user has to be able to discover — so it is on the element's
		// own hint text rather than only in a menu.
		if (event.key === 'Enter' && (event.metaKey || event.ctrlKey)) {
			event.preventDefault();
			void send();
		}
	}

	// ── plan 05: ADD FROM THIS CHAT ──────────────────────────────────
	//
	// The person's explicit act (the capture law: the kernel never creates
	// an entry on its own, and a link is a shortcut for filing one, not a
	// substitute for the act). The conversation's FIRST message is the
	// topic anchor — the same text the session's own label names. The draft
	// rides sessionStorage to the Today page, which prefills its composer
	// (editable, never auto-submitted — decision 9); nothing is filed here.
	function addToToday(): void {
		const first = turns.find((turn) => turn.rendering.query.length > 0);
		const text = (first?.rendering.query ?? composer).trim();
		if (text.length === 0) return;
		try {
			window.sessionStorage.setItem('stewardmem.today.draft', text);
		} catch {
			// private mode: the handoff is lost, the act stays honest (the
			// Today page opens empty rather than pretending to carry a draft)
		}
		void goto(resolve('/today'));
	}
</script>

<div class="flex min-h-full flex-1 flex-col gap-4" data-testid="chat-surface">
	<h1 class="sr-only">{m['chat.title']()}</h1>

	<!-- M3-b — the empty state IS the first paint (plan 21 §1/§3.8): a
	     one-line greeting and three chips that ACT. The chips are the
	     onboarding — each does the thing it names, none explains a page —
	     and the first turn replaces them, because a transcript with chips
	     below it is clutter. The composer keeps its mount focus: the chips
	     render beside it, they never take focus for themselves. It sits in
	     the column's middle, the way an empty conversation does, with the
	     composer waiting below. UI1 S3: the greeting is the SERIF moment
	     (the system's own serif — New York on macOS, no webfont), the
	     disclosure the one quiet 12px line beneath it, the chips ghost —
	     the same three acts, less chrome. -->
	{#if turns.length === 0}
		<div class="my-auto grid gap-3 py-10 text-center" data-testid="chat-empty">
			<p class="font-serif text-[28px] leading-tight font-semibold tracking-tight">{m['chat.empty.greeting']()}</p>
			<!-- Art 50(1) — the plain-language AI-interaction disclosure
			     (improve12 S4): the person is told they are interacting with an
			     AI system BEFORE the first turn, beside the greeting; the
			     per-turn tier and support labels below carry the ongoing
			     provenance. The kernel pins the key's presence in all five
			     catalogs AND this consumption (ai_act_transparency_deliverable_
			     is_declared); the shell pins key-set parity (i18n-parity).
			     UI1 S3: the paragraph demoted to one muted 12px line — still a
			     rendered, VISIBLE disclosure (the kernel pin's law). -->
			<p class="mx-auto max-w-md text-xs text-muted-foreground" data-testid="chat-ai-disclosure">
				{m['chat.disclosure.ai_interaction']()}
			</p>
			<!-- The three-chip law (M3-b), now registry-backed: coreChat
			     contributes the chips, each with its OWN act (the ask chip
			     focuses the composer by id — the recorded jsdom discipline,
			     kept in the manifest — the navigators go through
			     $app/navigation), and the page renders them verbatim. The
			     pins judge the registry: a chip removed there reds here.
			     UI1 S3 made them ghost; UI2 S6 makes them secondary — a quiet
			     FILL so they read as the buttons they are (shadcn-svelte's
			     "less prominent actions" variant, confirmed via Context7
			     /websites/shadcn-svelte). The COUNT law holds: three, the
			     same acts. -->
			<div class="flex flex-wrap justify-center gap-2">
				{#each emptyChips as chip (chip.id)}
					<Button
						type="button"
						variant="secondary"
						size="sm"
						data-testid="chat-empty-{chip.id}"
						onclick={chip.run}
					>
						{m[chip.labelKey]()}
					</Button>
				{/each}
			</div>
		</div>
	{/if}

	<!-- The transcript. `aria-live="polite"` so a streaming or slow turn
	     announces without interrupting (Plan 02 §5). Each turn is the
	     person's line as a bubble on the right and the answer as prose on
	     the left; a refusal and an abstention keep a bordered card, because
	     those two are the states a reader must not glide past. -->
	{#if pinnedTurns.length > 0}
		<nav
			class="sticky top-0 z-10 flex items-center gap-1 overflow-x-auto bg-background py-1.5"
			aria-label={m['chat.pinned']()}
			data-testid="chat-pinned"
		>
			<PinnedIcon aria-hidden="true" class="size-3.5 shrink-0 text-muted-foreground" />
			{#each pinnedTurns as turn (turn.id)}
				<Button
					type="button"
					variant="ghost"
					size="sm"
					class="max-w-60 shrink-0"
					onclick={() => document.getElementById(`chat-turn-${turn.id}`)?.scrollIntoView()}
				>
					<span class="truncate">{turn.rendering.query}</span>
				</Button>
			{/each}
		</nav>
	{/if}
	<div
		class="flex flex-col gap-6"
		role="log"
		aria-live="polite"
		aria-label={m['chat.transcript']()}
		data-testid="chat-transcript"
	>
		{#each turns as turn (turn.id)}
			<article
				data-rendering={renderingToken(turn.rendering)}
				data-testid="chat-turn"
				id="chat-turn-{turn.id}"
				class="flex scroll-mt-12 flex-col gap-3"
			>
				<p
					class="max-w-[85%] self-end rounded-2xl rounded-br-md bg-surface-2 px-4 py-2.5 text-sm whitespace-pre-wrap"
				>
					{turn.rendering.query}
				</p>

				<div
					class="grid max-w-[92%] gap-2 self-start
						{turn.rendering.kind === 'refused'
						? 'rounded-xl border border-destructive/60 p-4'
						: turn.rendering.kind === 'abstained'
							? 'rounded-xl border border-brand/50 p-4'
							: ''}"
				>
					<!-- M3-d / plan 25 D1 — the fallback's posture notice: the answer
					     below came from deterministic recall because the named
					     posture refused. A DECISION rendered where the reader reads,
					     never a silent English-shaped answer wearing another name. -->
				{#if turn.notice !== null}
					<p
						class="text-xs text-muted-foreground"
						data-testid="chat-fallback-notice"
						data-posture={turn.notice.posture}
					>
						{turn.notice.posture === 'locale_not_supported'
							? m['chat.stream.locale_fallback']({ locale: turn.notice.locale })
							: m['chat.stream.bridge_unavailable']()}
					</p>
				{/if}
				{#if turn.coding !== undefined}
					<CodingRun
						route={turn.coding}
						query={turn.rendering.query}
						session={currentActiveKey() ?? undefined}
						approve={approveChangeSet}
						reject={rejectChangeSet}
						answerFromMemory={(message) => void send(message)}
					/>
				{:else if turn.rendering.kind === 'pending'}
					<!-- UI2 S9 — ONE calm searching line for the window between send and
					     the first arrival (grounding or delta): muted, role="status" so
					     the search announces once, no counts, no candidate numbers, no
					     model names. The arriving turn REPLACES it (the streaming arm
					     renders its own meta row). `chat.working` stays the verify
					     flow's busy word — this line is the search's. -->
					<p
						role="status"
						aria-busy="true"
						class="text-sm text-muted-foreground"
						data-testid="chat-searching"
					>
						{m['chat.searching']()}
					</p>
				{:else if turn.rendering.kind === 'answered'}
					{#if turn.provenance}
						<!-- UI1 S2 — the heading + the disclosure button became the ONE
					     meta row's recalled and sources tokens: the SAME facts
					     (count, confidence word, the citations affordance), the
					     same disclosure contract (aria-expanded/aria-controls,
					     in the tab order), one 11px muted line. The OPENED list
					     below is the answered arm's own (the II-7g per-citation
					     affordances live there, unchanged). -->
						{@render turnMeta(turn.id, buildTurnMeta(turn.rendering, turn.provenance.count))}
						{#if evidenceIsOpen(turn.id)}
							<ul class="grid gap-3" id="chat-evidence-list-{turn.id}">
							{#each turn.provenance.citations as citation (citation.id)}
								{@const action = actionFor(citation.id)}
								<li class="grid gap-1 text-sm" data-testid="chat-citation">
									<span class="font-medium">
										{citation.title.kind === 'present' ? citation.title.value : m['chat.untitled']()}
									</span>
									<span class="text-muted-foreground">{citation.text}</span>
									<!-- The validity line carries its own state token, so a
									     historical fact is distinguishable in the DOM and not
									     only in its wording. -->
									<span
										data-historical={citation.validity.historical}
										class:text-brand={citation.validity.historical}
										class="text-xs text-muted-foreground"
									>
										{citation.validity.summary}
									</span>
									{#if citation.trust !== null}
										<span data-trust={citation.trust} class="text-xs text-muted-foreground"
											>{trustSentence(citation.trust)}</span
										>
									{/if}
									{#if citation.flagged}
										<span class="text-xs text-destructive">{m['chat.quarantined']()}</span>
									{/if}

									<!-- II-7g — the per-citation affordances.
									     Every state carries its own `data-*` token, because the
									     copy is five locales deep and a translated string is not
									     a stable hook. Six verify arms and five forget arms are
									     each DISTINCT tokens: a renderer that collapsed a refusal
									     into an unsupported verdict would still produce one of
									     these tokens, and the pins compare the token SET. -->
									<div class="flex flex-wrap items-center gap-2 pt-1">
										<Button
											type="button"
											variant="ghost"
											size="sm"
											data-testid="chat-correct"
											onclick={() =>
												openVerify(
													citation.id,
													citation.title.kind === 'present' ? citation.title.value : citation.text
												)}
										>
											{m['chat.correct.open']()}
											<span class="sr-only">. {m['chat.correct.claim.label']()}</span>
										</Button>
										<Button
											type="button"
											variant="ghost"
											size="sm"
											data-testid="chat-forget"
											onclick={() => runForget(citation.id)}
											disabled={action.forget === 'busy'}
										>
											{m['chat.forget.open']()}
											<span class="sr-only">. {m['chat.forget.submit']()}</span>
										</Button>
									</div>

									{#if verifying === citation.id}
										<!-- The claim surface. A real `<form>` with a real
										     `<label>`, so the flow is keyboard-complete and the
										     input is announced; Enter submits without a click. -->
										<form
											class="grid gap-2 pt-1"
											onsubmit={(event) => {
												event.preventDefault();
												void runVerify(citation.id);
											}}
										>
											<label class="sr-only" for="chat-claim-{citation.id}">
												{m['chat.correct.claim.label']()}
											</label>
											<Input
												id="chat-claim-{citation.id}"
												bind:value={claimDrafts[citation.id]}
												placeholder={m['chat.correct.claim.placeholder']()}
												data-testid="chat-claim"
											/>
											<div>
												<Button
													type="submit"
													size="sm"
													data-testid="chat-verify-submit"
													disabled={(claimDrafts[citation.id] ?? '').trim().length === 0 ||
														action.verify === 'busy'}
												>
													{m['chat.correct.submit']()}
												</Button>
											</div>
										</form>
									{/if}

									{#if action.verify === 'busy'}
										<p class="text-xs text-muted-foreground" data-verify-state="busy">
											{m['chat.working']()}
										</p>
									{:else if action.verify !== 'idle'}
										<!-- `role="status"` so a verdict announces without
										     interrupting. Each arm is its own token AND its own
										     copy: `refused` and `no_such_chunk` are deliberately
										     different sentences, because a refusal must never read
										     as "the claim is not in that source". -->
										<p
											role="status"
											class="text-xs"
											data-testid="chat-verify-result"
											data-verify-state={action.verify.state}
										>
											{#if action.verify.state === 'supported'}
												{m['chat.correct.supported']()}
											{:else if action.verify.state === 'unsupported'}
												{m['chat.correct.unsupported']()}
											{:else if action.verify.state === 'refused'}
												{m['chat.correct.refused']()}
											{:else if action.verify.state === 'no_such_chunk'}
												{m['chat.correct.no_such_chunk']()}
											{:else if action.verify.state === 'unreachable'}
												{m['chat.correct.unreachable']({ detail: action.verify.detail })}
											{:else}
												{m['chat.correct.violation']()}
											{/if}
										</p>
									{/if}

									{#if action.forget !== 'idle' && action.forget !== 'busy'}
										<p
											role="status"
											class="text-xs"
											data-testid="chat-forget-result"
											data-forget-state={action.forget.state}
										>
											{#if action.forget.state === 'tombstoned'}
												{m['chat.forget.tombstoned']()}
											{:else if action.forget.state === 'refused'}
												{m['chat.forget.refused']()}
											{:else if action.forget.state === 'no_such_row'}
												{m['chat.forget.no_such_row']()}
											{:else if action.forget.state === 'unavailable'}
												{m['chat.forget.unavailable']({ detail: action.forget.detail })}
											{:else}
												{m['chat.forget.violation']()}
											{/if}
										</p>
										<!-- The human gate, stated on the affordance itself.
										     II-6's receipt carries `humanGated: true` as a
										     VALUE; this is the same fact where the action
										     begins. There is no approve path to disable,
										     because there is none. -->
										<p class="text-xs text-muted-foreground" data-testid="chat-forget-gate">
											{m['chat.forget.human_gate']()}
										</p>
									{/if}
								</li>
								{/each}
							</ul>
						{/if}

					{/if}

				{:else if turn.rendering.kind === 'generated'}
					<!-- The chat spine's rendering (plan 25's union member; replay
					     produces it today): the ANSWER TEXT is the turn of record
					     — the deltas were presentation — and the grounding hits
					     ride beside it as evidence, collapsed like every other
					     citation block (plan 21 §3). LL-04 §1.4: an ABSTAINING
					     answer renders as first-class abstained content, never a
					     toast, and so does one memory carries nothing of; a claimed answer renders its sentences with
					     provenance chips where the model named a hit and dimmed
					     with the `unsupported` chip where it did not; the kernel's
					     verdict shows as the labeled line, never re-derived. -->
					{#if turn.rendering.abstain}
						<AbstainCard text={turn.rendering.answer} />
					{:else if isUnbacked(turn.rendering.support, turn.rendering.carried)}
						<AbstainCard text={turn.rendering.answer} unbacked />
					{:else if turn.rendering.claims !== null && turn.rendering.claims.length > 0}
						<!-- Round 18: the answer renders as a MARKDOWN DOCUMENT (the
						     structured-content law). S5 (round 21): the citation
						     RECORD COMPACTS — the witnessed "second text" (the
						     served document re-printed sentence-by-sentence in
						     small gray text) is gone. The cited claims collapse
						     into the M3-b disclosure pattern (collapsed by
						     default, the testids intact INSIDE the opened list);
						     a `deterministic`-tier turn names its source on ONE
						     line (`claims_record_collapsed`); an UNCITED claim
						     NEVER collapses — a partly grounded answer dims its
						     sentence in place, and one no sentence shows renders
						     below the answer, dimmed too. Neither carries words of
						     its own: the line under the answer says what dimmed
						     means (falsifier F6: the record compacts its PRESENTATION,
						     never its EXISTENCE). -->
						{@const { cited: citedClaims, uncited } = partitionClaims(turn.rendering.claims, hitsOf(turn.id))}
						{@const { sentences, unplaced: uncitedClaims } =
							turn.rendering.support === 'partial'
								? sentencesOf(turn.rendering.answer, citedClaims, uncited)
								: { sentences: [], unplaced: uncited }}
						<section data-testid="chat-answer" data-support={turn.rendering.support ?? ''}>
							{#if sentences.length > 0}
								<section class="chat-markdown text-sm">
									{#each sentences as sentence, i (i)}
										<div
											class="inline [&_.chat-markdown]:inline [&_p]:inline {sentence.claim === null
												? '[&_.chat-markdown]:opacity-60'
												: ''}"
											data-testid="chat-sentence"
											data-carried={sentence.claim !== null}
										>
											<Markdown md={sentence.text} />
										</div>
									{/each}
								</section>
							{:else}
								<Markdown md={turn.rendering.answer} />
							{/if}
						</section>
						{#if turn.rendering.tier === 'deterministic'}
							<p
								class="text-xs text-muted-foreground"
								data-testid="claims_record_collapsed"
							>
								{m['chat.claims.verbatim_from']({
									titles: citedTitleSet(turn.id).join(', ')
								})}
							</p>
						{/if}
						{#if citedClaims.length > 0}
							<Button
								type="button"
								variant="ghost"
								size="sm"
								class="w-fit"
								data-testid="chat-claims-record"
								aria-expanded={claimsRecordIsOpen(turn.id)}
								aria-controls="chat-claims-list-{turn.id}"
								onclick={() => toggleClaimsRecord(turn.id)}
							>
								{#if claimsRecordIsOpen(turn.id)}
									{m['chat.claims.collapse']()}
								{:else}
									{m['chat.claims.record_count']({
										count: citedClaims.length,
										titles: citedTitleSet(turn.id).join(', ')
									})}
									<span class="sr-only">. {m['chat.claims.expand']()}</span>
								{/if}
							</Button>
							{#if claimsRecordIsOpen(turn.id)}
								<ul
									class="grid gap-1 text-xs text-muted-foreground"
									id="chat-claims-list-{turn.id}"
									data-testid="chat-claims"
								>
									{#each citedClaims as claim, i (i)}
										<li data-testid="chat-claim" data-cited={claim.cites.join(',')}>
											<span class="opacity-80">{claim.text}</span>
											{#each citeTitles(claim.cites, hitsOf(turn.id)) as chip, j (j)}
												<span class="ml-1 text-brand" data-testid="chat-cited-chip"
													>{chip}</span
												>
											{/each}
										</li>
									{/each}
								</ul>
							{/if}
						{/if}
						{#if uncitedClaims.length > 0}
							<ul
								class="grid gap-1 text-xs text-muted-foreground"
								data-testid="chat-claims-uncited"
							>
								{#each uncitedClaims as claim, i (i)}
									<li
										data-testid="chat-claim"
										data-cited=""
										class="opacity-60"
									>
										<span class="opacity-80">{claim.text}</span>
									</li>
								{/each}
							</ul>
						{/if}
					{:else}
						<Markdown md={turn.rendering.answer} />
					{/if}
					<!-- UI1 S2 — the ONE meta row: verdict · tier · counts · sources in
					     a single 11px muted line (the round's design law). The
					     sentences STAY — each token carries its own, visible at 11px
					     and in its `title`; what dies is the STACKING, never a
					     fact. The opened citations list renders BELOW the row. -->
					{@render turnMeta(turn.id, buildTurnMeta(turn.rendering, turn.provenance?.count ?? null))}
					{#if turn.provenance}
						{@render evidenceList(turn.id, turn.provenance)}
					{/if}
				{:else if turn.rendering.kind === 'streaming'}
					<!-- The spine's live turn (plan 25 §4): the meta row (the sources
					     chip, until the final lands the verdict tokens beside it) is
					     already visible, and the text grows under the rAF flush. The
					     text node is the ONLY thing a delta moves — the transcript
					     list is never re-mapped per delta. The row is the SAME
					     compiled body the generated arm renders, with its `min-h`
					     reserved so the final's verdict tokens never shift the
					     layout. -->
					{@render turnMeta(turn.id, buildTurnMeta(turn.rendering, turn.provenance?.count ?? null))}
					{#if turn.provenance}
						{@render evidenceList(turn.id, turn.provenance)}
					{/if}
					<div data-testid="chat-stream-text">
						<Markdown md={turn.rendering.text} streaming={true} />
					</div>
				{:else if turn.rendering.kind === 'stream_failed'}
					<!-- The NAMED end: partial text first (evidence is kept, never
					     dropped because the turn failed after it), then the one-line
					     sentence for the code — on the TURN, never the banner. -->
					{#if turn.rendering.partial.length > 0}
						<Markdown md={turn.rendering.partial} />
					{/if}
					{#if turn.rendering.code === 'conversation_does_not_fit' && cloud.asks && turn.id === turns.at(-1)?.id}
						{@const { query } = turn.rendering}
						<CloudQuestion allowed={() => sendAgain(turn, query)} disabled={streamPhase !== 'idle'} />
					{:else}
						<p
							role="status"
							class="text-xs text-muted-foreground"
							data-testid="chat-stream-failed"
							data-code={streamFailureToken(turn.rendering.code)}
						>
							{streamFailureSentence(turn.rendering)}
						</p>
					{/if}
				{:else if turn.rendering.kind === 'absent'}
					<!-- An ABSENCE: the search ran and the store holds nothing. -->
					<p data-testid="chat-absent" class="text-sm">
						{m['chat.absent.body']()}
						<span class="text-muted-foreground">{m['chat.searched']({ query: turn.rendering.searched })}</span>
					</p>
				{:else if turn.rendering.kind === 'abstained'}
					<!-- An ABSTENTION: an ANSWER, not an error. Plan 06 §3 calls
					     this the product's sharpest behaviour, so it is styled as
					     a result and offers the next action. -->
					<div data-testid="chat-abstained" class="grid gap-1 text-sm">
						<p class="font-semibold">{m['chat.abstained.title']()}</p>
						<p class="text-muted-foreground">{m['chat.searched']({ query: turn.rendering.searched })}</p>
						<p class="text-xs text-muted-foreground">{m['chat.abstained.next']()}</p>
					</div>
				{:else if turn.rendering.kind === 'refused'}
					<!-- A REFUSAL: named as one, with the status, and never phrased
					     as an absence. It does not say how many rows exist. -->
					<p data-testid="chat-refused" role="status" class="text-sm">
						{m['chat.refused.body']({ status: turn.rendering.status })}
					</p>
				{:else if turn.rendering.kind === 'unreachable'}
					<p data-testid="chat-unreachable" role="status" class="text-sm">
						{m['chat.unreachable.body']({ detail: turn.rendering.detail })}
					</p>
				{:else if turn.rendering.kind === 'contract_violation'}
					<p data-testid="chat-violation" role="alert" class="text-sm">
						{m['chat.violation.body']({ detail: turn.rendering.detail })}
					</p>
				{/if}
				{#if turn.at !== undefined && turn.coding === undefined}
					{#if turn.rendering.kind === 'generated'}
						<AnswerActions
							answer={isUnbacked(turn.rendering.support, turn.rendering.carried)
								? m['chat.answer.abstained_title']()
								: turn.rendering.answer}
							at={turn.at}
							{now}
							pinned={isPinned(currentActiveKey(), turn.seq ?? null)}
							onpin={() => withSeq(turn, (session, seq) => (togglePin(session, seq), true))}
							onbranch={() => withSeq(turn, branch)}
							onaside={(words) => withSeq(turn, async (session, seq) => {
								const key = await copyChat(session, seq);
								if (key !== null) openSideChat(key, words);
								return key !== null;
							})}
						/>
					{:else if turn.rendering.kind === 'answered'}
						<AnswerActions
							answer={turn.rendering.passages.map((passage) => passage.text).join('\n\n')}
							at={turn.at}
							{now}
						/>
					{/if}
				{/if}
				</div>
			</article>
		{/each}
	</div>

	<!-- UI1 S2 — the ONE meta row's compiled body, shared by every arm that
	     shows one (generated · streaming · answered): verdict dot + sentence,
	     tier word, the verdict's counts, the recalled count, and the sources
	     chip, all in one 11px muted line whose `min-h` is reserved so the
	     final's arriving tokens never shift the layout. THE CONTRACT (the
	     e2e lane is the judge): `chat-tier` keeps the RAW tier word in its
	     textContent (a `pcc` turn shows its whole sentence, raw word included,
	     because leaving the device is not a hover-only fact); `chat-support` keeps `data-support` + the full sentence
	     as visible text AND `title`; the dot is aria-hidden decoration
	     (falsifier F3: the sentence carries the meaning). -->
	{#snippet turnMeta(turnId: number, tokens: readonly TurnMetaToken[])}
		<div
			class="flex min-h-5 flex-wrap items-center gap-x-3 gap-y-1 pt-1 text-[11px] leading-none text-muted-foreground"
			data-testid="chat-meta"
		>
			{#each tokens as token (token.kind)}
				{#if token.kind === 'verdict'}
					<span class="inline-flex items-center gap-1.5">
						<span class="size-1.5 shrink-0 rounded-full {metaDotClass(token.support)}" aria-hidden="true"></span>
						<span
							role="status"
							data-testid="chat-support"
							data-support={token.support}
							title={supportSentence(token.support)}
						>{supportSentence(token.support)}</span
						>
					</span>
				{:else if token.kind === 'tier'}
					<span
						data-testid="chat-tier"
						data-tier={token.tier}
						title={tierSentence(token.tier)}
						>{tierShown(token.tier)}</span
					>
				{:else if token.kind === 'counts'}
					<span
						data-testid="chat-support-counts"
						title={countsSentence(token)}
							>{countsSentence(token)}</span
					>
				{:else if token.kind === 'recalled'}
					<span data-testid="chat-recalled" title={recalledSentence(token)}
						>{recalledSentence(token)}</span
					>
				{:else if token.kind === 'sources'}
					{@render evidenceChip(turnId, token.count)}
				{/if}
			{/each}
		</div>
	{/snippet}

	<!-- The sources chip — the disclosure BUTTON re-homed INTO the row
	     (the `evidenceDisclosure` snippet's own control, unchanged in
	     contract: a real disclosure control in the tab order, operable by
	     keyboard, carrying aria-expanded and aria-controls for the list
	     that renders beside the row when opened). -->
	{#snippet evidenceChip(turnId: number, count: number)}
		<Button
			type="button"
			variant="ghost"
			size="sm"
			class="h-auto min-h-6 w-fit gap-1 px-1.5 py-0 text-[11px] leading-none"
			data-testid="chat-evidence"
			aria-expanded={evidenceIsOpen(turnId)}
			aria-controls="chat-evidence-list-{turnId}"
			onclick={() => toggleEvidence(turnId)}
		>
			{#if evidenceIsOpen(turnId)}
				{m['chat.evidence.collapse']()}
			{:else}
				{m['chat.evidence.count']({ count })}
				<span class="sr-only">. {m['chat.evidence.expand']()}</span>
			{/if}
		</Button>
	{/snippet}

	<!-- M3-d — the citations list, as ONE snippet for BOTH arms that carry
	     grounding without the answered arm's per-citation affordances (the
	     generated turn of record and the streaming turn in flight): one
	     compiled body, not two. The streaming citations carry no passage
	     body (the grounding event carries ids, not text), so the text line
	     renders only when there is text to render — the same shape replay
	     shows. -->
	{#snippet evidenceList(turnId: number, block: ProvenanceBlock)}
		{#if evidenceIsOpen(turnId)}
			<ul class="grid gap-3" id="chat-evidence-list-{turnId}">
			{#each block.citations as citation (citation.id)}
				<li class="grid gap-1 text-sm" data-testid="chat-citation">
					<span class="font-medium">
						{citation.title.kind === 'present' ? citation.title.value : m['chat.untitled']()}
					</span>
					{#if citation.text.length > 0}
						<span class="text-muted-foreground">{citation.text}</span>
					{/if}
					<span
						data-historical={citation.validity.historical}
						class="text-xs text-muted-foreground"
					>
						{citation.validity.summary}
					</span>
					{#if citation.trust !== null}
						<span data-trust={citation.trust} class="text-xs text-muted-foreground"
							>{trustSentence(citation.trust)}</span
						>
					{/if}
					{#if citation.flagged}
						<span class="text-xs text-destructive">{m['chat.quarantined']()}</span>
					{/if}
				</li>
			{/each}
			</ul>
		{/if}
	{/snippet}

	<!-- M3-b — the fault banner: the ONE interrupt plan 21 §1 allows. It
	     renders only when a wire fault was CLASSIFIED (silent while green is
	     structural — no node, not a hidden one), it names the fault's own
	     sentence via `wireFaultMessage` (never a generic "something went
	     wrong"), and its Restart re-runs the existing gate flow. A refusal
	     never reaches here: it is the kernel speaking, not the wire failing. -->
	{#if bannerFault !== null}
		<div
			role="alert"
			data-testid="chat-fault-banner"
			data-fault={bannerFault}
			class="grid gap-2 rounded-lg border border-destructive/60 p-3"
		>
			<p class="text-sm">{wireFaultMessage(bannerFault)}</p>
			{#if inTauri()}
				<Button
					type="button"
					size="sm"
					class="w-fit"
					data-testid="chat-fault-restart"
					disabled={restarting || healInFlight()}
					onclick={() => void restartKernel()}
				>
					{healInFlight()
						? m['chat.status.healing']()
						: restarting
							? m['chat.status.restarting']()
							: m['chat.status.restart']()}
				</Button>
			{/if}
		</div>
	{/if}

	<!-- The composer (plan 02 §3): the textarea grows with the draft and
	     ⌘⏎ sends. UI1 S3: while the canvas is EMPTY the composer FLOATS —
	     centered, unstuck, the greeting's quiet companion; at the first
	     turn it DOCKS sticky to the foot, where it stays for the whole
	     conversation. Its bar blurs what scrolls beneath it: the window
	     background is translucent glass on macOS, and a see-through
	     composer read the transcript's lines through the input (measured
	     on the built app). -->
	<form
		class="grid gap-2 pt-3 {turns.length === 0
			? 'mx-auto w-full max-w-xl pb-2'
			: 'sticky bottom-0 mt-auto bg-background/90 backdrop-blur-xl'}"
		onsubmit={(event) => {
			event.preventDefault();
			void send();
		}}
	>
		<label class="sr-only" for="chat-composer">{m['chat.composer.label']()}</label>
		<div
			class="flex items-end gap-2 rounded-2xl border border-border bg-surface p-2 shadow-xs focus-within:border-ring"
		>
			<Textarea
				id="chat-composer"
				ref={composerEl}
				bind:value={composer}
				onkeydown={onKeydown}
				placeholder={talkHint ?? m['chat.composer.placeholder']()}
				rows={2}
				class="min-h-0 resize-none border-0 bg-transparent pb-4 shadow-none focus-visible:ring-0 dark:bg-transparent"
				aria-describedby="composer-hint"
				data-testid="chat-composer"
			/>
			<!-- UI1 S4/S5 + UI2 S2 — the on-device posture as the interface's own
			     mark: the lock badge in the card's right cluster. The badge states
			     ONE true thing — answers are generated on this machine unless a
			     conversation outgrows it, and then Apple's servers may get the
			     question and its passages — and carries NO model id: /stats's `model` names the retrieval embedder, not the
			     writing tier, and a wrong name is worse than none (UI2 S2's law;
			     the fuller fix, an additive `chat_model` on /stats, is Tier C).
			     The glyphs carry their sentences in `title` AND `aria-label`
			     (the round's glyph law); the tooltip is the honest posture
			     sentence, no marketing. NOT a fake affordance — it states a
			     fact, it is not a picker. -->
			<span
				class="mb-1 hidden shrink-0 items-center gap-1 text-[11px] leading-none text-muted-foreground sm:inline-flex"
				data-testid="composer-posture"
				title={m['chat.badge.ondevice.tip']()}
				aria-label={m['chat.badge.ondevice.tip']()}
			>
				<LockIcon aria-hidden="true" class="size-3" />
				<span>{m['chat.badge.ondevice']()}</span>
			</span>
			{#if terminal.entries.length > 0}
				<Button
					type="button"
					variant={terminalShown() ? 'secondary' : 'ghost'}
					size="icon-sm"
					class="shrink-0 rounded-full"
					aria-label={m['term.title']()}
					title={m['term.title']()}
					aria-expanded={terminalShown()}
					aria-controls="terminal-pane"
					data-testid="terminal-toggle"
					onclick={() => showTerminal(!terminalShown())}
				>
					<TerminalIcon aria-hidden="true" />
				</Button>
			{/if}
			{#if canDictate}
				<!-- The system's own Dictation, typed into the composer: macOS
				     listens and draws its microphone, the app never records. -->
				<Button
					type="button"
					variant="ghost"
					size="icon-sm"
					class="shrink-0 rounded-full"
					aria-label={m['chat.dictate']()}
					title={m['chat.dictate']()}
					data-testid="chat-dictate"
					onclick={() => {
						document.getElementById('chat-composer')?.focus();
						void native('dictation', { start: true });
					}}
				>
					<MicrophoneIcon aria-hidden="true" />
				</Button>
			{/if}
			{#if canTalk}
				<!-- Talk: the Mac listens on the device, the words are asked
				     here, and the answer is read aloud; then it listens again. -->
				<Button
					type="button"
					variant={talk.phase === 'off' ? 'ghost' : 'default'}
					size="icon-sm"
					class="shrink-0 rounded-full"
					aria-label={talk.phase === 'off' ? m['chat.talk']() : m['chat.talk.end']()}
					title={talk.phase === 'off' ? m['chat.talk']() : m['chat.talk.end']()}
					aria-pressed={talk.phase !== 'off'}
					data-testid="chat-talk"
					onclick={toggleTalk}
				>
					<TalkIcon aria-hidden="true" class={talk.phase === 'listening' ? 'animate-pulse' : ''} />
				</Button>
			{/if}
			{#if streamPhase === 'streaming'}
				<!-- Stop replaces Send while the answer streams (plan 25 §4). It
				     is a plain button — the form's submit must not fire — and its
				     abort is the user's only early exit: no watchdog exists. -->
				<Button
					type="button"
					size="icon-sm"
					class="shrink-0 rounded-full"
					variant="outline"
					aria-label={m['chat.stop']()}
					data-testid="chat-stop"
					onclick={stop}
				>
					<SquareIcon aria-hidden="true" />
				</Button>
			{:else}
				<Button
					type="submit"
					size="icon-sm"
					class="shrink-0 rounded-full"
					disabled={streamPhase !== 'idle' || composer.trim().length === 0}
					aria-label={m['chat.send']()}
					data-testid="chat-send"
				>
					<ArrowUpIcon aria-hidden="true" />
				</Button>
			{/if}
		</div>
		<!-- UI1 S4 — the permanent hint row is GONE from the canvas: the
		     shortcut sentence is still CONSUMED (keyboard users keep the
		     discovery) as an sr-only description bound to the textarea
			     through aria-describedby — the key stays live in all five
			     catalogs, the row dies. -->
		<span id="composer-hint" class="sr-only">{m['chat.composer.hint']()}</span>
		<JobStatus />
		<!-- What Talk hears, for a screen reader; the placeholder shows it. -->
		<span class="sr-only" aria-live="polite">{talkHint ?? ''}</span>
		{#if talk.failure !== null}
			<p class="px-2 text-xs text-muted-foreground" role="status" data-testid="chat-talk-failure">
				{m[`chat.talk.failed.${talk.failure}`]()}
			</p>
		{/if}
	</form>

	<!-- plan 05 — ADD FROM THIS CHAT: the session footer's one act. It
	     appears only when a conversation exists (nothing to file from an
	     empty one), rides the composer's own quiet row, and files NOTHING:
	     the first message rides the draft handoff to the Today page, whose
	     composer opens prefilled, editable, never auto-submitted
	     (decision 9). The icon is the Today surface's own mark; the sentence
	     names the destination, not the mechanism. -->
	{#if turns.length > 0 && streamPhase === 'idle'}
		<div class="flex justify-start pb-2">
			<Button
				type="button"
				size="sm"
				variant="ghost"
				class="text-muted-foreground"
				onclick={addToToday}
				data-testid="chat-add-to-today"
			>
				<CalendarCheckIcon aria-hidden="true" class="mr-1 size-3.5" />
				{m['today.add_from_chat']()}
			</Button>
		</div>
	{/if}
</div>