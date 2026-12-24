<script lang="ts">
	import { m } from '$paraglide/messages.js';
	import { onMount } from 'svelte';
	import { ask, native } from '#lib/shell/native.js';
	import { currentLocaleCode } from '#lib/shell/locale.svelte.js';

	type Settings = { intents: boolean; find: boolean; text: boolean; full_answers: boolean };
	type Status = { settings: Settings; records: number; full: boolean; owed: boolean };

	const REFRESH_MS = 5_000;

	const switches: { key: keyof Settings; label: () => string; hint: () => string }[] = [
		{ key: 'intents', label: m['settings.surfaces.intents'], hint: m['settings.surfaces.intents.hint'] },
		{ key: 'find', label: m['settings.surfaces.find'], hint: m['settings.surfaces.find.hint'] },
		{ key: 'text', label: m['settings.surfaces.text'], hint: m['settings.surfaces.text.hint'] },
		{ key: 'full_answers', label: m['settings.surfaces.full'], hint: m['settings.surfaces.full.hint'] }
	];

	let status = $state<Status | null>(null);
	let refused = $state('');
	let busy = $state(false);
	let acts = 0;

	async function refresh(): Promise<void> {
		const asked = acts;
		const told = await native<Status>('surface_status');
		if (told && asked === acts) status = told;
	}

	async function turn(key: keyof Settings, on: boolean): Promise<void> {
		if (!status) return;
		const held = status;
		acts += 1;
		busy = true;
		refused = '';
		try {
			status = await ask<Status>('surface_set', { settings: { ...held.settings, [key]: on } });
		} catch (error) {
			refused = m['settings.grants.refused']({ reason: String(error) });
			status = { ...held };
			await refresh();
		} finally {
			busy = false;
		}
	}

	onMount(() => {
		void refresh();
		const tick = setInterval(() => void refresh(), REFRESH_MS);
		return () => clearInterval(tick);
	});
</script>

{#if status}
	{@const { settings, records, full, owed } = status}
	<div class="grid gap-3" data-testid="settings-surfaces">
		<h3 class="text-sm font-semibold">{m['settings.surfaces.heading']()}</h3>
		{#each switches as { key, label, hint } (key)}
			<div class="grid gap-1">
				<div class="flex items-center justify-between gap-4">
					<span id="settings-surfaces-{key}" class="text-sm">{label()}</span>
					<input
						type="checkbox"
						role="switch"
						{...{ switch: true }}
						bind:checked={() => settings[key], (on) => void turn(key, on)}
						disabled={busy}
						aria-labelledby="settings-surfaces-{key}"
						aria-describedby="settings-surfaces-{key}-hint"
						data-testid="settings-surfaces-{key}"
					/>
				</div>
				<p id="settings-surfaces-{key}-hint" class="text-xs text-muted-foreground">{hint()}</p>
			</div>
		{/each}
		<p class="text-xs text-muted-foreground" data-testid="settings-surfaces-line">
			{full
				? m['settings.surfaces.limited']()
				: m['settings.surfaces.line']({ count: new Intl.NumberFormat(currentLocaleCode()).format(records) })}
		</p>
		{#if owed}
			<p class="text-xs text-muted-foreground" data-testid="settings-surfaces-owed">{m['settings.surfaces.owed']()}</p>
		{/if}
		{#if refused}
			<p class="text-sm text-destructive">{refused}</p>
		{/if}
	</div>
{/if}
