<script lang="ts">
	// The coding path in one conversation, as one receipt block in the
	// transcript. The kernel decided the route from the message; this block
	// shows that decision in the user's language, runs the coding run in a
	// copy of the project, shows what it did, and asks for the yes before
	// anything reaches the user's files.
	//
	// It decides nothing itself: the route, the run and the apply are the
	// kernel's. The approve and reject verbs come from the page (the route
	// that reaches them), so the route census sees every write this surface
	// can make. NO `{@html}`: every value below is a text node.
	import { onDestroy, onMount } from 'svelte';
	import { m } from '$paraglide/messages.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import {
		codingRunSpine,
		toolArgumentsLine,
		type CodingProposal,
		type SpineRoute,
		type SpineTurn
	} from '#lib/chat/spine.js';
	import type { ChangeSetOutcome, RejectOutcome } from '#lib/api/coding.js';

	interface Props {
		route: SpineRoute;
		/** The user's own words (the objective of an unregistered route). */
		query: string;
		session?: string;
		approve: (id: number, digest: string) => Promise<ChangeSetOutcome>;
		reject: (id: number) => Promise<RejectOutcome>;
		answerFromMemory: (message: string) => void;
	}

	let { route, query, session, approve, reject, answerFromMemory }: Props = $props();

	type Phase =
		| { kind: 'choosing' }
		| { kind: 'running' }
		| { kind: 'ready'; proposal: CodingProposal }
		| { kind: 'deciding'; proposal: CodingProposal }
		| { kind: 'applied'; project: string; paths: readonly string[] }
		| { kind: 'rejected' }
		| { kind: 'not_applied'; proposal: CodingProposal; message: string }
		| { kind: 'no_change' }
		| { kind: 'stopped' }
		| { kind: 'failed'; message: string };

	let phase = $state<Phase>({ kind: 'choosing' });
	let project = $state<string | null>(null);
	let words = $state('');
	let tools = $state<{ name: string; args: string }[]>([]);
	let run: SpineTurn | null = null;

	const objective = $derived(route.path === 'unregistered' ? query : route.objective);

	function start(name: string): void {
		project = name;
		phase = { kind: 'running' };
		run = codingRunSpine(
			{ project: name, objective, ...(session !== undefined ? { session } : {}) },
			{
				onEvent: (event) => {
					switch (event.kind) {
						case 'delta':
							words += event.text;
							break;
						case 'tool_call':
							tools = [
								...tools,
								{ name: event.name, args: toolArgumentsLine(event.arguments, event.argumentsTruncated) }
							];
							break;
						case 'proposal': {
							const { kind: _kind, ...proposal } = event;
							phase = { kind: 'ready', proposal };
							break;
						}
						case 'ended':
							if (phase.kind === 'running') phase = { kind: 'no_change' };
							break;
						case 'error':
							phase = {
								kind: 'failed',
								message:
									event.code === 'contract_violation'
										? m['chat.stream.contract_violation']()
										: (event.message ?? event.code)
							};
							break;
						default:
							break;
					}
				},
				onRefusal: (refusal) => {
					phase = { kind: 'failed', message: refusal.message ?? refusal.code };
				},
				onTransportFault: () => {
					phase = { kind: 'failed', message: m['chat.coding.offline']() };
				}
			}
		);
	}

	function stop(): void {
		run?.abort();
		run = null;
		phase = { kind: 'stopped' };
	}

	async function decide(proposal: CodingProposal, yes: boolean): Promise<void> {
		phase = { kind: 'deciding', proposal };
		if (yes) {
			const outcome = await approve(proposal.proposalId, proposal.digest);
			if (outcome.kind === 'applied') {
				phase = { kind: 'applied', project: outcome.project, paths: outcome.paths };
			} else if (outcome.kind === 'offline') {
				phase = { kind: 'not_applied', proposal, message: m['chat.coding.offline']() };
			} else if (outcome.kind === 'refused') {
				phase = {
					kind: 'not_applied',
					proposal,
					message: outcome.message ?? outcome.code ?? String(outcome.status)
				};
			} else {
				phase = { kind: 'not_applied', proposal, message: m['chat.coding.unreadable']() };
			}
		} else {
			const outcome = await reject(proposal.proposalId);
			phase =
				outcome.kind === 'rejected'
					? { kind: 'rejected' }
					: {
							kind: 'not_applied',
							proposal,
							message:
								outcome.kind === 'offline'
									? m['chat.coding.offline']()
									: String(outcome.status ?? '')
						};
		}
	}

	function statusWord(status: 'added' | 'modified' | 'deleted'): string {
		if (status === 'added') return m['chat.coding.status_added']();
		if (status === 'modified') return m['chat.coding.status_modified']();
		return m['chat.coding.status_deleted']();
	}

	onMount(() => {
		if (route.path === 'coding') start(route.project);
	});
	onDestroy(() => run?.abort());
</script>

<div class="grid gap-2 rounded-xl border border-brand/50 p-4 text-sm" data-testid="chat-coding">
	{#if route.path === 'coding'}
		<p data-testid="chat-coding-route">{m['chat.coding.route_coding']({ project: route.project })}</p>
	{:else if route.path === 'ask'}
		<p data-testid="chat-coding-route">{m['chat.coding.route_ask']()}</p>
	{:else if route.path === 'interview'}
		<p data-testid="chat-coding-route">{m['chat.coding.route_interview']()}</p>
	{:else}
		<p data-testid="chat-coding-route">
			{m['chat.coding.route_unregistered']({ named: route.named })}
		</p>
	{/if}

	{#if phase.kind === 'choosing'}
		<div class="flex flex-wrap gap-2">
			{#if route.path === 'ask'}
				{#each route.candidates as candidate (candidate)}
					<Button size="sm" onclick={() => start(candidate)} data-testid="chat-coding-choose">
						{m['chat.coding.use_project']({ project: candidate })}
					</Button>
				{/each}
			{/if}
			<Button
				size="sm"
				variant="outline"
				onclick={() => answerFromMemory(objective)}
				data-testid="chat-coding-memory"
			>
				{m['chat.coding.answer_from_memory']()}
			</Button>
		</div>
	{:else if phase.kind === 'running'}
		<p role="status" aria-busy="true" class="text-muted-foreground" data-testid="chat-coding-progress">
			{m['chat.coding.working']({ project: project ?? '' })}
		</p>
		{#if tools.length > 0}
			<ul class="text-xs text-muted-foreground">
				{#each tools as tool, index (index)}
					<li>
						{m['chat.coding.tool']({ name: tool.name })}
						{#if tool.args.length > 0}
							<code class="break-all" data-testid="chat-coding-tool-args">{tool.args}</code>
						{/if}
					</li>
				{/each}
			</ul>
		{/if}
		{#if words.length > 0}
			<p class="whitespace-pre-wrap text-muted-foreground">{words}</p>
		{/if}
		<div>
			<Button size="sm" variant="outline" onclick={stop} data-testid="chat-coding-stop">
				{m['chat.coding.stop']()}
			</Button>
		</div>
	{:else if phase.kind === 'ready' || phase.kind === 'deciding' || phase.kind === 'not_applied'}
		<section class="grid gap-2" data-testid="chat-coding-receipt">
			<p class="font-semibold">{m['chat.coding.ready_title']({ project: phase.proposal.project })}</p>
			<ul class="text-xs">
				{#each phase.proposal.files as file (file.path)}
					<li><code>{file.path}</code> · {statusWord(file.status)}</li>
				{/each}
			</ul>
			<pre class="max-h-80 overflow-auto rounded-md bg-surface-2 p-2 text-xs">{phase.proposal.diff}</pre>
			{#if phase.proposal.diffTruncated}
				<p class="text-xs text-muted-foreground">{m['chat.coding.diff_truncated']()}</p>
			{/if}
			{#if phase.kind === 'not_applied'}
				<p role="status" data-testid="chat-coding-not-applied">
					{m['chat.coding.not_applied']({ message: phase.message })}
				</p>
			{/if}
			{#if phase.kind === 'ready'}
				{@const proposal = phase.proposal}
				<div class="flex flex-wrap gap-2">
					<Button size="sm" onclick={() => decide(proposal, true)} data-testid="chat-coding-approve">
						{m['chat.coding.approve']()}
					</Button>
					<Button
						size="sm"
						variant="outline"
						onclick={() => decide(proposal, false)}
						data-testid="chat-coding-reject"
					>
						{m['chat.coding.reject']()}
					</Button>
				</div>
			{/if}
		</section>
	{:else if phase.kind === 'applied'}
		<p role="status" data-testid="chat-coding-applied">
			{m['chat.coding.applied']({ project: phase.project, count: phase.paths.length })}
		</p>
		<ul class="text-xs">
			{#each phase.paths as path (path)}
				<li><code>{path}</code></li>
			{/each}
		</ul>
	{:else if phase.kind === 'rejected'}
		<p role="status" data-testid="chat-coding-rejected">{m['chat.coding.rejected']()}</p>
	{:else if phase.kind === 'no_change'}
		<p role="status">{m['chat.coding.no_change']()}</p>
	{:else if phase.kind === 'stopped'}
		<p role="status">{m['chat.coding.stopped']()}</p>
	{:else if phase.kind === 'failed'}
		<p role="status" data-testid="chat-coding-failed">
			{m['chat.coding.failed']({ message: phase.message })}
		</p>
	{/if}
</div>
