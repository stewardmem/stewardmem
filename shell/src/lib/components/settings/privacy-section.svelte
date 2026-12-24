<script lang="ts">
	import { m } from '$paraglide/messages.js';
	import { onMount } from 'svelte';
	import GrantList from '#lib/components/settings/grant-list.svelte';
	import { buildChannel, type BuildChannel } from '#lib/api/channel.js';
	import { platformCapabilities, privacyStep, type PrivacyStep } from '#lib/api/capabilities.js';
	import { ask, native } from '#lib/shell/native.js';

	type ReceiptRow = {
		process: string;
		posture: string;
		reads: string[];
		writes: string[];
		connects: string[];
		privacy_api: string[];
	};

	const PANE = 'x-apple.systempreferences:com.apple.preference.security?Privacy';
	const PRIVACY_POLICY_URL = 'https://stewardmem.com/privacy';

	let channel = $state<BuildChannel | null>(null);
	let step = $state<PrivacyStep | null>(null);
	let unopened = $state('');
	let receipt = $state<ReceiptRow[]>([]);

	async function open(url: string) {
		unopened = '';
		try {
			await ask('open_external_url', { url });
		} catch (error) {
			unopened = String(error);
		}
	}

	onMount(async () => {
		channel = await buildChannel();
		if (channel !== 'pwa') step = privacyStep((await platformCapabilities()).os_version);
		receipt = (await native<{ rows: ReceiptRow[] }>('permission_receipt'))?.rows ?? [];
	});

	function openPolicy(event: MouseEvent) {
		if (channel === 'pwa') return;
		event.preventDefault();
		void open(PRIVACY_POLICY_URL);
	}

	const parts = (row: ReceiptRow) => [
		{ label: m['settings.privacy.receipt.reads'](), items: row.reads },
		{ label: m['settings.privacy.receipt.writes'](), items: row.writes },
		{ label: m['settings.privacy.receipt.connects'](), items: row.connects },
		{ label: m['settings.privacy.receipt.system'](), items: row.privacy_api }
	];
</script>

<div class="grid gap-2" data-testid="settings-privacy">
	<h3 class="text-sm font-semibold">{m['settings.privacy.heading']()}</h3>
	<p class="text-xs text-muted-foreground">{m['settings.privacy.hint']()}</p>
	{#if step}
		<p class="text-xs text-muted-foreground" data-testid="settings-privacy-steps" data-branch={step}>
			{step === '27.3' ? m['settings.privacy.steps.limit']() : m['settings.privacy.steps.chosen']()}
		</p>
		<div>
			<button type="button" class="text-sm" onclick={() => open(PANE)} data-testid="settings-privacy-open">
				{m['settings.privacy.open']()}
			</button>
		</div>
		{#if step === '27.3'}
			<p class="text-xs text-muted-foreground" data-testid="settings-privacy-live-activities">
				{m['settings.privacy.liveActivities']()}
			</p>
		{/if}
	{/if}
	<div>
		<a class="text-sm underline" href={PRIVACY_POLICY_URL} target="_blank" rel="noreferrer" onclick={openPolicy}>
			{m['settings.privacy.policy']()}
		</a>
	</div>
	{#if unopened}
		<p class="text-sm text-destructive">{m['settings.grants.refused']({ reason: unopened })}</p>
	{/if}
	<GrantList
		kinds={['workspace', 'export']}
		add={channel === 'direct' ? 'workspace' : null}
		addLabel={m['settings.import.folders.add']()}
		empty={m['settings.import.folders.none']()}
		testid="settings-privacy"
	/>
	{#if channel === 'direct'}
		<p class="text-xs text-muted-foreground" data-testid="settings-privacy-not-enforced">
			{m['settings.privacy.notEnforced']()}
		</p>
	{:else if channel === 'mas'}
		<p class="text-xs text-muted-foreground" data-testid="settings-privacy-store-only">
			{m['settings.privacy.storeOnly']()}
		</p>
	{/if}
	{#if receipt.length > 0}
		<details class="mt-1" data-testid="settings-privacy-receipt">
			<summary class="cursor-pointer text-sm">{m['settings.privacy.receipt.heading']()}</summary>
			<div class="mt-2 grid gap-3">
				{#each receipt as row (`${row.process} ${row.posture}`)}
					<div class="grid gap-1 text-xs">
						<p class="text-sm font-medium">{row.process}, {row.posture}</p>
						{#each parts(row) as part (part.label)}
							{#if part.items.length > 0}
								<p class="text-muted-foreground">{part.label}</p>
								<ul class="grid gap-0.5 pl-3">
									{#each part.items as item (item)}
										<li>{item}</li>
									{/each}
								</ul>
							{/if}
						{/each}
					</div>
				{/each}
			</div>
		</details>
	{/if}
</div>
