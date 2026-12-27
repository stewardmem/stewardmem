<script lang="ts">
	import { m } from '$paraglide/messages.js';
	import { Button } from '#lib/components/ui/button/index.js';

	let { text, unbacked = false }: { text: string; unbacked?: boolean } = $props();

	const id = $props.id();
	let open = $state(false);
</script>

<div class="grid gap-1 rounded-xl border border-brand/50 p-4 text-sm" data-testid="chat-answer-abstained">
	<p class="font-semibold">{m['chat.answer.abstained_title']()}</p>
	{#if unbacked}
		<p class="text-muted-foreground">{m['chat.answer.unbacked']()}</p>
		<Button
			type="button"
			variant="ghost"
			size="sm"
			class="w-fit"
			aria-expanded={open}
			aria-controls={id}
			onclick={() => (open = !open)}
			data-testid="chat-unbacked-open"
		>
			{m['chat.answer.unbacked_open']()}
		</Button>
	{/if}
	{#if !unbacked || open}
		<p {id} class="text-muted-foreground whitespace-pre-wrap">{text}</p>
	{/if}
</div>
