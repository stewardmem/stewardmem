<script lang="ts">
	import '../app.css';
	import { bootstrapToken } from '#lib/api/bootstrap.js';
	import { applyPlatformAttr } from '#lib/platform.js';
	import { SYMBOL_NAMES } from '#lib/icons.js';
	import { platformCapabilities } from '#lib/api/capabilities.js';
	import { applySystemAccent } from '#lib/system-accent.js';
	import { startAppearance } from '#lib/appearance/appearance.svelte.js';
	import { loadSystemSymbols } from '#lib/system-symbols.svelte.js';
	import AppShell from '#lib/components/AppShell.svelte';
	import KernelGate from '#lib/components/KernelGate.svelte';
	import ProgramNotice from '#lib/components/ProgramNotice.svelte';
	import SearchModelNotice from '#lib/components/SearchModelNotice.svelte';
	import ResidentNotice from '#lib/components/ResidentNotice.svelte';
	import { menuBar } from '#lib/shell/menu-bar.svelte.js';
	import { jobs } from '#lib/shell/jobs.svelte.js';
	import { startDeepLinks } from '#lib/shell/deep-link.svelte.js';
	import { onMount } from 'svelte';

	// Native platform feel: <html data-platform> keys the design tokens, and
	// form controls stay NATIVE (the OS webview draws its own popups/combos).
	// data-tauri gates the Overlay-titlebar inset (traffic-light clearance).
	applyPlatformAttr();
	if (typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window) {
		document.documentElement.dataset.tauri = 'true';
	}

	// The accent is changed in System Settings, so coming back to this window
	// (focus, below) is when a new choice is picked up.
	void applySystemAccent();
	void platformCapabilities();
	startAppearance();
	void loadSystemSymbols(SYMBOL_NAMES);

	// D7: the runtime token handoff (Tauri command → memory only).
	void bootstrapToken();

	onMount(() => {
		void menuBar.start();
		void jobs.start();
		return startDeepLinks();
	});

	let { children } = $props();
</script>

<svelte:window onfocus={() => void applySystemAccent()} />

<KernelGate>
	<AppShell>
		{@render children()}
	</AppShell>
</KernelGate>
<ResidentNotice />
<ProgramNotice />
<SearchModelNotice />
