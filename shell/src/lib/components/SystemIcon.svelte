<script lang="ts">
	// One icon: the system's symbol where the core supplied it, else the drawn
	// fallback. `props` is the caller's own (class, aria-hidden), passed whole
	// so it stays reactive.
	import { cn } from '#lib/utils.js';
	import { systemSymbol } from '#lib/system-symbols.svelte.js';
	import type { LucideProps } from '@lucide/svelte';
	import type { Component } from 'svelte';

	let {
		symbol,
		fallback: Fallback,
		props
	}: { symbol: string; fallback: Component<LucideProps>; props: LucideProps } = $props();

	const glyph = $derived(systemSymbol(symbol));
	/* The box is 1.25 times the symbol's font size, SF Symbols' own margin. */
	const percent = (ems: number): string => `${(ems / 1.25) * 100}%`;
</script>

{#if glyph}
	<span
		aria-hidden="true"
		data-symbol={symbol}
		class={cn('pointer-events-none inline-block size-4 shrink-0 bg-current', props.class as string)}
		style:mask-image="url(data:image/tiff;base64,{glyph.data})"
		style:mask-size="{percent(glyph.width)} {percent(glyph.height)}"
		style:mask-position="center"
		style:mask-repeat="no-repeat"
	></span>
{:else}
	<Fallback {...props} />
{/if}
