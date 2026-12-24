<script lang="ts">
	import { m } from '$paraglide/messages.js';
	import { onMount } from 'svelte';
	import GrantList from '#lib/components/settings/grant-list.svelte';
	import { buildChannel, type BuildChannel } from '#lib/api/channel.js';

	let channel = $state<BuildChannel | null>(null);
	let count = $state(0);

	onMount(async () => {
		channel = await buildChannel();
	});
</script>

{#if channel}
	<div class="grid gap-2" hidden={channel === 'mas' && count === 0} data-testid="settings-projects">
		<h3 class="text-sm font-semibold">{m['settings.projects.heading']()}</h3>
		<p class="text-xs text-muted-foreground">{m['settings.projects.hint']()}</p>
		<GrantList
			bind:count
			kinds={['coding']}
			add={channel === 'direct' ? 'coding' : null}
			addLabel={m['settings.projects.add']()}
			empty={m['settings.projects.none']()}
			testid="settings-projects"
		/>
	</div>
{/if}
