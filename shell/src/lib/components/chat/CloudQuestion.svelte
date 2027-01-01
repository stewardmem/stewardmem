<script lang="ts">
	import { m } from '$paraglide/messages.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import { cloud } from '#lib/shell/cloud.svelte.js';

	/** Stands where the answer would have been: this chat is too long for this
	 * Mac, and nothing goes to Apple before a yes. */
	let { allowed, disabled = false }: { allowed: () => void; disabled?: boolean } = $props();

	function allow(): void {
		cloud.choose(true);
		allowed();
	}
</script>

<div
	role="group"
	aria-labelledby="cloud-question-title"
	class="grid gap-2 rounded-lg border border-border bg-surface-1 p-3 text-sm"
	data-testid="cloud-question"
>
	<p id="cloud-question-title" class="font-semibold">{m['cloud.question.title']()}</p>
	<p class="text-muted-foreground">{m['cloud.question.body']()}</p>
	<div class="flex flex-wrap gap-2">
		<Button type="button" size="sm" {disabled} onclick={allow} data-testid="cloud-question-yes">
			{m['cloud.question.yes']()}
		</Button>
		<Button
			type="button"
			variant="secondary"
			size="sm"
			onclick={() => cloud.choose(false)}
			data-testid="cloud-question-no"
		>
			{m['cloud.question.no']()}
		</Button>
	</div>
</div>
