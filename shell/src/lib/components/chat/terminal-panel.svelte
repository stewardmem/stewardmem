<script lang="ts">
	import { onMount } from 'svelte';
	import { m } from '$paraglide/messages.js';
	import { getLocale } from '$paraglide/runtime.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import { Input } from '#lib/components/ui/input/index.js';
	import { terminal, type TermCommand } from '#lib/shell/terminal.svelte.js';

	let command = $state<TermCommand | null>(null);
	let text = $state('');

	const chosen = $derived(
		terminal.entries.find((entry) => entry.name === command) ?? terminal.entries[0]
	);
	const live = $derived(terminal.live !== null);
	const typing = $derived(live || chosen?.takes === 'locale');
	const hint = $derived(
		live ? m['term.param.line']() : chosen?.takes === 'locale' ? m['term.param.locale']() : ''
	);

	onMount(() => {
		const listening = terminal.start();
		return () => void listening.then((stop) => stop());
	});

	function submit(event: SubmitEvent): void {
		event.preventDefault();
		if (live) {
			terminal.send(text);
		} else if (chosen !== undefined) {
			terminal.run(chosen.name, chosen.takes === 'locale' ? text.trim() || getLocale() : '');
		}
		text = '';
	}
</script>

{#if terminal.entries.length > 0}
	<details class="px-2 text-xs" data-testid="terminal-panel">
		<summary class="cursor-pointer text-muted-foreground select-none">{m['term.title']()}</summary>
		<form class="mt-1 flex items-center gap-2" onsubmit={submit}>
			<select
				class="text-xs"
				aria-label={m['term.command']()}
				bind:value={command}
				disabled={live}
				data-testid="terminal-command"
			>
				{#each terminal.entries as entry (entry.name)}
					<option value={entry.name}>{m[`term.command.${entry.name}`]()}</option>
				{/each}
			</select>
			<Input
				class="h-(--control-h-sm) flex-1 text-xs"
				bind:value={text}
				disabled={!typing}
				placeholder={hint}
				aria-label={hint || m['term.title']()}
				data-testid="terminal-text"
			/>
			<Button type="submit" size="sm" variant="outline" data-testid="terminal-run">
				{live ? m['chat.send']() : m['term.run']()}
			</Button>
			{#if live}
				<Button type="button" size="sm" variant="ghost" onclick={() => terminal.stop()}>
					{m['chat.stop']()}
				</Button>
			{/if}
		</form>
		<div
			class="mt-1 font-mono whitespace-pre-wrap text-muted-foreground"
			role="status"
			data-testid="terminal-output"
		>
			{#each terminal.lines as line, index (index)}
				<p>{line}</p>
			{/each}
		</div>
	</details>
{/if}
