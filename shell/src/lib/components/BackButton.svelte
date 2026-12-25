<script lang="ts">
	import { ArrowLeftIcon } from '#lib/icons.js';
	import type { HTMLButtonAttributes } from 'svelte/elements';

	let { label, ...rest }: { label: string } & HTMLButtonAttributes = $props();
</script>

<button
	type="button"
	aria-label={label}
	class="mb-2 grid size-(--row-h) place-items-center rounded-lg text-muted-foreground hover:bg-sidebar-hover hover:text-foreground"
	{...rest}
>
	<ArrowLeftIcon class="size-4" aria-hidden="true" />
</button>
