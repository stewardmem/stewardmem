<script lang="ts">
	import { m } from '$paraglide/messages.js';
	import { onMount } from 'svelte';
	import GrantList from '#lib/components/settings/grant-list.svelte';
	import { buildChannel, type BuildChannel } from '#lib/api/channel.js';

	let channel = $state<BuildChannel | null>(null);

	onMount(async () => {
		channel = await buildChannel();
	});
</script>

<div class="grid gap-2" data-testid="settings-projects">
	<h3 class="text-sm font-semibold">{m['settings.projects.heading']()}</h3>
	<p class="text-xs text-muted-foreground">{m['settings.projects.hint']()}</p>
	<GrantList
		kinds={['coding']}
		add={channel === 'direct' || channel === 'mas' ? 'coding' : null}
		addLabel={m['settings.projects.add']()}
		empty={m['settings.projects.none']()}
		testid="settings-projects"
	/>
</div>
