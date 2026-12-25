<script lang="ts">
	import { m } from '$paraglide/messages.js';
	import { onMount } from 'svelte';
	import { ask, native } from '#lib/shell/native.js';
	import { currentLocaleCode } from '#lib/shell/locale.svelte.js';

	type Last = { at: number; withheld: number; unwritten: number };
	type Status = { available: boolean; root: string | null; files: number; last: Last | null };
	type Stopped = { removed: number; left: number };

	let status = $state<Status | null>(null);
	let stopped = $state<Stopped | null>(null);
	let refused = $state('');
	let busy = $state(false);

	const count = (n: number): string => new Intl.NumberFormat(currentLocaleCode()).format(n);
	const clock = (at: number): string =>
		new Date(at * 1000).toLocaleTimeString(currentLocaleCode(), { hour: '2-digit', minute: '2-digit' });

	async function refresh(): Promise<void> {
		status = await native<Status>('mirror_status');
	}

	function named(error: unknown): string {
		const code = String(error);
		return code === 'mirror_folder_imported'
			? m['settings.mirror.imported']()
			: m['settings.grants.refused']({ reason: code });
	}

	async function act(run: () => Promise<void>): Promise<void> {
		busy = true;
		refused = '';
		try {
			await run();
		} catch (error) {
			refused = named(error);
		} finally {
			busy = false;
		}
	}

	const choose = () =>
		act(async () => {
			stopped = null;
			const chosen = await ask<Status | null>('mirror_choose');
			if (chosen) status = chosen;
		});

	const stop = () =>
		act(async () => {
			stopped = await ask<Stopped>('mirror_stop');
			await refresh();
		});

	onMount(() => {
		let gone = false;
		let stopHearing = () => {};
		void (async () => {
			if ('__TAURI_INTERNALS__' in window) {
				const { listen } = await import('@tauri-apps/api/event');
				stopHearing = await listen('mirror://synced', () => void refresh()).catch(() => () => {});
			}
			if (gone) stopHearing();
			else await refresh();
		})();
		return () => {
			gone = true;
			stopHearing();
		};
	});
</script>

{#if status}
	<div class="grid gap-2" data-testid="settings-mirror">
		<h3 class="text-sm font-semibold">{m['settings.mirror.heading']()}</h3>
		{#if status.available}
			<p class="text-xs text-muted-foreground">{m['settings.mirror.disclosure']()}</p>
			<p class="text-xs text-muted-foreground">{m['settings.mirror.copy']()}</p>
			{#if status.root}
				<p class="text-sm break-all">{status.root}</p>
				<p class="text-xs text-muted-foreground" data-testid="settings-mirror-line">
					{status.last
						? m['settings.mirror.line']({
								files: count(status.files),
								time: clock(status.last.at),
								withheld: count(status.last.withheld)
							})
						: m['settings.mirror.waiting']({ files: count(status.files) })}
				</p>
				{#if status.last && status.last.unwritten > 0}
					<p class="text-xs text-muted-foreground">
						{m['settings.mirror.unwritten']({ count: count(status.last.unwritten) })}
					</p>
				{/if}
			{:else}
				<p class="text-xs text-muted-foreground">{m['settings.mirror.none']()}</p>
			{/if}
			<div class="flex flex-wrap gap-3">
				<button type="button" class="text-sm" disabled={busy} onclick={choose} data-testid="settings-mirror-choose">
					{m['settings.mirror.choose']()}
				</button>
				{#if status.root}
					<button type="button" class="text-sm" disabled={busy} onclick={stop} data-testid="settings-mirror-stop">
						{m['settings.mirror.stop']()}
					</button>
				{/if}
			</div>
			{#if stopped}
				<p class="text-sm">{m['settings.mirror.stopped']({ removed: count(stopped.removed) })}</p>
				{#if stopped.left > 0}
					<p class="text-sm">{m['settings.mirror.left']({ count: count(stopped.left) })}</p>
				{/if}
			{/if}
			{#if refused}
				<p class="text-sm text-destructive">{refused}</p>
			{/if}
		{:else}
			<p class="text-xs text-muted-foreground" data-testid="settings-mirror-store">{m['settings.mirror.store']()}</p>
		{/if}
	</div>
{/if}
