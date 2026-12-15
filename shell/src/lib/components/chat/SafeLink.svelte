<script lang="ts">
	// W-P4/HT-9 — the markdown anchor override: the renderer's ONLY door to
	// the outside. Three laws hold here, and the Rust core owns each one:
	//
	// 1. The NAVIGATION GUARD (a plugin-level `on_navigation` in lib.rs)
	//    cancels any webview navigation that leaves the app's own origins,
	//    so even a link that slipped past this component cannot move the
	//    one window.
	// 2. THE SCHEME ALLOWLIST is judged here AND in the
	//    `open_external_url` command: only http/https/mailto render as a
	//    clickable affordance at all; everything else (`javascript:`,
	//    `vbscript:`, app schemes, file:) renders as inert text — the
	//    visible words survive, the affordance does not. The Rust command
	//    re-judges the scheme, so the guest cannot out-vote the core.
	// 3. THE HOST IS SHOWN: `[your bank](https://evil.example)` renders
	//    its real destination next to the words, so the link text cannot
	//    be the only thing the reader sees. An IDN host shows BOTH forms
	//    (the readable name and its `xn--` wire form: a decoded lookalike
	//    alone is a spoofing aid), and the confirm sheet does the same
	//    before anything opens — the system browser is the destination,
	//    never the webview.
	//
	// The plan preregistered this shape (LAYER_HUNT P4 HT-9, steps 1-3).
	import { invoke } from '@tauri-apps/api/core';
	import { m } from '$paraglide/messages.js';
	import { idnHref, linkLabel } from '#lib/chat/link-label.js';
	import type { Snippet } from 'svelte';

	let { href, children }: { href: string | undefined; children?: Snippet } = $props();

	const ALLOWED = new Set(['http:', 'https:', 'mailto:']);

	let parsed: URL | null = $derived.by(() => {
		if (!href) return null;
		try {
			const u = new URL(href);
			return ALLOWED.has(u.protocol) ? u : null;
		} catch {
			return null;
		}
	});

	let confirming = $state(false);

	// The affordance's label: the decoded host for web schemes, the bare
	// address for mailto. Decode-or-keep-raw (link-label.ts); an IDN host
	// names its wire form beside the readable name, here and on the sheet.
	let label = $derived.by(() => (parsed ? linkLabel(parsed, href ?? '') : ''));
	// The wire-form URL for the sheet; non-null only when the host has an
	// IDN form (the raw href may itself be the Unicode lookalike).
	let idn = $derived.by(() => (parsed ? idnHref(parsed, href ?? '') : null));

	async function open(): Promise<void> {
		confirming = false;
		if (!href) return;
		try {
			await invoke('open_external_url', { url: href });
		} catch {
			// The Rust seam refused by name (a scheme the allowlist lacks,
			// or the opener failed) and logged it there — the Rust log is
			// the record. The sheet simply closes; there is no second path
			// to fall back to, by construction.
		}
	}
</script>

{#if parsed}
	<span class="chat-link-wrap">
		<button
			type="button"
			class="chat-link underline decoration-dotted underline-offset-2 text-left"
			title={href}
			onclick={() => (confirming = !confirming)}
		>
			{@render children?.()}
			<span class="chat-link-host opacity-70 text-xs">
				({label})
			</span>
		</button>
		{#if confirming}
			<span
				class="chat-link-confirm absolute z-10 mt-1 rounded border border-[var(--input-border)] bg-(--bg-elevated,inherit) p-2 text-xs shadow"
				role="alertdialog"
				aria-label={href}
			>
				<span class="block break-all mb-2">{href}</span>
			{#if idn}
				<span class="block break-all mb-2 opacity-70">{idn}</span>
			{/if}
				<span class="flex gap-2">
					<button
						type="button"
						class="rounded px-2 py-1 border border-[var(--input-border)]"
						onclick={open}
					>
						{m['chat.link.open']()}
					</button>
					<button
						type="button"
						class="rounded px-2 py-1 border border-[var(--input-border)]"
						onclick={() => (confirming = false)}
					>
						{m['common.cancel']()}
					</button>
				</span>
			</span>
		{/if}
	</span>
{:else}
	<!-- A scheme the allowlist lacks renders as its words only: the model's
	     text survives, the affordance does not. No href, no click handler,
	     nothing to invoke. -->
	<span class="chat-link-inert">{@render children?.()}</span>
{/if}

<style>
	.chat-link-wrap {
		position: relative;
		display: inline;
	}
	.chat-link {
		color: inherit;
		cursor: pointer;
		background: none;
		border: none;
		padding: 0;
		font: inherit;
	}
</style>
