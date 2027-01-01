<script lang="ts">
	// The side chat: questions about one answer, asked beside the main chat
	// without adding to it. The session is a copy of the main chat up to that
	// answer, so the kernel answers with that context; the panel shows the
	// answer it started from and its own exchanges, through the same stream
	// and the same grounding verdicts as the main chat.
	import { onMount } from 'svelte';
	import { m } from '$paraglide/messages.js';
	import { getLocale } from '$paraglide/runtime.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import { Textarea } from '#lib/components/ui/textarea/index.js';
	import AbstainCard from '#lib/components/chat/AbstainCard.svelte';
	import CloudQuestion from '#lib/components/chat/CloudQuestion.svelte';
	import Markdown from '#lib/components/chat/Markdown.svelte';
	import TrailingPane from '#lib/components/TrailingPane.svelte';
	import { ArrowUpIcon, SquareIcon } from '#lib/icons.js';
	import { turnSpine, type SpineSupportDecision, type SpineTurn } from '#lib/chat/spine.js';
	import { isUnbacked } from '#lib/chat/turn.js';
	import { cloud } from '#lib/shell/cloud.svelte.js';
	import { queueChanged } from '#lib/shell/queue-news.svelte.js';
	import { closeSideChat } from '#lib/shell/side-chat.svelte.js';

	let { session, context }: { session: string; context: string } = $props();

	interface Exchange {
		readonly id: number;
		readonly query: string;
		text: string;
		support: SpineSupportDecision | null;
		carried: number | null;
		failed: boolean;
		tooLong: boolean;
	}

	let exchanges = $state<Exchange[]>([]);
	let draft = $state('');
	let active = $state<SpineTurn | null>(null);
	let input = $state<HTMLTextAreaElement | null>(null);
	let nextId = 0;

	$effect(() => {
		input?.focus();
	});
	onMount(() => void cloud.load());
	// Closing (or a new side chat) ends a running answer.
	$effect(() => () => active?.abort());

	function patch(id: number, change: Partial<Exchange>): void {
		exchanges = exchanges.map((e) => (e.id === id ? { ...e, ...change } : e));
	}

	function sendAgain(exchange: Exchange): void {
		if (active !== null) return;
		exchanges = exchanges.filter((e) => e.id !== exchange.id);
		void send(exchange.query);
	}

	async function send(again?: string): Promise<void> {
		const query = again ?? draft.trim();
		if (query.length === 0 || active !== null) return;
		if (again === undefined) draft = '';
		const id = nextId++;
		exchanges = [...exchanges, { id, query, text: '', support: null, carried: null, failed: false, tooLong: false }];
		let text = '';
		let declined = false;
		const fail = () => patch(id, { failed: true });
		const turn = turnSpine(
			{ message: query, session, locale: getLocale(), fromMemory: true, cloud: cloud.allowed },
			{
				onGrounding: () => {},
				onDelta: (delta, replace) => {
					text = replace ? delta : text + delta;
					patch(id, { text });
				},
				onFinal: (final) => {
					declined = final.abstain === true;
					patch(id, { text: final.text });
				},
				onSupport: ({ decision, carried }) => patch(id, { support: decision, carried }),
				onStreamError: ({ code }) =>
					patch(id, { failed: true, tooLong: code === 'conversation_does_not_fit' }),
				onRefusal: fail,
				onTransportFault: fail,
				onRoute: fail
			}
		);
		active = turn;
		try {
			await turn.done;
		} finally {
			active = null;
			input?.focus();
			if (declined) queueChanged();
		}
	}

	function onKeydown(event: KeyboardEvent): void {
		if (event.key === 'Enter' && (event.metaKey || event.ctrlKey)) {
			event.preventDefault();
			void send();
		} else if (event.key === 'Escape') {
			closeSideChat();
		}
	}
</script>

<TrailingPane
	heading={m['chat.side.title']()}
	closeLabel={m['chat.side.close']()}
	closeTestid="side-chat-close"
	onclose={closeSideChat}
	data-testid="side-chat"
>
	<div class="grid min-h-0 flex-1 content-start gap-4 overflow-y-auto px-3 pb-3">
		<blockquote class="line-clamp-4 border-l-2 border-border pl-2 text-xs whitespace-pre-line text-muted-foreground" data-testid="side-chat-context">
			{context}
		</blockquote>
		{#each exchanges as exchange (exchange.id)}
			<div class="grid gap-2" data-testid="side-chat-exchange">
				<p class="justify-self-end rounded-2xl bg-surface-2 px-3 py-1.5 text-sm">{exchange.query}</p>
				{#if isUnbacked(exchange.support, exchange.carried)}
					<AbstainCard text={exchange.text} unbacked />
				{:else if exchange.text.length > 0}
					<Markdown md={exchange.text} streaming={active !== null && exchange.support === null && !exchange.failed} />
				{/if}
				{#if exchange.tooLong && cloud.asks && exchange.id === exchanges.at(-1)?.id}
					<CloudQuestion allowed={() => sendAgain(exchange)} disabled={active !== null} />
				{:else if exchange.failed}
					<p role="alert" class="text-xs text-destructive">{m['chat.actions.failed']()}</p>
				{:else if exchange.support !== null}
					<p class="text-xs text-muted-foreground" data-testid="side-chat-support">
						{m[`chat.support.${exchange.support}`]()}
					</p>
				{/if}
			</div>
		{/each}
	</div>
	<div class="flex shrink-0 items-end gap-2 border-t border-border p-2">
		<Textarea
			bind:ref={input}
			bind:value={draft}
			onkeydown={onKeydown}
			rows={2}
			placeholder={m['chat.side.placeholder']()}
			aria-label={m['chat.side.placeholder']()}
			class="min-h-0 resize-none border-0 bg-transparent shadow-none focus-visible:ring-0 dark:bg-transparent"
			data-testid="side-chat-composer"
		/>
		{#if active !== null}
			<Button type="button" size="icon-sm" aria-label={m['chat.stop']()} title={m['chat.stop']()} onclick={() => active?.abort()}>
				<SquareIcon aria-hidden="true" class="size-3" />
			</Button>
		{:else}
			<Button
				type="button"
				size="icon-sm"
				aria-label={m['chat.send']()}
				title={m['chat.send']()}
				disabled={draft.trim().length === 0}
				onclick={() => void send()}
				data-testid="side-chat-send"
			>
				<ArrowUpIcon aria-hidden="true" class="size-3.5" />
			</Button>
		{/if}
	</div>
</TrailingPane>
