<script lang="ts">
	import { m } from '$paraglide/messages.js';
	import { menuBar } from '#lib/shell/menu-bar.svelte.js';

	const inApp = typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
</script>

{#if inApp}
	<div class="grid gap-2">
		<div class="flex items-center justify-between gap-4">
			<h3 id="settings-menu-bar-heading" class="text-sm font-semibold">{m['settings.menubar.label']()}</h3>
			<input
				type="checkbox"
				role="switch"
				{...{ switch: true }}
				checked={menuBar.enabled}
				aria-labelledby="settings-menu-bar-heading"
				aria-describedby="settings-menu-bar-hint"
				data-testid="settings-menu-bar-toggle"
				onchange={(event) => menuBar.setEnabled(event.currentTarget.checked)}
			/>
		</div>
		<p id="settings-menu-bar-hint" class="text-sm text-muted-foreground">{m['settings.menubar.hint']()}</p>
	</div>
{/if}
