<script lang="ts">
	// W-2/W-4 — "How StewardMem runs": the one-time gate decision, re-runnable
	// here (the plan's law: a Settings SECTION, not a dead-end dialog). Every
	// transition ends in a NAMED outcome — installed, already installed, the
	// port's named holder, the uninstall's removed list and its OFFERED data
	// (never a silent deletion). Direct channel only: the store edition's
	// core has none of these commands (the config boundary compiles them
	// out), so this section renders nothing there — the mas-boundary pin
	// holds that shape.
	import { m } from '$paraglide/messages.js';
	import { onMount } from 'svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import DetectionCards from '#lib/components/settings/detection-cards.svelte';
	import type { DetectDto } from '#lib/detection.js';
	import { reasonOf } from '#lib/reason.js';
	import { kernelRefusal, startAppKernel } from '#lib/shell/app-kernel.js';
	import { noteCredentialChange } from '#lib/shell/frame.svelte.js';
	import { serviceRefusal, type ServiceRefused } from '#lib/shell/service-refusal.js';

	interface PostureDto {
		posture: 'app' | 'service' | 'external';
		url?: string | null;
		chosen: boolean;
		installed?: boolean;
	}

	interface InstallDto extends ServiceRefused {
		outcome: string;
	}

	interface UninstallDto {
		outcome: string;
		removed: string[];
		offered: string[];
		residue: string[];
		kind?: string | null;
	}

	let posture = $state<PostureDto | null>(null);
	let supported = $state(false);
	let busy = $state(false);
	let choice = $state<'app' | 'service' | 'external'>('app');
	let externalUrl = $state('');
	let externalInvalid = $state(false);
	let outcome = $state<{ kind: 'ok' | 'refused'; sentence: string } | null>(null);
	let detectReport = $state<DetectDto | null>(null);
	let ownKernel = $state<string | null>(null);
	let ownKernelDetail = $state<string | null>(null);
	let detailsOpened = false;

	const ANSWER_POLL_MS = 2_000;
	const ANSWER_LIMIT_MS = 120_000;
	const ANSWERED = new Set(['ready', 'started', 'alreadyRunning']);

	// W-T2 — the same report the gate's ONE screen shows, re-run beside the
	// same choice here. Loaded when Change unrolls (never on mount — the
	// section's posture read stays the only mount-time probe).
	async function loadDetections(again = false): Promise<void> {
		detailsOpened = true;
		if (!inTauri() || (detectReport !== null && !again)) return;
		try {
			const { invoke } = await import('@tauri-apps/api/core');
			detectReport = (await invoke('detect_cards')) as DetectDto;
		} catch {
			detectReport = null; // an older core: no cards, the choice stands
		}
	}
	let offeredPaths = $state<string[]>([]);

	/** An install or uninstall changes what answers on the port, so the
	 * report shown beside the choice is read again. */
	async function refreshDetections(): Promise<void> {
		if (detailsOpened) await loadDetections(true);
	}

	function inTauri(): boolean {
		return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
	}

	onMount(async () => {
		if (!inTauri()) return;
		try {
			const { invoke } = await import('@tauri-apps/api/core');
			if ((await invoke('build_channel')) !== 'direct') return;
			supported = true;
			posture = (await invoke('service_posture')) as PostureDto;
			choice = posture.posture;
			if (posture.posture === 'external' && posture.url) externalUrl = posture.url;
		} catch {
			// The core did not answer: the section stays inert rather than
			// pretending a posture it cannot see.
			posture = null;
		}
	});

	const installed = (p: PostureDto): boolean => p.installed ?? p.posture === 'service';

	function currentSentence(p: PostureDto): string {
		if (p.posture === 'service') {
			return installed(p)
				? m['settings.runmode.current.service']()
				: m['settings.runmode.current.missing']();
		}
		if (p.posture === 'external' && p.url) {
			return m['settings.runmode.current.external']({ url: p.url });
		}
		return installed(p) ? m['settings.runmode.stillInstalled']() : m['settings.runmode.current.app']();
	}

	/** The service's store takes the folders only once its kernel answers;
	 * asked earlier, the reconcile fails without a word. */
	async function reconcileWhenAnswered(
		invoke: (command: string, args?: Record<string, unknown>) => Promise<unknown>
	): Promise<void> {
		const deadline = Date.now() + ANSWER_LIMIT_MS;
		for (;;) {
			const status = (await invoke('kernel_status').catch(() => null)) as { state?: string } | null;
			if (status !== null && ANSWERED.has(status.state ?? '')) {
				await invoke('reconcile_folders').catch(() => null);
				return;
			}
			if (Date.now() >= deadline) return;
			await new Promise((res) => setTimeout(res, ANSWER_POLL_MS));
		}
	}

	/** After the service is gone the app runs its own kernel, started the
	 * way the start check starts it; its streams open from that start. */
	async function startOwnKernel(invoke: Parameters<typeof startAppKernel>[0]): Promise<void> {
		ownKernel = m['settings.runmode.appStarting']();
		ownKernelDetail = null;
		const notStarted = (kind: string, detail: string | null | undefined) => {
			ownKernel = m['settings.runmode.appNotStarted']({ error: kernelRefusal(kind) });
			ownKernelDetail = detail || null;
		};
		try {
			const { kind, status } = await startAppKernel(invoke, true);
			if (kind === 'started') ownKernel = m['settings.runmode.appStarted']();
			else notStarted(kind === 'other' ? (status.kind ?? 'unknown') : kind, status.lastError);
		} catch (error) {
			notStarted('startFailed', reasonOf(error));
		}
		noteCredentialChange();
	}

	async function refuse(
		invoke: (command: string) => Promise<unknown>,
		told: ServiceRefused,
		frame: (told: { error: string }) => string
	): Promise<void> {
		outcome = { kind: 'refused', sentence: serviceRefusal(told, frame) };
		posture = ((await invoke('service_posture').catch(() => null)) as PostureDto | null) ?? posture;
	}

	function settle(next: PostureDto): void {
		posture = next;
		choice = next.posture;
	}

	async function apply(kind: 'app' | 'service' | 'external'): Promise<void> {
		if (!inTauri() || busy) return;
		if (kind === 'app') {
			await uninstall();
			return;
		}
		const { invoke } = await import('@tauri-apps/api/core');
		busy = true;
		outcome = null;
		try {
			if (kind === 'external') {
				const url = externalUrl.trim();
				if (!isLoopbackUrl(url)) {
					externalInvalid = true;
					return;
				}
				externalInvalid = false;
				await invoke('store_service_posture', { posture: 'external', url });
				outcome = {
					kind: 'ok',
					sentence: m['settings.runmode.current.external']({ url })
				};
				settle({ posture: 'external', url, chosen: true, installed: posture !== null && installed(posture) });
				return;
			}
			await invoke('read_folders').catch(() => null);
			await invoke('store_service_posture', { posture: kind });
			const install = (await invoke('service_install')) as InstallDto;
			const installedSentence: Record<string, () => string> = {
				installed: () => m['posture.outcome.installed'](),
				alreadyInstalled: () => m['posture.outcome.alreadyInstalled'](),
				starting: () => m['posture.outcome.starting']()
			};
			const sentence = installedSentence[install.outcome];
			if (sentence !== undefined) {
				if (install.outcome === 'starting') {
					void reconcileWhenAnswered(invoke).then(noteCredentialChange);
				} else {
					await invoke('reconcile_folders').catch(() => null);
					noteCredentialChange();
				}
				outcome = { kind: 'ok', sentence: sentence() };
				settle({ posture: 'service', url: null, chosen: true, installed: true });
				return;
			}
			await refuse(invoke, install, m['posture.outcome.refused']);
		} catch {
			await refuse(invoke, {}, m['settings.runmode.serviceError']);
		} finally {
			busy = false;
			if (kind === 'service') void refreshDetections();
		}
	}

	async function uninstall(): Promise<void> {
		if (!inTauri() || busy) return;
		const { invoke } = await import('@tauri-apps/api/core');
		busy = true;
		outcome = null;
		try {
			await invoke('store_service_posture', { posture: 'app' });
			const dto = (await invoke('service_uninstall')) as UninstallDto;
			if (dto.outcome === 'refused') {
				await refuse(invoke, dto, m['settings.runmode.serviceError']);
				return;
			}
			offeredPaths = dto.offered;
			settle({ posture: 'app', url: null, chosen: true, installed: false });
			void startOwnKernel(invoke);
			outcome = {
				kind: 'ok',
				sentence:
					dto.outcome === 'notInstalled'
						? m['settings.runmode.notInstalled']()
						: m['settings.runmode.uninstalled']({ removed: dto.removed.join(' · ') })
			};
		} catch {
			await refuse(invoke, {}, m['settings.runmode.serviceError']);
		} finally {
			busy = false;
			void refreshDetections();
		}
	}

	async function removeData(): Promise<void> {
		if (!inTauri() || busy) return;
		const { invoke } = await import('@tauri-apps/api/core');
		busy = true;
		try {
			await invoke('service_remove_data');
			offeredPaths = [];
			outcome = { kind: 'ok', sentence: m['settings.runmode.removed']() };
		} catch {
			// The removal names its own refusals; a failure here leaves the
			// offer standing rather than pretending the data is gone.
			outcome = { kind: 'refused', sentence: m['settings.runmode.removeFailed']() };
		} finally {
			busy = false;
		}
	}

	/** The wire's standing local-only law, mirrored at the choice's door
	 * (the authoritative check lives with the wire in client.ts). */
	function isLoopbackUrl(raw: string): boolean {
		try {
			const parsed = new URL(raw);
			if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') return false;
			const host = parsed.hostname;
			return host === '127.0.0.1' || host === 'localhost' || host === '[::1]' || host === '::1';
		} catch {
			return false;
		}
	}
</script>

{#if supported && posture !== null}
	<div class="grid gap-2" data-testid="settings-runmode">
		<h3 class="text-sm font-semibold">{m['settings.runmode.heading']()}</h3>
		<p class="text-sm text-muted-foreground" data-testid="settings-runmode-current">
			{currentSentence(posture)}
		</p>
		<details
			class="mt-1"
			ontoggle={(event) => {
				if (event.currentTarget.open) void loadDetections();
			}}
		>
			<summary class="cursor-pointer text-sm">{m['settings.runmode.choose']()}</summary>
			<div class="mt-2 grid gap-2">
				<label class="flex items-start gap-3 rounded-md border border-border p-3">
					<input
						type="radio"
						name="runmode"
						value="app"
						bind:group={choice}
						class="mt-1"
						data-testid="settings-runmode-app"
					/>
					<span>
						<span class="block text-sm font-medium">{m['posture.a.title']()}</span>
						<span class="block text-sm text-muted-foreground">{m['posture.a.detail']()}</span>
					</span>
				</label>
				<label class="flex items-start gap-3 rounded-md border border-border p-3">
					<input
						type="radio"
						name="runmode"
						value="service"
						bind:group={choice}
						class="mt-1"
						data-testid="settings-runmode-service"
					/>
					<span>
						<span class="block text-sm font-medium">{m['posture.b.title']()}</span>
						<span class="block text-sm text-muted-foreground">{m['posture.b.detail']()}</span>
					</span>
				</label>
				<label class="flex items-start gap-3 rounded-md border border-border p-3">
					<input
						type="radio"
						name="runmode"
						value="external"
						bind:group={choice}
						class="mt-1"
						data-testid="settings-runmode-external"
					/>
					<span>
						<span class="block text-sm font-medium">{m['posture.c.title']()}</span>
						<span class="block text-sm text-muted-foreground">{m['posture.c.detail']()}</span>
					</span>
				</label>
				<div class="grid gap-1">
					<label for="runmode-url" class="text-sm font-medium">
						{m['posture.c.urlLabel']()}
					</label>
					<input
						id="runmode-url"
						data-testid="settings-runmode-url"
						bind:value={externalUrl}
						disabled={choice !== 'external'}
						placeholder="http://127.0.0.1:8765"
						class="rounded-md border border-border bg-background px-3 py-2 text-sm disabled:opacity-50"
					/>
				</div>
				<div>
					<Button size="sm" onclick={() => void apply(choice)} disabled={busy}>
						{m['settings.runmode.apply']()}
					</Button>
				</div>
				{#if choice === 'external' && externalInvalid}
					<p class="text-sm text-destructive" role="alert">
						{m['posture.c.urlInvalid']()}
					</p>
				{/if}
				{#if choice === 'service'}
					<p class="text-xs text-muted-foreground" data-testid="settings-runmode-per-app">
						{m['settings.runmode.perApp']()}
					</p>
					<p class="text-xs text-muted-foreground">{m['posture.signal']()}</p>
				{/if}
				<DetectionCards report={detectReport} />
			</div>
		</details>

		{#if posture.posture === 'external' && installed(posture)}
			<p class="text-sm text-muted-foreground" data-testid="settings-runmode-still-installed">
				{m['settings.runmode.stillInstalled']()}
			</p>
		{/if}

		{#if posture.posture === 'service' || installed(posture)}
			<div class="mt-1">
				<Button variant="outline" size="sm" onclick={() => void uninstall()} disabled={busy}>
					{m['settings.runmode.uninstall']()}
				</Button>
			</div>
		{/if}

		{#if offeredPaths.length > 0}
			<div class="grid gap-1" data-testid="settings-runmode-offered">
				{#each offeredPaths as path (path)}
					<p class="text-sm text-muted-foreground">
						{m['settings.runmode.offeredData']({ path })}
					</p>
				{/each}
				<div>
					<Button variant="outline" size="sm" onclick={() => void removeData()} disabled={busy}>
						{m['settings.runmode.removeData']()}
					</Button>
				</div>
			</div>
		{/if}

		{#if outcome !== null}
			<p
				class="text-sm"
				role="status"
				aria-live="polite"
				data-testid="settings-runmode-outcome"
			>
				{outcome.sentence}
			</p>
		{/if}
		{#if ownKernel !== null}
			<p class="text-sm" role="status" aria-live="polite" data-testid="settings-runmode-kernel">
				{ownKernel}
			</p>
			{#if ownKernelDetail !== null}
				<p class="text-xs text-muted-foreground" data-testid="settings-runmode-kernel-detail">
					{m['gate.refused.lastError']()}: <code>{ownKernelDetail}</code>
				</p>
			{/if}
		{/if}
	</div>
{/if}
