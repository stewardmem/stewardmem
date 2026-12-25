<script lang="ts">
	import { m } from '$paraglide/messages.js';
	import { listGrants, type Grant } from '#lib/api/grants.js';
	import { currentCredentialEpoch } from '#lib/shell/frame.svelte.js';
	import { ask } from '#lib/shell/native.js';

	let {
		kinds,
		add,
		addLabel,
		empty,
		testid,
		count = $bindable(0)
	}: {
		kinds: readonly Grant['kind'][];
		add: 'workspace' | 'coding' | null;
		addLabel: string;
		empty: string;
		testid: string;
		count?: number;
	} = $props();

	let grants = $state<Grant[]>([]);
	let unread = $state(false);
	let busy = $state(false);
	let refusal = $state('');

	let shown = $derived(grants.filter((grant) => kinds.includes(grant.kind)));

	async function refresh() {
		const listed = await listGrants();
		unread = listed === null;
		grants = listed ?? [];
		count = shown.length;
	}

	async function guarded(act: () => Promise<unknown>) {
		if (busy) return;
		busy = true;
		refusal = '';
		try {
			await act();
			await refresh();
		} catch (error) {
			refusal = String(error);
		} finally {
			busy = false;
		}
	}

	function lightOf(grant: Grant): string {
		if (grant.light === 'reading') return m['settings.import.folders.light.reading']();
		if (grant.light === 'asking') return m['settings.import.folders.light.asking']();
		if (grant.light === 'blocked') return m['settings.import.folders.light.blocked']();
		return '';
	}

	$effect(() => {
		void currentCredentialEpoch();
		void refresh();
	});
</script>

<div class="grid gap-2">
	{#if unread}
		<p class="text-xs text-muted-foreground">{m['settings.grants.unread']()}</p>
	{:else if shown.length === 0}
		<p class="text-xs text-muted-foreground">{empty}</p>
	{:else}
		<ul class="grid gap-1 text-sm">
			{#each shown as grant (grant.id)}
				<li class="flex items-center gap-2">
					<span class="break-all">{grant.root}</span>
					{#if lightOf(grant)}
						<span class="text-xs text-muted-foreground">{lightOf(grant)}</span>
					{/if}
					<button
						type="button"
						class="ml-auto text-sm"
						disabled={busy}
						aria-label={m['settings.grants.removeNamed']({ root: grant.root })}
						onclick={() => guarded(() => ask('revoke_folder', { id: grant.id }))}
					>
						{m['settings.grants.remove']()}
					</button>
				</li>
			{/each}
		</ul>
	{/if}
	{#if add}
		<div>
			<button
				type="button"
				class="text-sm"
				disabled={busy}
				onclick={() => guarded(() => ask('pick_folder', { kind: add }))}
				data-testid="{testid}-add"
			>
				{addLabel}
			</button>
		</div>
	{/if}
	{#if refusal}
		<p class="text-sm text-destructive" data-testid="{testid}-refused">
			{m['settings.grants.refused']({ reason: refusal })}
		</p>
	{/if}
</div>
