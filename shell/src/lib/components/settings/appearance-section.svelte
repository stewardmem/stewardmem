<script lang="ts">
	// Settings → Appearance: one group of native pop-ups, labels only. The
	// choices live in `#lib/appearance`; this pane only shows and sets them.
	import { m } from '$paraglide/messages.js';
	import { onMount } from 'svelte';
	import { MinusIcon, PlusIcon } from '#lib/icons.js';
	import { native } from '#lib/shell/native.js';
	import {
		SIZES,
		appearance,
		importTheme,
		removeTheme,
		setCodeFont,
		setFont,
		setMode,
		setSize,
		setTheme,
		type Mode
	} from '#lib/appearance/appearance.svelte.js';

	let fonts = $state<{ all: string[]; fixed: string[] }>({ all: [], fixed: [] });
	let refused = $state(false);
	let picker = $state<HTMLInputElement>();
	const sized =
		document.documentElement.dataset.platform === 'macos' &&
		document.documentElement.dataset.tauri === 'true';

	onMount(async () => {
		fonts = (await native<{ all: string[]; fixed: string[] }>('font_families')) ?? fonts;
	});

	/** The list, plus a chosen family this Mac no longer has. */
	const withChosen = (list: string[], chosen: string | null) =>
		chosen === null || list.includes(chosen) ? list : [chosen, ...list];
	const choice = (value: string) => (value === '' ? null : value);

	async function onFile(input: HTMLInputElement): Promise<void> {
		const file = input.files?.[0];
		input.value = '';
		if (file) refused = !(await importTheme(file));
	}
</script>

<div class="grid gap-2">
	<div class="divide-y divide-border rounded-lg border border-border bg-surface" data-testid="settings-appearance">
		<div class="flex items-center justify-between gap-4 px-3 py-2">
			<label for="appearance-mode">{m['settings.appearance.mode']()}</label>
			<select
				id="appearance-mode"
				value={appearance.mode}
				onchange={(e) => setMode(e.currentTarget.value as Mode)}
			>
				<option value="auto">{m['settings.appearance.auto']()}</option>
				<option value="light">{m['settings.appearance.light']()}</option>
				<option value="dark">{m['settings.appearance.dark']()}</option>
			</select>
		</div>
		<div class="flex items-center justify-between gap-4 px-3 py-2">
			<label for="appearance-theme">{m['settings.appearance.theme']()}</label>
			<div class="flex items-center gap-1">
				{#if appearance.theme !== null}
					<button
						type="button"
						class="grid size-(--control-h-sm) place-items-center rounded-md text-muted-foreground hover:text-foreground"
						aria-label={m['settings.appearance.remove']()}
						title={m['settings.appearance.remove']()}
						onclick={() => appearance.theme !== null && removeTheme(appearance.theme)}
					>
						<MinusIcon class="size-3.5" aria-hidden="true" />
					</button>
				{/if}
				<button
					type="button"
					class="grid size-(--control-h-sm) place-items-center rounded-md text-muted-foreground hover:text-foreground"
					aria-label={m['settings.appearance.import']()}
					title={m['settings.appearance.import']()}
					onclick={() => picker?.click()}
					data-testid="appearance-import"
				>
					<PlusIcon class="size-3.5" aria-hidden="true" />
				</button>
				<select
					id="appearance-theme"
					value={appearance.theme ?? ''}
					onchange={(e) => setTheme(choice(e.currentTarget.value))}
				>
					<option value="">macOS</option>
					{#each appearance.themes as theme (theme.name)}
						<option value={theme.name}>{theme.name}</option>
					{/each}
				</select>
			</div>
		</div>
		<div class="flex items-center justify-between gap-4 px-3 py-2">
			<label for="appearance-font">{m['settings.appearance.font']()}</label>
			<select
				id="appearance-font"
				value={appearance.font ?? ''}
				onchange={(e) => setFont(choice(e.currentTarget.value))}
			>
				<option value="">{m['settings.appearance.system']()}</option>
				{#each withChosen(fonts.all, appearance.font) as font (font)}
					<option value={font}>{font}</option>
				{/each}
			</select>
		</div>
		{#if sized}
			<div class="flex items-center justify-between gap-4 px-3 py-2">
				<label for="appearance-size">{m['settings.appearance.size']()}</label>
				<select
					id="appearance-size"
					value={String(appearance.size)}
					onchange={(e) => setSize(Number(e.currentTarget.value))}
				>
					{#each SIZES as size (size)}
						<option value={String(size)}>{size}</option>
					{/each}
				</select>
			</div>
		{/if}
		<div class="flex items-center justify-between gap-4 px-3 py-2">
			<label for="appearance-code-font">{m['settings.appearance.code_font']()}</label>
			<select
				id="appearance-code-font"
				value={appearance.codeFont ?? ''}
				onchange={(e) => setCodeFont(choice(e.currentTarget.value))}
			>
				<option value="">{m['settings.appearance.system']()}</option>
				{#each withChosen(fonts.fixed, appearance.codeFont) as font (font)}
					<option value={font}>{font}</option>
				{/each}
			</select>
		</div>
	</div>
	{#if refused}
		<p role="alert" class="text-xs text-destructive">{m['settings.appearance.refused']()}</p>
	{/if}
	<input
		bind:this={picker}
		type="file"
		accept=".itermcolors"
		hidden
		onchange={(e) => onFile(e.currentTarget)}
		data-testid="appearance-file"
	/>
</div>
