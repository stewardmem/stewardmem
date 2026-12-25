<script lang="ts">
	// The recall-trace REPLAY view (M2-S3): the structured, Dioxus-parity
	// rendering of GET /recall/{trace_id}/trace — the stored decision path
	// (decision, actor, query hash, applied scope, domains searched, per-hit
	// injection details). The wire shape is free-form JSON, so the page
	// parses it CLOSED via parseRecallTrace (src/lib/trace.ts): a field is
	// rendered from an exactly-typed, invisibility-stripped value or it is
	// the honest `—` absence — nothing invented. The EXPORT is the evidence
	// door (Art. 22/ADMT transparency: render + verbatim export only, no
	// legal claims): it downloads the EXACT response bytes as
	// trace-{id}.json (the captured raw text; the typed parse's stringify is
	// the disclosed fallback). The raw form (data-testid="trace-json") stays
	// alongside. The stored query_hash is a hash — never raw query text (the
	// kernel's law); the kernel additionally sanitizes stored-trace strings
	// server-side — the client-side strip is defense in depth.
	import { m } from '$paraglide/messages.js';
	import { page } from '$app/state';
	import { client, captureNextRawText } from '#lib/api/client.js';
	import { parseRecallTrace, type RecallTraceView } from '#lib/trace.js';
	import { sanitizeTemplateText } from '#lib/sanitize.js';
	import BackButton from '#lib/components/BackButton.svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import { Alert } from '#lib/components/ui/alert/index.js';
	import { Skeleton } from '#lib/components/ui/skeleton/index.js';

	let view = $state<RecallTraceView | null>(null);
	let rawText = $state<string | null>(null);
	let rawJson = $state<unknown>(null);
	let notFound = $state(false);
	let failed = $state(false);
	let loading = $state(true);

	function exportTrace(): void {
		if (view === null || rawJson === null) return;
		// The byte law: the captured wire text verbatim; the fallback is the
		// same response re-serialized (everything preserved, disclosed) —
		// never a view-shaped reconstruction.
		const bytes = rawText ?? JSON.stringify(rawJson);
		const blob = new Blob([bytes], { type: 'application/json' });
		const url = URL.createObjectURL(blob);
		const a = document.createElement('a');
		a.href = url;
		a.download = `trace-${Number(page.params['trace_id'])}.json`;
		a.click();
		URL.revokeObjectURL(url);
	}

	$effect(() => {
		const raw = page.params['trace_id'];
		const id = Number(raw);
		if (raw === undefined || !Number.isInteger(id) || id < 0) {
			notFound = true;
			loading = false;
			return;
		}
		void (async () => {
			loading = true;
			notFound = false;
			failed = false;
			view = null;
			rawText = null;
			rawJson = null;
			try {
				// The capture is bound to THIS read's path: the frame's own reads
				// share the client and may answer first.
				captureNextRawText(`/recall/${id}/trace`, (text) => {
					rawText = text;
				});
				const { data, error, response } = await client.GET('/recall/{trace_id}/trace', {
					params: { path: { trace_id: id } }
				});
				if (response?.status === 404) {
					notFound = true;
				} else if (error !== undefined || data === undefined) {
					failed = true;
				} else {
					rawJson = data;
					view = parseRecallTrace(data);
				}
			} catch {
				failed = true;
			} finally {
				loading = false;
			}
		})();
	});

	function orDash(value: string | null): string {
		return value === null || value.length === 0 ? '—' : value;
	}

	function listOrDash(value: string[] | null): string {
		return value === null ? '—' : sanitizeTemplateText(value.join(', '));
	}
</script>

<div class="grid gap-4">
	<div class="sm:pt-2">
		<BackButton label={m["common.back"]()} onclick={() => history.back()} />
		<h1 class="mb-1">{m["recall.trace.title"]()}</h1>
		<p class="text-muted-foreground">
			{m["recall.trace.subtitle"]({ id: page.params['trace_id'] ?? '' })}
		</p>
	</div>

	{#if loading}
		<div aria-busy="true" data-testid="trace-loading">
			<span class="sr-only" role="status">{m["common.loading"]()}</span>
			<div class="space-y-3" aria-hidden="true">
				<Skeleton class="h-4 w-1/3" />
				<Skeleton class="h-4 w-2/3" />
				<Skeleton class="h-4 w-1/2" />
			</div>
		</div>
	{:else if notFound}
		<Alert role="status" data-testid="trace-not-found">{m["recall.trace.not_found"]()}</Alert>
	{:else if failed}
		<Alert variant="destructive" role="alert">{m["recall.trace.error"]()}</Alert>
	{:else if view !== null}
		<div class="grid gap-4" data-testid="trace-view">
			<div class="rounded-lg border p-4">
				<dl class="grid grid-cols-[auto_1fr] gap-x-4 gap-y-1 text-sm">
					<dt class="text-muted-foreground">{m["recall.trace.fields.query_hash"]()}</dt>
					<dd class="font-mono break-all" data-testid="trace-field-query-hash">
						{orDash(view.query_hash)}
					</dd>
					<dt class="text-muted-foreground">{m["recall.trace.fields.decision"]()}</dt>
					<dd class="font-mono" data-testid="trace-field-decision">{orDash(view.decision)}</dd>
					<dt class="text-muted-foreground">{m["recall.trace.fields.actor"]()}</dt>
					<dd class="font-mono" data-testid="trace-field-actor">{orDash(view.actor)}</dd>
					<dt class="text-muted-foreground">{m["recall.trace.fields.scope"]()}</dt>
					<dd data-testid="trace-field-scope">{listOrDash(view.scope)}</dd>
					<dt class="text-muted-foreground">{m["recall.trace.fields.domains"]()}</dt>
					<dd data-testid="trace-field-domains">{listOrDash(view.domains_searched)}</dd>
				</dl>
			</div>

			{#if view.hits !== null && view.hits.length > 0}
				<div class="overflow-x-auto rounded-lg border" data-testid="trace-hits-table">
					<table class="w-full text-sm">
						<thead>
							<tr class="border-b text-xs text-muted-foreground">
								<th class="px-3 py-2 text-start">ID</th>
								<th class="px-3 py-2 text-start">{m["recall.trace.hits.score"]()}</th>
								<th class="px-3 py-2 text-start">{m["recall.trace.hits.source"]()}</th>
								<th class="px-3 py-2 text-start">{m["recall.trace.hits.relevance"]()}</th>
								<th class="px-3 py-2 text-start">{m["recall.trace.hits.assertion_kind"]()}</th>
								<th class="px-3 py-2 text-start">{m["recall.trace.hits.decayed"]()}</th>
							</tr>
						</thead>
						<tbody>
							{#each view.hits as hit, i (i)}
								<tr class="border-b last:border-b-0" data-testid="trace-hit-row">
									<td class="px-3 py-2 font-mono tabular-nums">{orDash(hit.id)}</td>
									<td class="px-3 py-2 font-mono tabular-nums">{orDash(hit.score)}</td>
									<td class="px-3 py-2">{orDash(hit.source)}</td>
									<td class="px-3 py-2">{orDash(hit.relevance)}</td>
									<td class="px-3 py-2">{orDash(hit.assertion_kind)}</td>
									<td class="px-3 py-2">
										{hit.decayed === true ? m["recall.trace.decayed_marker"]() : '—'}
									</td>
								</tr>
							{/each}
						</tbody>
					</table>
				</div>
			{/if}

			<div class="flex items-center gap-3">
				<Button variant="outline" size="sm" onclick={exportTrace} data-testid="trace-export">
					{m["recall.trace.export"]()}
				</Button>
				<pre
					data-testid="trace-json"
					class="min-w-0 flex-1 overflow-x-auto rounded-lg border p-4 text-xs leading-relaxed"
					role="figure"
					aria-label={m["recall.trace.title"]()}>{rawJson === null
						? ''
						: JSON.stringify(rawJson, null, 2)}</pre
				>
			</div>
		</div>
	{/if}
</div>
