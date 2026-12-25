<script lang="ts">
	// CG-12: the rerank tier's fact surface + its OWNED choice. The kernel
	// owns the truth (its `/health/db` echo is the honest snapshot of its
	// boot/lazy load decision); this section renders it and names who owns a
	// change. An older kernel that predates the echo reads `not-reported`
	// and the section says so instead of guessing a state (P-10). The READ
	// lives in `#lib/api/kernel-facts.ts` (the route-parity law); the poll
	// runs ONLY while the state is `loading` — 1.5 s cadence, stopped at
	// the terminal states — never a standing request. After an act the
	// facts are re-read every 2 s until the kernel is ready, off or failed,
	// for at most 2 minutes: a restarting kernel reads not-reported first.
	// An act still starting waits for its own state (ready for on, off for
	// off) and then says it was applied.
	//
	// The WRITE (the choice): a 0600 marker beside the posture marker, the
	// disclosed one-time model download, and a kernel restart — executed by
	// `rerank_set_enabled` on the Rust side. It is offered ONLY for kernels
	// the app OWNS: the direct channel (the store edition compiles the
	// write commands out — nothing can arm the tier in MAS, P-4) and a
	// non-external posture (an external kernel renders its facts read-only
	// and names who owns the change — P-9).
	//
	// The store edition renders NOTHING here: it has no reranker and no way to
	// get one, so a status line would name a fault the user cannot fix. The
	// section waits for the channel answer, so it never flashes there.
	import { m } from '$paraglide/messages.js';
	import { fetchRerankState, type RerankStateRead } from '#lib/api/kernel-facts.js';
	import { onMount } from 'svelte';

	type Posture = 'app' | 'service' | 'external';

	interface RerankPostureDto {
		chosen: boolean;
		staged: boolean;
		totalBytes: number;
		posture: Posture;
	}

	interface RerankOutcomeDto {
		outcome: string;
		detail?: string | null;
		error?: string | null;
	}

	let read = $state<RerankStateRead>({ state: 'not-reported' });
	let posture = $state<Posture | null>(null);
	let chosen = $state(false);
	let staged = $state(false);
	let disclosedBytes = $state(0);
	let canWrite = $state(false);
	let busy = $state(false);
	let outcome = $state<string | null>(null);
	let mounted = $state(true);
	let visible = $state(false);
	let settleRun = 0;

	const SETTLE_POLL_MS = 2_000;
	const SETTLE_LIMIT_MS = 120_000;

	function reveal(): void {
		visible = true;
		void poll();
	}

	onMount(() => {
		mounted = true;
		return () => {
			mounted = false;
		};
	});

	// The posture + choice read names who owns a change: `external` kernels
	// are somebody else's — the section stays facts-only for them. The write
	// affordance additionally requires the direct channel (the mas build's
	// write commands do not exist — an invoke would be a refused call, so
	// the affordance is gated on the channel, the run-mode section's own
	// pattern).
	onMount(async () => {
		try {
			const { invoke } = await import('@tauri-apps/api/core');
			const channel = await invoke('build_channel');
			if (channel === 'mas') return;
			reveal();
			if (channel !== 'direct') return;
			const dto = (await invoke('rerank_posture')) as RerankPostureDto;
			posture = dto.posture;
			chosen = dto.chosen;
			staged = dto.staged;
			disclosedBytes = dto.totalBytes;
			canWrite = dto.posture !== 'external';
		} catch {
			posture = null; // an older core or no Tauri: facts only, never a guess
			if (!visible) reveal();
		}
	});

	async function poll(): Promise<void> {
		while (mounted) {
			const r = await fetchRerankState();
			read = r;
			if (r.state !== 'loading') return; // terminal state — the poll stops
			await new Promise((res) => setTimeout(res, 1500));
		}
	}

	function settled(state: RerankStateRead['state']): boolean {
		return state === 'ready' || state === 'off' || state === 'failed';
	}

	async function settle(target?: 'ready' | 'off'): Promise<void> {
		settleRun += 1;
		const run = settleRun;
		const deadline = Date.now() + SETTLE_LIMIT_MS;
		while (mounted && run === settleRun) {
			read = await fetchRerankState();
			if (outcome === 'starting' && read.state === target) outcome = 'restarted';
			const awaiting = outcome === 'starting' && read.state !== 'failed';
			if ((settled(read.state) && !awaiting) || Date.now() >= deadline) return;
			await new Promise((res) => setTimeout(res, SETTLE_POLL_MS));
		}
	}

	function outcomeText(value: string): string {
		switch (value) {
			case 'restarted':
				return m['settings.rerank.applied']();
			case 'starting':
				return m['settings.rerank.applied_starting']();
			case 'saved':
				return posture === 'service' ? m['settings.rerank.saved']() : m['settings.rerank.saved_app']();
			case 'stopped':
				return m['settings.rerank.stopped']();
			case 'notRestarted':
				return m['settings.rerank.not_restarted']();
			case 'refused':
				return m['settings.rerank.external_hint']();
			default:
				return m['settings.rerank.failed_act']();
		}
	}

	/** The switch shows the kernel's reality: a failed act flips it back. */
	async function onToggle(input: HTMLInputElement): Promise<void> {
		await setEnabled(input.checked);
		input.checked = chosen;
	}

	async function setEnabled(enable: boolean): Promise<void> {
		if (!canWrite || busy) return;
		const { invoke } = await import('@tauri-apps/api/core');
		busy = true;
		outcome = null;
		try {
			const result = (await invoke('rerank_set_enabled', { enable })) as RerankOutcomeDto;
			outcome = result.outcome;
			const dto = (await invoke('rerank_posture')) as RerankPostureDto;
			chosen = dto.chosen;
			staged = dto.staged;
		} catch {
			outcome = 'failed';
		} finally {
			busy = false;
		}
		// The facts re-read after the act: the echo is the REALITY.
		void settle(enable ? 'ready' : 'off');
	}
</script>

{#if visible}
	<div class="grid gap-2">
		<div class="flex items-center justify-between gap-4">
			<h3 id="settings-rerank-heading" class="text-sm font-semibold">{m['settings.rerank.heading']()}</h3>
			{#if canWrite}
				<!-- `switch` makes WebKit draw the system's own toggle; an engine
				     without it draws a checkbox with the same semantics. -->
				<input
					type="checkbox"
					role="switch"
					{...{ switch: true }}
					checked={chosen}
					disabled={busy}
					aria-labelledby="settings-rerank-heading"
					data-testid="settings-rerank-toggle"
					onchange={(event) => onToggle(event.currentTarget)}
				/>
			{/if}
		</div>
		<p class="flex items-center gap-2 text-sm" data-testid="settings-rerank-state">
			{#if read.state === 'not-reported'}
				<span class="inline-block size-2 shrink-0 rounded-full bg-muted-foreground/40" aria-hidden="true"></span>
				{m['settings.rerank.not_reported']()}
			{:else if read.state === 'off'}
				<span class="inline-block size-2 shrink-0 rounded-full bg-muted-foreground/40" aria-hidden="true"></span>
				{m['settings.rerank.off']()}
			{:else if read.state === 'loading'}
				<span
					class="inline-block size-3 shrink-0 animate-spin rounded-full border-2 border-muted-foreground/30 border-t-foreground"
					aria-hidden="true"></span>
				{m['settings.rerank.loading']()}
			{:else if read.state === 'ready'}
				<span class="inline-block size-2 shrink-0 rounded-full bg-ok" aria-hidden="true"></span>
				{m['settings.rerank.ready']({ model: read.model ?? m['settings.rerank.fallback_name'](), topN: read.topN })}
			{:else}
				<span class="inline-block size-2 shrink-0 rounded-full bg-destructive" aria-hidden="true"></span>
				{m['settings.rerank.failed']()}
			{/if}
		</p>
		<p class="text-xs text-muted-foreground">{m['settings.rerank.hint']()}</p>
		{#if posture === 'external'}
			<p class="text-xs text-muted-foreground" data-testid="settings-rerank-external">
				{m['settings.rerank.external_hint']()}
			</p>
		{:else if canWrite}
			{#if !chosen && !staged}
				<p class="text-xs text-muted-foreground" data-testid="settings-rerank-disclose">
					{m['settings.rerank.disclose']({ bytes: `${Math.round(disclosedBytes / 1e6)} MB` })}
				</p>
			{/if}
			{#if outcome}
				<p class="text-xs text-muted-foreground" data-testid="settings-rerank-outcome">
					{outcomeText(outcome)}
				</p>
			{/if}
		{/if}
	</div>
{/if}
