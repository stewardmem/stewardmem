<script lang="ts">
	// The row under an answer: copy, branch, side chat, pin, read aloud, and
	// its age. The page owns what a branch, a side chat and a pin mean;
	// without those handlers (an answer the kernel did not store) the row
	// offers copy and voice only.
	import { m } from '$paraglide/messages.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import {
		BranchIcon,
		CheckIcon,
		CopyIcon,
		PinIcon,
		PinnedIcon,
		SideChatIcon,
		SpeakerIcon,
		SquareIcon
	} from '#lib/icons.js';
	import { richText, spokenText } from '#lib/chat/answer-text.js';
	import { copyText } from '#lib/shell/clipboard.js';
	import { currentLocaleCode } from '#lib/shell/locale.svelte.js';
	import { pageHeld } from '#lib/shell/page-held.js';
	import { relativeTime } from '#lib/shell/relative-time.js';
	import { isReading, readAloud, stopReading } from '#lib/shell/speech.svelte.js';

	let {
		answer,
		at,
		now,
		pinned = false,
		onpin,
		onbranch,
		onaside
	}: {
		/** The answer of record (Markdown): the plain-text copy. */
		answer: string;
		/** When it was given, in unix seconds. */
		at: number;
		/** The clock the age is counted from, in ms; the page ticks it. */
		now: number;
		pinned?: boolean;
		onpin?: () => Promise<boolean>;
		onbranch?: () => Promise<boolean>;
		/** Ask about this answer in a side chat; given the answer's plain words. */
		onaside?: (words: string) => Promise<boolean>;
	} = $props();

	let row = $state<HTMLElement>();
	let status = $state<'idle' | 'copied' | 'failed'>('idle');
	let timer: ReturnType<typeof setTimeout> | undefined;

	const voice = Symbol('voice');
	const reading = $derived(isReading(voice));
	const held = pageHeld();
	$effect(() => {
		if (held()) stopReading(voice);
	});
	$effect(() => () => {
		clearTimeout(timer);
		stopReading(voice);
	});

	/** The rendered answer beside this row, when it is a Markdown document. */
	const rendered = (): HTMLElement | null =>
		row?.closest('[data-testid="chat-turn"]')?.querySelector<HTMLElement>('.chat-markdown') ?? null;

	function report(next: 'copied' | 'failed'): void {
		status = next;
		clearTimeout(timer);
		timer = setTimeout(() => (status = 'idle'), 2000);
	}

	async function copy(): Promise<void> {
		const body = rendered();
		report((await copyText(answer, body && richText(body))) ? 'copied' : 'failed');
	}

	/** The answer as plain words, as it reads aloud: no Markdown, no code. */
	function words(): string {
		const body = rendered();
		return (body && spokenText(body)) || answer;
	}

	async function toggleVoice(): Promise<void> {
		if (reading) return stopReading(voice);
		if (!(await readAloud(voice, words(), currentLocaleCode()))) report('failed');
	}

	async function run(act: () => Promise<boolean>): Promise<void> {
		if (!(await act())) report('failed');
	}
</script>

{#snippet action(
	label: string,
	Icon: typeof CopyIcon,
	testid: string,
	onclick: () => void,
	pressed?: boolean
)}
	<Button
		type="button"
		variant="ghost"
		size="icon-xs"
		class="size-6"
		aria-label={label}
		title={label}
		aria-pressed={pressed}
		data-testid={testid}
		{onclick}
	>
		<Icon aria-hidden="true" class="size-4" />
	</Button>
{/snippet}

<div
	bind:this={row}
	class="-ml-1 flex items-center gap-1.5 text-xs text-muted-foreground"
	data-testid="chat-actions"
>
	{@render action(
		status === 'copied' ? m['chat.actions.copied']() : m['chat.actions.copy'](),
		status === 'copied' ? CheckIcon : CopyIcon,
		'chat-copy',
		() => void copy()
	)}
	{#if onbranch}
		{@render action(m['chat.actions.branch'](), BranchIcon, 'chat-branch', () => void run(onbranch))}
	{/if}
	{#if onaside}
		{@render action(m['chat.actions.side'](), SideChatIcon, 'chat-side', () => void run(() => onaside(words())))}
	{/if}
	{#if onpin}
		{@render action(
			pinned ? m['chat.actions.unpin']() : m['chat.actions.pin'](),
			pinned ? PinnedIcon : PinIcon,
			'chat-pin',
			() => void run(onpin),
			pinned
		)}
	{/if}
	{@render action(
		reading ? m['chat.actions.stop_reading']() : m['chat.actions.read'](),
		reading ? SquareIcon : SpeakerIcon,
		'chat-read',
		() => void toggleVoice()
	)}
	<time
		class="ml-0.5"
		datetime={new Date(at * 1000).toISOString()}
		title={new Date(at * 1000).toLocaleString(currentLocaleCode())}
		data-testid="chat-age">{relativeTime(at, currentLocaleCode(), now)}</time
	>
	<span role="status" class={status === 'failed' ? 'text-destructive' : 'sr-only'}>
		{#if status === 'copied'}{m['chat.actions.copied']()}{:else if status === 'failed'}{m[
				'chat.actions.failed'
			]()}{/if}
	</span>
</div>
