<script lang="ts">
	// The retrieval model's download surface (the operator's UX call,
	// 2026-10-30: "I want to see the download embedding model (name of the
	// model)"). BIND-FIRST (the S-4 clean-machine finding): the kernel binds
	// and serves WHILE the first-run HuggingFace download runs in a
	// background thread — so this section names the posture truthfully:
	// `unknown` until the kernel has answered, `loading` (the one-time fetch,
	// with the model's name), `ready`, or `failed` (with the named error). The
	// READ lives in `#lib/api/kernel-facts.ts` (the route-parity law:
	// typed-wire reads belong to api modules); the poll runs ONLY until
	// ready/failed, at a 1.5 s cadence, never a standing request.
	import { m } from '$paraglide/messages.js';
	import { fetchModelState, type ModelStateRead } from '#lib/api/kernel-facts.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import { searchModel } from '#lib/shell/search-model.svelte.js';
	import { onMount, untrack } from 'svelte';

	let modelId = $state<string | null>(null);
	let modelPosture = $state<ModelStateRead['state']>('unknown');
	let modelError = $state<string | null>(null);
	let polls = 0;

	onMount(() => {
		void searchModel.look();
		return () => {
			polls += 1;
		};
	});

	$effect(() => {
		void searchModel.starts;
		untrack(() => void poll());
	});

	async function poll(): Promise<void> {
		const mine = ++polls;
		modelPosture = 'unknown';
		modelError = null;
		while (mine === polls) {
			const read = await fetchModelState();
			if (mine !== polls) return;
			modelId = read.model ?? modelId;
			if (read.state !== 'unknown') modelPosture = read.state;
			if (read.state === 'ready' || read.state === 'failed') {
				modelError = read.error;
				return; // terminal state — the poll stops
			}
			await new Promise((r) => setTimeout(r, 1500));
		}
	}

	let withheld = $derived(modelError?.includes('model_download_not_allowed') === true);
	let ours = $derived(searchModel.status?.owned === true);
</script>

<div class="grid gap-2">
	<h3 class="text-sm font-semibold">{m['settings.model.heading']()}</h3>
	<p class="flex items-center gap-2 text-sm" data-testid="settings-model-state">
		{#if modelPosture === 'unknown' || modelPosture === 'loading'}
			<span
				class="inline-block size-3 shrink-0 animate-spin rounded-full border-2 border-muted-foreground/30 border-t-foreground"
				aria-hidden="true"></span>
			{#if modelPosture === 'loading'}
				{m['settings.model.loading']({ model: modelId ?? m['settings.model.fallback_name']() })}
			{:else}
				{m['gate.checking']()}
			{/if}
		{:else if modelPosture === 'ready'}
			<span class="inline-block size-2 shrink-0 rounded-full bg-ok" aria-hidden="true"></span>
			{m['settings.model.ready']({ model: modelId ?? m['settings.model.fallback_name']() })}
		{:else}
			<span class="inline-block size-2 shrink-0 rounded-full bg-destructive" aria-hidden="true"></span>
			{#if withheld}
				{m['settings.model.withheld']()}
			{:else if ours}
				{m['search.ask.failed']()}
			{:else}
				{m['settings.model.failed']()}
			{/if}
		{/if}
	</p>
	{#if modelPosture === 'ready'}
		<p class="text-xs text-muted-foreground">{m['settings.model.hint']()}</p>
	{/if}
	{#if modelPosture === 'failed' && ours}
		<p class="text-xs text-muted-foreground" data-testid="settings-model-terms">{searchModel.terms}</p>
		<Button
			variant="outline"
			class="justify-self-start"
			data-testid="settings-model-download"
			disabled={searchModel.busy}
			onclick={() => void searchModel.download()}
		>
			{m['search.ask.yes']()}
		</Button>
	{/if}
	{#if modelPosture === 'failed' && modelError && !withheld}
		<p class="text-xs text-destructive" role="alert">{modelError}</p>
	{/if}
</div>
