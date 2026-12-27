<script lang="ts">
	// III-6, AS AMENDED (the approve-action round, C2 G-6): the human review
	// queue — DISPLAY for everyone; APPROVE for the authorized, digest-bound,
	// audited. No reject, no edit, and no other code path that posts a
	// decision.
	//
	// The amendment is an ACT, not a drift, and it is SCOPED: the review
	// queue renders for a caller whose `GET /proposals` returned 200, and
	// each live row carries an approve affordance whose call rides the row's
	// DISPLAYED `content_digest` — the kernel re-derives that digest from the
	// stored row and refuses the decision on drift, so the approval binds to
	// the bytes the reviewer actually saw. The kernel's role gates decide who
	// gets here at all: a 403 caller sees the refusal, never a queue, and
	// never an affordance.
	//
	// What did NOT move: the four states are DISTINCT and never share a
	// rendering —
	//   live    — the kernel answered with a queue (the only state with the
	//             affordance: no displayed digest, no approve)
	//   empty   — the kernel said the queue is empty (a FACT)
	//   offline — the kernel could not be reached; the last-known METADATA
	//             is shown with its age (a NAMED state, never an empty
	//             queue) — metadata only, so no affordance can render here
	//   refused — the kernel refused (a REFUSAL with its reason, never an
	//             empty queue)
	// The write verbs other than approve stay behind the kernel's
	// `reject`/`edit` roles — this surface has no path for them.
	import { onMount, tick } from 'svelte';
	import { m } from '$paraglide/messages.js';
	import { wireFaultMessage } from '#lib/api/wire-fault.js';
	import type { WireFault } from '#lib/api/client.js';
	import { approveProposal, type ApproveOutcome } from '#lib/api/approve.js';
	import { onKernelNews } from '#lib/shell/kernel-news.svelte.js';
	import { queueChanged } from '#lib/shell/queue-news.svelte.js';
	import { notReady } from '#lib/shell/search-model.svelte.js';
	import { fetchPendingQueue } from '#lib/queue/client.js';
	import {
		queueAgeAmount,
		queueAgeMinutes,
		queueAgeUnit,
		queueScoreLabel,
		queueTimeLabel,
		readQueueCache,
		savedThroughSiri,
		toDisplayRow,
		toQueueMetadata,
		writeQueueCache,
		type QueueCache,
		type QueueDisplayRow,
		type DerivedFrom
	} from '#lib/queue/model.js';
	import { Alert } from '#lib/components/ui/alert/index.js';
	import { Badge } from '#lib/components/ui/badge/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import { Skeleton } from '#lib/components/ui/skeleton/index.js';

	type View =
		| { kind: 'loading' }
		| { kind: 'live'; rows: readonly QueueDisplayRow[] }
		| { kind: 'empty' }
		| { kind: 'offline'; cached: QueueCache | null; rows: readonly QueueDisplayRow[] }
		| { kind: 'refused'; status: number | null; fault: WireFault }
		| { kind: 'malformed' };

	// The approve affordance's per-row state: the row being decided, and the
	// outcome once the kernel answered. The outcome is RENDERED — an approval
	// is an audited act, and the surface shows the receipt (the humanGated
	// law: a decision the surface carries is a decision the surface shows).
	type ApproveState =
		| { readonly id: number; readonly digest: string; readonly phase: 'busy' }
		| {
				readonly id: number;
				readonly digest: string;
				readonly phase: 'done';
				readonly outcome: ApproveOutcome;
		  };

	// The provenance marker's labels (v1.32.34): the approver SEES who wrote
	// the text at decision time — the marker is kernel-stamped (the wire
	// cannot set it), so this badge states the calling context, never a
	// caller's claim. It informs the decision; it never gates it.
	const provenanceLabel: Record<DerivedFrom, () => string> = {
		operator: () => m['review.provenance.operator'](),
		agent: () => m['review.provenance.agent'](),
		watch: () => m['review.provenance.watch'](),
		legacy: () => m['review.provenance.legacy']()
	};

	const CONFLICT = 'conflict';
	const refusedBecause = new Map([
		['kcs_article_quarantined', m['review.approve.held']],
		['kcs_translation_quarantined', m['review.approve.held']],
		['kcs_article_superseded', m['review.approve.replaced']],
		['kcs_article_expired', m['review.approve.expired']],
		['quorum_same_principal', m['review.approve.second']]
	]);

	let view = $state<View>({ kind: 'loading' });
	let approveState = $state<ApproveState | null>(null);
	let list = $state<HTMLElement | null>(null);
	let generation = 0;
	let renewed: number | null = null;

	const afterwards = $derived.by(() => {
		if (approveState?.phase !== 'done') return null;
		const { id, outcome } = approveState;
		if (view.kind === 'live' && view.rows.some((row) => row.id === id)) return null;
		if (outcome.kind === 'approved') return outcome.current ? null : approveOutcomeMessage(outcome);
		const read = view.kind === 'live' || view.kind === 'empty';
		if (outcome.kind === 'awaitsSecond') return read ? null : approveOutcomeMessage(outcome);
		const refused = outcome.kind === 'refused' ? outcome.status : null;
		if (read && (outcome.kind === 'drift' || refused === 404 || refused === 409)) {
			return m['review.approve.decided']();
		}
		return refused === null ? null : approveOutcomeMessage(outcome);
	});

	function waiting(count: number): string {
		return count === 1 ? m['review.count_one']() : m['review.count']({ count });
	}

	function ageLabel(cachedAt: number): string {
		const minutes = queueAgeMinutes(cachedAt, Math.floor(Date.now() / 1000));
		if (minutes < 1) return m['review.age.now']();
		const amount = queueAgeAmount(minutes);
		const unit = queueAgeUnit(minutes);
		if (unit === 'hours') return m['review.age.hours']({ count: amount });
		if (unit === 'days') return m['review.age.days']({ count: amount });
		return m['review.age.minutes']({ count: amount });
	}

	function refusalMessage(status: number | null, fault: WireFault): string {
		if (status === 401) return m['review.refused.unauthorized']();
		if (status === 403) return m['review.refused.forbidden']();
		if (status !== null) return m['review.refused.status']({ status: String(status) });
		return wireFaultMessage(fault);
	}

	function approveOutcomeMessage(outcome: ApproveOutcome): string {
		switch (outcome.kind) {
			case 'approved':
				return outcome.current ? m['review.approve.done']() : m['review.approve.inactive']();
			case 'awaitsSecond':
				return m['review.approve.second']();
			case 'drift':
				return m['review.approve.drift']();
			case 'notReady':
				return notReady();
			case 'refused':
				return outcome.status !== null
					? (refusedBecause.get(outcome.code)?.() ??
							m['review.approve.refused']({ status: `${outcome.status} ${outcome.code}`.trim() }))
					: wireFaultMessage(outcome.fault);
			case 'offline':
				return m['review.approve.offline']();
			case 'malformed':
				return m['review.approve.malformed']();
		}
	}

	// THE DIGEST IS THE CALL. The affordance exists only on a row that
	// carries the digest the kernel rendered beside the content; the call
	// passes exactly that value, and the kernel binds the decision to it.
	async function approve(row: QueueDisplayRow): Promise<void> {
		if (row.contentDigest === null || approveState?.phase === 'busy') return;
		generation += 1;
		const { id, contentDigest: digest } = row;
		approveState = { id, digest, phase: 'busy' };
		const outcome = await approveProposal(id, digest);
		approveState = { id, digest, phase: 'done', outcome };
		// Re-read so the render is the kernel's fact, not an optimistic local
		// one. The receipt stays until the re-read replaces the list.
		const moved = outcome.kind === 'drift' || (outcome.kind === 'refused' && outcome.code === CONFLICT);
		renewed = moved ? id : null;
		queueChanged();
	}

	async function follow(): Promise<void> {
		const current = ++generation;
		const anew = renewed;
		renewed = null;
		const read = await fetchPendingQueue();
		if (current !== generation || (read.kind === 'offline' && view.kind === 'live')) return;
		const shown = view.kind === 'live' ? view.rows.filter((row) => row.id !== anew) : [];
		await inPlace(() => show(read, shown));
	}

	async function inPlace(change: () => void): Promise<void> {
		const column = list?.closest('[data-slot="scroll-column"]') ?? null;
		const edge = column?.getBoundingClientRect().top ?? 0;
		const seen = [...(list?.children ?? [])]
			.map((row) => ({ row, box: row.getBoundingClientRect() }))
			.filter(({ box }) => box.bottom > edge);
		change();
		await tick();
		const kept = seen.find(({ row }) => row.isConnected);
		if (column === null || column.scrollTop === 0 || kept === undefined) return;
		column.scrollTop += kept.row.getBoundingClientRect().top - kept.box.top;
	}

	async function load(): Promise<void> {
		const current = ++generation;
		view = { kind: 'loading' };
		const read = await fetchPendingQueue();
		if (current === generation) show(read);
	}

	function show(
		read: Awaited<ReturnType<typeof fetchPendingQueue>>,
		shown: readonly QueueDisplayRow[] = []
	): void {
		if (read.kind === 'ok') {
			if (read.rows.length === 0) {
				// The kernel SAID the queue is empty. That is a fact, and it is
				// not the same fact as "the kernel could not be reached".
				view = { kind: 'empty' };
				writeQueueCache([], Math.floor(Date.now() / 1000));
				return;
			}
			// The cache holds the METADATA and nothing else: the projection
			// below is typed so that it cannot carry the proposal text.
			writeQueueCache(
				read.rows.map((row) => toQueueMetadata(row)),
				Math.floor(Date.now() / 1000)
			);
			view = {
				kind: 'live',
				rows: read.rows.map((row) => {
					const before = shown.find(({ id }) => id === row.id);
					const changed = before?.contentDigest != null && before.contentDigest !== row.contentDigest;
					return changed ? before : toDisplayRow(row, row.content, row.contentDigest);
				})
			};
			return;
		}
		if (read.kind === 'offline') {
			// The OFFLINE state is NAMED and carries the age of what it shows.
			// It is never an empty queue: the distinction between "nothing is
			// waiting" and "we could not ask" is the whole point.
			const cached = readQueueCache();
			view = {
				kind: 'offline',
				cached,
				rows: (cached?.rows ?? []).map((row) => toDisplayRow(row, null, null))
			};
			return;
		}
		if (read.kind === 'refused') {
			view = { kind: 'refused', status: read.status, fault: read.fault };
			return;
		}
		view = { kind: 'malformed' };
	}

	onKernelNews(() => {
		if (approveState?.phase !== 'busy') void follow();
	});

	onMount(() => {
		void load();
		return () => {
			generation += 1;
		};
	});
</script>

{#snippet queueRows(rows: readonly QueueDisplayRow[], live: boolean)}
	<ul class="grid gap-3 [overflow-anchor:none]" bind:this={list} data-testid="review-list">
		{#each rows as row (row.id)}
			<li class="grid gap-2 rounded-lg border p-4" data-testid="review-list-row">
				<div class="flex flex-wrap items-center gap-2">
					<h2 class="text-base font-semibold" data-testid="review-row-title">
						{m['review.row.title']({ id: String(row.id) })}
					</h2>
					{#if row.screenVerdict === 'quarantine'}
						<Badge variant="outline" data-testid="review-row-quarantine">
							{m['review.row.quarantine']()}
						</Badge>
					{:else}
						<Badge variant="secondary" data-testid="review-row-clean">
							{m['review.row.clean']()}
						</Badge>
					{/if}
					<Badge variant="outline" data-testid="review-row-derived-from">
						{savedThroughSiri(row) ? m['review.provenance.surface']() : provenanceLabel[row.derivedFrom]()}
					</Badge>
					{#if row.sharedPendingCount >= 2}
						<Badge variant="outline" data-testid="review-row-shared-batch">
							{m['review.provenance.batch']({ n: String(row.sharedPendingCount) })}
						</Badge>
					{/if}
					{#if row.producerRef !== null}
						<span
							class="text-xs text-muted-foreground"
							data-testid="review-row-producer-ref"
						>
							{m['review.provenance.ref']({ ref: row.producerRef })}
						</span>
					{/if}
				</div>
				<dl class="grid gap-x-3 gap-y-1 text-sm sm:grid-cols-[10rem_1fr]">
					<dt class="text-muted-foreground">{m['review.row.kind']()}</dt>
					<dd data-testid="review-row-kind">{row.kind}</dd>
					<dt class="text-muted-foreground">{m['review.row.domain']()}</dt>
					<dd data-testid="review-row-domain">{row.domain}</dd>
					<dt class="text-muted-foreground">{m['review.row.owner']()}</dt>
					<dd data-testid="review-row-owner">{row.owner ?? m['review.value.none']()}</dd>
					<dt class="text-muted-foreground">{m['review.row.created']()}</dt>
					<dd data-testid="review-row-created">{queueTimeLabel(row.createdAt)}</dd>
					<dt class="text-muted-foreground">{m['review.row.edited']()}</dt>
					<dd data-testid="review-row-edited">
						{row.editedAt === null ? m['review.value.none']() : queueTimeLabel(row.editedAt)}
					</dd>
					<dt class="text-muted-foreground">{m['review.row.decided']()}</dt>
					<dd data-testid="review-row-decided">
						{row.decidedAt === null ? m['review.value.none']() : queueTimeLabel(row.decidedAt)}
					</dd>
					<dt class="text-muted-foreground">{m['review.row.expires']()}</dt>
					<dd data-testid="review-row-expires">{queueTimeLabel(row.expiresAt)}</dd>
					<dt class="text-muted-foreground">{m['review.row.scores']()}</dt>
					<dd data-testid="review-row-scores">
						<span data-testid="review-row-novelty">
							{m['review.row.novelty']()}: {queueScoreLabel(row.novelty)}
						</span>
						<span class="ms-3" data-testid="review-row-salience">
							{m['review.row.salience']()}: {queueScoreLabel(row.salience)}
						</span>
						<span class="ms-3" data-testid="review-row-conflict">
							{m['review.row.conflict']()}: {row.conflictWith ?? m['review.value.none']()}
						</span>
						<span class="ms-3" data-testid="review-row-authority">
							{m['review.row.authority']()}: {row.authority ?? m['review.value.none']()}
						</span>
					</dd>
				</dl>
				<div class="grid gap-1">
					<p class="text-xs font-medium text-muted-foreground">{m['review.row.content']()}</p>
					{#if row.content === null}
						<!-- The cached copy holds METADATA only, so the proposal
						     text reads as UNAVAILABLE, never as absent. -->
						<p class="text-sm" data-testid="review-row-content">
							{m['review.row.content_unavailable']()}
						</p>
					{:else}
						<p class="text-sm whitespace-pre-wrap" data-testid="review-row-content">{row.content}</p>
					{/if}
				</div>
				{#if row.contentDigest !== null}
					<div class="grid gap-1">
						<p class="text-xs font-medium text-muted-foreground">{m['review.row.digest']()}</p>
						<p class="break-all font-mono text-xs" data-testid="review-row-digest">
							{row.contentDigest}
						</p>
					</div>
				{/if}
				{#if live && row.contentDigest !== null}
					<!-- THE AFFORDANCE, AND ITS LAW: it exists only on a LIVE row
					     that carries the displayed digest — a 403 listing renders
					     the refusal (no rows at all), the offline render holds
					     metadata only (no digest), so neither can grow a button.
					     The call carries THIS row's digest; the kernel binds the
					     decision to the bytes the reviewer saw. -->
					<div class="flex items-center gap-3">
						<Button
							size="sm"
							disabled={approveState?.phase === 'busy' ||
								(approveState?.id === row.id &&
									(approveState.outcome.kind === 'approved' ||
										approveState.outcome.kind === 'awaitsSecond'))}
							onclick={(event: MouseEvent) => {
								if (event.detail < 2) void approve(row);
							}}
							data-testid="review-row-approve"
						>
							{m['review.row.approve']()}
						</Button>
						{#if approveState !== null && approveState.id === row.id}
							<p class="text-sm text-muted-foreground" data-testid="review-approve-outcome">
								{approveState.phase === 'busy'
									? m['review.approve.busy']()
									: approveOutcomeMessage(
											approveState.outcome.kind === 'refused' && approveState.digest !== row.contentDigest
												? { kind: 'drift' }
												: approveState.outcome
										)}
							</p>
						{/if}
					</div>
				{/if}
			</li>
		{/each}
	</ul>
{/snippet}

<div class="grid gap-5" data-testid="review-surface">
	<div>
		<h1>{m['review.title']()}</h1>
		<p class="text-muted-foreground">{m['review.subtitle']()}</p>
	</div>

	<p class="text-xs text-muted-foreground" data-testid="review-disclaimer">
		{m['review.disclaimer']()}
	</p>

	{#if afterwards !== null}
		<p
			role="status"
			class="sticky top-0 z-10 bg-background py-2 text-sm"
			data-testid="review-approve-outcome"
		>
			{afterwards}
		</p>
	{/if}

	{#if view.kind === 'loading'}
		<div aria-busy="true" data-testid="review-loading">
			<span class="sr-only" role="status">{m['review.loading']()}</span>
			<div class="space-y-3" aria-hidden="true">
				<Skeleton class="h-20 w-full rounded-lg" />
				<Skeleton class="h-20 w-full rounded-lg" />
				<Skeleton class="h-20 w-full rounded-lg" />
			</div>
		</div>
	{:else if view.kind === 'refused'}
		<Alert variant="destructive" role="alert" data-testid="review-refused">
			<p class="font-medium">{m['review.refused.title']()}</p>
			<p data-testid="review-refused-reason">{refusalMessage(view.status, view.fault)}</p>
		</Alert>
		<div>
			<Button variant="outline" size="sm" onclick={() => void load()} data-testid="review-retry">
				{m['review.retry']()}
			</Button>
		</div>
	{:else if view.kind === 'malformed'}
		<Alert variant="destructive" role="alert" data-testid="review-malformed">
			{m['review.malformed']()}
		</Alert>
		<div>
			<Button variant="outline" size="sm" onclick={() => void load()} data-testid="review-retry">
				{m['review.retry']()}
			</Button>
		</div>
	{:else if view.kind === 'empty'}
		<p role="status" data-testid="review-empty">{m['review.empty']()}</p>
	{:else if view.kind === 'offline'}
		<Alert role="status" data-testid="review-offline">
			<p class="font-medium">{m['review.offline.title']()}</p>
			{#if view.cached === null}
				<p data-testid="review-offline-nocache">{m['review.offline.nocache']()}</p>
			{:else}
				<p data-testid="review-offline-age">
					{m['review.offline.age']({
						when: queueTimeLabel(view.cached.cachedAt),
						age: ageLabel(view.cached.cachedAt)
					})}
				</p>
				<p data-testid="review-offline-metadata-only">{m['review.offline.metadata_only']()}</p>
			{/if}
		</Alert>
		{#if view.rows.length > 0}
			<p role="status" data-testid="review-offline-count">{waiting(view.rows.length)}</p>
			{@render queueRows(view.rows, false)}
		{/if}
	{:else}
		<p role="status" data-testid="review-count">{waiting(view.rows.length)}</p>
		{@render queueRows(view.rows, true)}
	{/if}
</div>
