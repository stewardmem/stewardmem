<script lang="ts">
	import { m } from '$paraglide/messages.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import { Dialog } from '#lib/components/ui/dialog/index.js';
	import { menuBar } from '#lib/shell/menu-bar.svelte.js';
	import { programs } from '#lib/shell/programs.svelte.js';
	import { searchModel } from '#lib/shell/search-model.svelte.js';
</script>

<Dialog
	bind:open={
		() => searchModel.open && !programs.open && !menuBar.open, (open) => (searchModel.open = open)
	}
	title={m['search.ask.title']()}
	closeLabel={m['search.ask.later']()}
	description={searchModel.terms}
>
	{#if searchModel.failed}
		<p class="text-sm text-destructive" role="alert" data-testid="search-model-failed">
			{m['search.ask.failed']()}
		</p>
	{/if}
	<div class="flex justify-end gap-2">
		<Button
			variant="outline"
			data-testid="search-model-later"
			onclick={() => (searchModel.open = false)}
		>
			{m['search.ask.later']()}
		</Button>
		<Button
			data-testid="search-model-yes"
			disabled={searchModel.busy}
			onclick={() => void searchModel.download()}
		>
			{m['search.ask.yes']()}
		</Button>
	</div>
</Dialog>
