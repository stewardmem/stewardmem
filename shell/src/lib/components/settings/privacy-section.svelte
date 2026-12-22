<script lang="ts">
	import { m } from '$paraglide/messages.js';
	import { onMount } from 'svelte';
	import GrantList from '#lib/components/settings/grant-list.svelte';
	import { buildChannel, type BuildChannel } from '#lib/api/channel.js';
	import { native } from '#lib/shell/native.js';

	type ReceiptRow = {
		process: string;
		posture: string;
		reads: string[];
		writes: string[];
		connects: string[];
		privacy_api: string[];
	};

	let channel = $state<BuildChannel | null>(null);
	let receipt = $state<ReceiptRow[]>([]);

	onMount(async () => {
		channel = await buildChannel();
		receipt = (await native<{ rows: ReceiptRow[] }>('permission_receipt'))?.rows ?? [];
	});

	const parts = (row: ReceiptRow) => [
		{ label: m['settings.privacy.receipt.reads'](), items: row.reads },
		{ label: m['settings.privacy.receipt.writes'](), items: row.writes },
		{ label: m['settings.privacy.receipt.connects'](), items: row.connects },
		{ label: m['settings.privacy.receipt.system'](), items: row.privacy_api }
	];
</script>

<div class="grid gap-2" data-testid="settings-privacy">
	<h3 class="text-sm font-semibold">{m['settings.privacy.heading']()}</h3>
	<p class="text-xs text-muted-foreground">{m['settings.privacy.hint']()}</p>
	<GrantList
		kinds={['workspace', 'export']}
		add={channel === 'direct' ? 'workspace' : null}
		addLabel={m['settings.import.folders.add']()}
		empty={m['settings.import.folders.none']()}
		testid="settings-privacy"
	/>
	{#if channel === 'mas'}
		<p class="text-xs text-muted-foreground" data-testid="settings-privacy-store-only">
			{m['settings.privacy.storeOnly']()}
		</p>
	{/if}
	{#if receipt.length > 0}
		<details class="mt-1" data-testid="settings-privacy-receipt">
			<summary class="cursor-pointer text-sm">{m['settings.privacy.receipt.heading']()}</summary>
			<div class="mt-2 grid gap-3">
				{#each receipt as row (`${row.process} ${row.posture}`)}
					<div class="grid gap-1 text-xs">
						<p class="text-sm font-medium">{row.process}, {row.posture}</p>
						{#each parts(row) as part (part.label)}
							{#if part.items.length > 0}
								<p class="text-muted-foreground">{part.label}</p>
								<ul class="grid gap-0.5 pl-3">
									{#each part.items as item (item)}
										<li>{item}</li>
									{/each}
								</ul>
							{/if}
						{/each}
					</div>
				{/each}
			</div>
		</details>
	{/if}
</div>
