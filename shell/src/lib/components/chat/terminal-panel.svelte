<script lang="ts">
	import { m } from '$paraglide/messages.js';
	import { getLocale } from '$paraglide/runtime.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import { Input } from '#lib/components/ui/input/index.js';
	import TrailingPane from '#lib/components/TrailingPane.svelte';
	import { showTerminal } from '#lib/shell/side-chat.svelte.js';
	import { terminal, type TermCommand } from '#lib/shell/terminal.svelte.js';

	let command = $state<TermCommand>();
	let text = $state('');
	let picker = $state<HTMLSelectElement | null>(null);

	const chosen = $derived(
		terminal.entries.find((entry) => entry.name === command) ?? terminal.entries[0]
	);
	const live = $derived(terminal.live !== null);
	const typing = $derived(live || chosen?.takes === 'locale');
	const hint = $derived(
		live ? m['term.param.line']() : chosen?.takes === 'locale' ? m['term.param.locale']() : ''
	);

	$effect(() => {
		picker?.focus();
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

	function onKeydown(event: KeyboardEvent): void {
		if (event.key === 'Escape') showTerminal(false);
	}
</script>

<TrailingPane
	id="terminal-pane"
	heading={m['term.title']()}
	closeLabel={m['term.close']()}
	closeTestid="terminal-close"
	onclose={() => showTerminal(false)}
	data-testid="terminal-panel"
>
	<form class="flex shrink-0 flex-wrap items-center gap-2 px-3 pb-2 text-xs" onsubmit={submit}>
		<select
			bind:this={picker}
			class="w-full text-xs"
			aria-label={m['term.command']()}
			bind:value={() => chosen?.name, (name) => (command = name)}
			disabled={live}
			onkeydown={onKeydown}
			data-testid="terminal-command"
		>
			{#each terminal.entries as entry (entry.name)}
				<option value={entry.name}>{m[`term.command.${entry.name}`]()}</option>
			{/each}
		</select>
		<Input
			class="h-(--control-h-sm) min-w-0 flex-1 text-xs"
			bind:value={text}
			disabled={!typing}
			placeholder={hint}
			aria-label={hint || m['term.title']()}
			onkeydown={onKeydown}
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
		class="min-h-0 flex-1 overflow-y-auto px-3 pb-3 font-mono text-xs whitespace-pre-wrap text-muted-foreground"
		role="status"
		data-testid="terminal-output"
	>
		{#each terminal.lines as line, index (index)}
			<p>{line}</p>
		{/each}
	</div>
</TrailingPane>
