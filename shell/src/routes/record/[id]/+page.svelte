<script lang="ts">
	import { m } from '$paraglide/messages.js';
	import { page } from '$app/state';
	import { client } from '#lib/api/client.js';
	import Markdown from '#lib/components/chat/Markdown.svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import { Alert } from '#lib/components/ui/alert/index.js';
	import { Skeleton } from '#lib/components/ui/skeleton/index.js';

	type Read =
		| { kind: 'loading' }
		| { kind: 'shown'; content: string }
		| { kind: 'not_found' }
		| { kind: 'withheld' }
		| { kind: 'failed' };

	let read = $state<Read>({ kind: 'loading' });
	const shownId = $derived(page.params['id'] ?? '');

	$effect(() => {
		const raw = page.params['id'];
		const id = Number(raw);
		if (raw === undefined || !/^[0-9]{1,19}$/.test(raw) || !Number.isSafeInteger(id)) {
			read = { kind: 'not_found' };
			return;
		}
		read = { kind: 'loading' };
		void (async () => {
			let next: Read;
			try {
				const { data, response } = await client.GET('/ump/file/{id}', { params: { path: { id } } });
				if (response.status === 404) next = { kind: 'not_found' };
				else if (response.status === 403) next = { kind: 'withheld' };
				else if (data === undefined) next = { kind: 'failed' };
				else next = { kind: 'shown', content: data.content };
			} catch {
				next = { kind: 'failed' };
			}
			if (page.params['id'] === raw) read = next;
		})();
	});
</script>

<div class="grid gap-4" data-testid="record-surface">
	<div class="flex items-center justify-between gap-3">
		<h1 class="mb-1">{m['record.title']({ id: shownId })}</h1>
		<Button variant="ghost" size="sm" onclick={() => history.back()}>
			{m['common.back']()}
		</Button>
	</div>

	{#if read.kind === 'loading'}
		<div aria-busy="true" data-testid="record-loading">
			<Skeleton class="h-24 w-full" />
		</div>
	{:else if read.kind === 'shown'}
		<article data-testid="record-view">
			<Markdown md={read.content} />
		</article>
	{:else if read.kind === 'not_found'}
		<p class="text-muted-foreground" role="status" data-testid="record-not-found">{m['record.not_found']()}</p>
	{:else if read.kind === 'withheld'}
		<p class="text-muted-foreground" role="status" data-testid="record-withheld">{m['record.withheld']()}</p>
	{:else}
		<Alert variant="destructive" role="alert" data-testid="record-failed">{m['record.failed']()}</Alert>
	{/if}
</div>
