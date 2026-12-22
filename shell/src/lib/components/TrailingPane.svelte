<script lang="ts">
	import type { Snippet } from 'svelte';
	import type { HTMLAttributes } from 'svelte/elements';
	import { Button } from '#lib/components/ui/button/index.js';
	import { XIcon } from '#lib/icons.js';

	let {
		heading,
		closeLabel,
		closeTestid,
		onclose,
		children,
		...rest
	}: HTMLAttributes<HTMLElement> & {
		heading: string;
		closeLabel: string;
		closeTestid: string;
		onclose: () => void;
		children: Snippet;
	} = $props();
</script>

<section class="flex min-h-0 flex-col border-l border-border bg-background" aria-label={heading} {...rest}>
	<!-- The window moves from the title, not the close button: a drag region
	     around a button takes its click (the dialog's S-4 finding). -->
	<header class="flex shrink-0 items-center justify-between gap-2 px-3 pt-[calc(var(--titlebar-inset)+0.5rem)] pb-2">
		<h2 class="flex-1 text-sm font-semibold" data-tauri-drag-region>{heading}</h2>
		<Button
			type="button"
			variant="ghost"
			size="icon-xs"
			aria-label={closeLabel}
			title={closeLabel}
			onclick={onclose}
			data-testid={closeTestid}
		>
			<XIcon aria-hidden="true" class="size-3.5" />
		</Button>
	</header>
	{@render children()}
</section>
