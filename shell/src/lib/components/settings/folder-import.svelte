<script lang="ts">
	import { m } from '$paraglide/messages.js';
	import { fetchModelState } from '#lib/api/kernel-facts.js';
	import { notReady } from '#lib/shell/search-model.svelte.js';
	import { currentCredentialEpoch } from '#lib/shell/frame.svelte.js';

	type Folder = { id: string; root: string };
	type Walked = {
		ingested: number;
		skipped: number;
		failed: number;
		refused_total: number;
	};
	type Outcome = {
		id: string;
		light: 'reading' | 'asking' | 'blocked';
		errno: number | null;
		run: { report: Walked | null } | null;
		unreported: string | null;
	};

	let folders = $state<Folder[]>([]);
	let outcomes = $state<Outcome[]>([]);
	let busy = $state(false);
	let refusal = $state('');
	let unsearchable = $state(false);

	async function call<T>(command: string, args?: Record<string, unknown>): Promise<T> {
		const { invoke } = await import('@tauri-apps/api/core');
		return (await invoke(command, args)) as T;
	}

	const read = (outcome: Outcome) =>
		(outcome.run?.report?.ingested ?? 0) + (outcome.run?.report?.skipped ?? 0);
	const unread = (outcome: Outcome) =>
		(outcome.run?.report?.refused_total ?? 0) + (outcome.run?.report?.failed ?? 0);
	const waiting = (outcome: Outcome) => outcome.light !== 'reading';
	const sum = (count: (outcome: Outcome) => number) =>
		outcomes.reduce((total, outcome) => total + count(outcome), 0);

	let retryIds = $derived(
		outcomes.filter((outcome) => waiting(outcome) || unread(outcome) > 0).map((o) => o.id)
	);
	let unreported = $derived(outcomes.find((outcome) => outcome.unreported)?.unreported ?? '');

	async function refresh() {
		folders = (await call<Folder[] | null>('held_folders', { kind: 'workspace' })) ?? [];
	}

	async function readAgain() {
		outcomes = [];
		refusal = '';
		try {
			await refresh();
		} catch (error) {
			refusal = String(error);
		}
	}

	async function guarded(act: () => Promise<void>) {
		if (busy) return;
		busy = true;
		refusal = '';
		try {
			await act();
		} catch (error) {
			refusal = String(error);
		} finally {
			busy = false;
		}
	}

	async function importIds(ids: string[]): Promise<Outcome[]> {
		const done: Outcome[] = [];
		for (const id of ids) {
			done.push(await call<Outcome>('import_folder', { id }));
		}
		const { state } = await fetchModelState();
		unsearchable = done.some((outcome) => unread(outcome) > 0) && ['loading', 'failed'].includes(state);
		return done;
	}

	$effect(() => {
		void currentCredentialEpoch();
		void readAgain();
	});

	const addFolder = () =>
		guarded(async () => {
			await call('pick_folder', { kind: 'workspace' });
			await refresh();
		});

	const importAll = () =>
		guarded(async () => {
			outcomes = await importIds(folders.map((folder) => folder.id));
		});

	const retry = () =>
		guarded(async () => {
			const ids = retryIds;
			const asked = outcomes.filter(waiting).map((outcome) => outcome.id);
			if (asked.length > 0) await call('approve_folders', { ids: asked });
			const again = await importIds(ids);
			outcomes = outcomes.map((outcome) => again.find((o) => o.id === outcome.id) ?? outcome);
		});

	function lightOf(id: string): string {
		const light = outcomes.find((outcome) => outcome.id === id)?.light;
		if (light === 'reading') return m['settings.import.folders.light.reading']();
		if (light === 'asking') return m['settings.import.folders.light.asking']();
		if (light === 'blocked') return m['settings.import.folders.light.blocked']();
		return '';
	}
</script>

<div class="grid gap-2" data-testid="settings-folders">
	<h4 class="text-sm font-semibold">{m['settings.import.folders.heading']()}</h4>
	<p class="text-xs text-muted-foreground">{m['settings.import.folders.hint']()}</p>
	{#if folders.length === 0}
		<p class="text-xs text-muted-foreground">{m['settings.import.folders.none']()}</p>
	{:else}
		<ul class="grid gap-1 text-sm">
			{#each folders as folder (folder.id)}
				<li class="flex items-center gap-2">
					<span>{folder.root}</span>
					{#if lightOf(folder.id)}
						<span class="text-xs text-muted-foreground">{lightOf(folder.id)}</span>
					{/if}
				</li>
			{/each}
		</ul>
	{/if}
	<div class="flex items-center gap-2">
		<button
			type="button"
			class="text-sm"
			disabled={busy}
			onclick={addFolder}
			data-testid="settings-folders-add"
		>
			{m['settings.import.folders.add']()}
		</button>
		<button
			type="button"
			class="text-sm"
			disabled={busy || folders.length === 0}
			onclick={importAll}
			data-testid="settings-folders-run"
		>
			{m['settings.import.folders.run']()}
		</button>
	</div>
	{#if outcomes.length > 0}
		<p class="text-sm" role="status" data-testid="settings-folders-summary">
			{m['settings.import.folders.summary']({
				read: sum(read),
				unread: sum(unread),
				ask: outcomes.filter(waiting).length
			})}
		</p>
		{#if unsearchable}
			<p class="text-sm text-destructive" data-testid="settings-folders-model">{notReady()}</p>
		{/if}
		{#if outcomes.some(waiting)}
			<p class="text-xs text-muted-foreground">{m['settings.import.folders.ask']()}</p>
		{/if}
		{#if retryIds.length > 0}
			<button
				type="button"
				class="text-sm"
				disabled={busy}
				onclick={retry}
				data-testid="settings-folders-retry"
			>
				{m['settings.import.folders.retry']()}
			</button>
		{/if}
	{/if}
	{#if refusal || unreported}
		<p class="text-sm text-destructive" data-testid="settings-folders-refused">
			{m['settings.import.refused']({ reason: refusal || unreported })}
		</p>
	{/if}
</div>
