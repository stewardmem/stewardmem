<script lang="ts">
	import { m } from '$paraglide/messages.js';
	import { onMount } from 'svelte';
	import { cloud } from '#lib/shell/cloud.svelte.js';

	onMount(() => void cloud.load());
</script>

{#if cloud.available}
	<div class="grid gap-1" data-testid="settings-cloud">
		<h3 class="text-sm font-semibold">{m['settings.cloud.heading']()}</h3>
		<div class="flex items-center justify-between gap-4">
			<span id="settings-cloud-label" class="text-sm">{m['settings.cloud.label']()}</span>
			<input
				type="checkbox"
				role="switch"
				{...{ switch: true }}
				bind:checked={() => cloud.choice === 'on', (on) => cloud.choose(on)}
				aria-labelledby="settings-cloud-label"
				aria-describedby="settings-cloud-hint"
				data-testid="settings-cloud-switch"
			/>
		</div>
		<p id="settings-cloud-hint" class="text-xs text-muted-foreground">{m['settings.cloud.hint']()}</p>
	</div>
{/if}
