<script lang="ts">
	// THE TODAY SURFACE (the day sheet round, plan 04): one text field, three
	// optional controls, the day's entries, the targets as progress, and the
	// one act that copies the sheet for someone else. Nothing explains itself
	// in prose.
	//
	// The states are DISTINCT and never share a rendering — the journey
	// page's machine, reused:
	//   loading   — the read is in flight (the skeleton block)
	//   live      — the kernel answered with the day (the only state with
	//               entry rows)
	//   empty     — the kernel said nothing is filed yet (a FACT, named with
	//               what to do)
	//   offline   — the kernel could not be reached (a NAMED state, never an
	//               empty day)
	//   refused   — the kernel refused (with its reason)
	//   malformed — an answer this page cannot prove.
	//
	// THE LAWS THIS PAGE OBEYS:
	// - The composer NEVER clears on failure: an offline or refused add keeps
	//   the text in the field and says what happened in a role="alert" line.
	// - Adding is optimistic-free: the entry appears when the kernel's 201
	//   returns, then the day re-reads. The list is the kernel's fact, never
	//   a local guess (the review page's rule).
	// - The day is LOCAL: every read and write names the day string from
	//   `today-day.ts` (the plain module — no Date instances in components).
	// - Correct and remove are INLINE (decision 8): a person who mistypes an
	//   entry and cannot fix it stops filing.
	// - Copy confirms BEFORE it leaves the page: the dialog opens first, and
	//   `Copy` calls the share route once.
	// - No `{@html}` anywhere: every interpolated value is a text node.
	import { onMount } from 'svelte';
	import { m } from '$paraglide/messages.js';
	import { getLocale } from '$paraglide/runtime.js';
	import { wireFaultMessage } from '#lib/api/wire-fault.js';
	import type { WireFault } from '#lib/api/client.js';
	import {
		ENTRY_KINDS,
		checkIn,
		createEntry,
		deleteEntry,
		readDaySheet,
		shareDaySheet,
		updateEntry,
		type EntryKind,
		type SheetEntry,
		type WorkTarget
	} from '#lib/api/work.js';
	import { minutesLabel, todayDayString, todayTitle } from '#lib/shell/today-day.js';
	import { Alert } from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import { Input } from '#lib/components/ui/input/index.js';
	import { Skeleton } from '#lib/components/ui/skeleton/index.js';
	import MessageSquareIcon from '@lucide/svelte/icons/message-square';
	import FileTextIcon from '@lucide/svelte/icons/file-text';
	import Link2OffIcon from '@lucide/svelte/icons/link-2-off';

	type View =
		| { kind: 'loading' }
		| {
			kind: 'live';
			entries: readonly SheetEntry[];
			minutes: number | null;
			count: number;
			targets: readonly WorkTarget[];
		}
		| { kind: 'empty' }
		| { kind: 'offline'; fault: WireFault }
		| { kind: 'refused'; status: number | null; fault: WireFault }
		| { kind: 'malformed' };

	let view = $state<View>({ kind: 'loading' });
	let generation = 0;

	// ── the composer ─────────────────────────────────────────────────────
	let composer = $state('');
	let composerKind = $state<EntryKind>('ticket');
	let composerMinutes = $state('');
	let filing = $state(false);
	// The filed entry's announcement: a role="status" line that renders ONCE
	// per successful add (never aria-live on the list — every re-read would
	// re-announce the day).
	let filedNote = $state(false);
	// The add's failure line: the composer keeps its text and the page names
	// the fault (role="alert").
	let addFault = $state<string | null>(null);
	// The draft handoff's announcement: names where the prefilled text came
	// from, once, through role="status" (the design law: the screen says it).
	let draftedNote = $state(false);

	// ── the inline correction ────────────────────────────────────────────
	let editingId = $state<number | null>(null);
	let editDraft = $state('');
	let editMinutes = $state('');
	// ── the share's confirmation (copy confirms before it leaves the page)
	let shareDialogOpen = $state(false);
	let sharing = $state(false);
	let shareDone = $state(false);
	let shareFault = $state<string | null>(null);

	const kindOptions = ENTRY_KINDS;

	function refusalMessage(status: number | null, fault: WireFault): string {
		if (status === 401) return m['today.refused.unauthorized']();
		if (status !== null) return m['today.refused.status']({ status: String(status) });
		return wireFaultMessage(fault);
	}

	async function load(): Promise<void> {
		const current = ++generation;
		const day = todayDayString();
		// THE SHEET IS THE DAY'S ONE READ: entries, totals and the open targets
		// with their progress arrive folded (plan 03's read model). No second
		// day-shaped read exists on this page.
		const sheet = await readDaySheet(day);
		if (current !== generation) return;
		if (sheet.kind === 'ok') {
			if (sheet.sheet.entries.length === 0) {
				view = { kind: 'empty' };
				return;
			}
			view = {
				kind: 'live',
				entries: sheet.sheet.entries,
				minutes: sheet.sheet.totals.minutes,
				count: sheet.sheet.totals.entries,
				targets: sheet.sheet.targets
			};
			return;
		}
		if (sheet.kind === 'offline') {
			view = { kind: 'offline', fault: sheet.fault };
			return;
		}
		if (sheet.kind === 'refused') {
			view = { kind: 'refused', status: sheet.status, fault: sheet.fault };
			return;
		}
		view = { kind: 'malformed' };
	}

	// The day is the page's OWN clock: computed once at mount and re-stamped
	// at each act (a turn of the day is a new page load's fact; the plan's
	// law: one day per read). No reactive midnight watch.
	let day = $state('');
	let title = $state('');

	function stampDay(): void {
		const seconds = Math.floor(Date.now() / 1000);
		day = todayDayString();
		title = todayTitle(seconds, getLocale());
	}

	/** THE ONE-SHOT DRAFT HANDOFF (plan 05, decision 9): the chat page's
	 * "Add from this chat" act writes the conversation's first message here;
	 * the Today page reads it ONCE at mount into the composer — editable,
	 * never auto-submitted — and clears it. sessionStorage: session-scoped
	 * like the sidebar's posture, never a persistent setting. */
	const DRAFT_KEY = 'stewardmem.today.draft';

	function readDraft(): string {
		if (typeof window === 'undefined') return '';
		try {
			return window.sessionStorage.getItem(DRAFT_KEY) ?? '';
		} catch {
			return '';
		}
	}

	function clearDraft(): void {
		try {
			window.sessionStorage.removeItem(DRAFT_KEY);
		} catch {
			// private mode: nothing stored, nothing to clear
		}
	}

	onMount(() => {
		stampDay();
		// The draft handoff (plan 05): prefill the composer, NAME the
		// prefill (the person knows where the text came from), clear the
		// handoff. NOTHING IS FILED — the draft waits for the person's own
		// submit, exactly the decision's law (editable, never auto-submitted).
		const draft = readDraft();
		if (draft.length > 0) {
			composer = draft;
			composerKind = 'chat';
			draftedNote = true;
			clearDraft();
		}
		void load();
		return () => {
			generation += 1;
		};
	});

	/** THE COMPOSER NEVER CLEARS ON FAILURE. The field keeps its text on an
	 * offline or refused add; the alert line names the fault. The entry
	 * appears only after the kernel's 201, then the day re-reads. */
	async function file(event: SubmitEvent): Promise<void> {
		event.preventDefault();
		const text = composer.trim();
		if (text.length === 0 || filing) return;
		filing = true;
		addFault = null;
		filedNote = false;
		const minutesRaw = composerMinutes.trim();
		const minutes = minutesRaw === '' ? undefined : Number(minutesRaw);
		if (minutesRaw !== '' && (!Number.isInteger(minutes) || (minutes ?? 0) < 1)) {
			filing = false;
			addFault = m['today.minutes.invalid']();
			return;
		}
		stampDay();
		const outcome = await createEntry({
			day,
			kind: composerKind,
			text,
			minutes
		});
		filing = false;
		if (outcome.kind === 'ok') {
			// The field clears only on SUCCESS — the kernel has the row, the
			// re-read carries it.
			composer = '';
			composerMinutes = '';
			filedNote = true;
			await load();
			return;
		}
		if (outcome.kind === 'offline') {
			addFault = m['today.offline']();
			return;
		}
		if (outcome.kind === 'refused') {
			addFault =
				outcome.status !== null
					? m['today.filed_failed']({ status: String(outcome.status) })
					: wireFaultMessage(outcome.fault);
			return;
		}
		addFault = m['today.malformed']();
	}

	// ── inline correct (decision 8) ──────────────────────────────────────
	function startEdit(entry: SheetEntry): void {
		editingId = entry.id;
		editDraft = entry.text;
		editMinutes = entry.minutes === null ? '' : String(entry.minutes);
		addFault = null;
	}

	function cancelEdit(): void {
		editingId = null;
		editDraft = '';
		editMinutes = '';
	}

	async function commitEdit(): Promise<void> {
		const id = editingId;
		const text = editDraft.trim();
		if (id === null || text.length === 0) return;
		const minutesRaw = editMinutes.trim();
		const minutes = minutesRaw === '' ? null : Number(minutesRaw);
		if (minutesRaw !== '' && (!Number.isInteger(minutes) || (minutes ?? 0) < 1)) {
			addFault = m['today.minutes.invalid']();
			return;
		}
		const outcome = await updateEntry(id, { text, minutes });
		if (outcome.kind === 'ok') {
			cancelEdit();
			await load();
			return;
		}
		addFault =
			outcome.kind === 'offline'
				? m['today.offline']()
				: outcome.kind === 'refused'
					? m['today.filed_failed']({ status: String(outcome.status ?? 0) })
					: m['today.malformed']();
	}

	async function remove(entry: SheetEntry): Promise<void> {
		const outcome = await deleteEntry(entry.id);
		if (outcome.kind === 'ok') {
			await load();
			return;
		}
		addFault =
			outcome.kind === 'offline'
				? m['today.offline']()
				: outcome.kind === 'refused'
					? m['today.filed_failed']({ status: String(outcome.status ?? 0) })
					: m['today.malformed']();
	}

	// ── the flag target's one act ────────────────────────────────────────
	async function done(target: WorkTarget): Promise<void> {
		const outcome = await checkIn(target.id, true);
		if (outcome.kind === 'ok') {
			await load();
			return;
		}
		addFault =
			outcome.kind === 'offline'
				? m['today.offline']()
				: outcome.kind === 'refused'
					? m['today.filed_failed']({ status: String(outcome.status ?? 0) })
					: m['today.malformed']();
	}

	// ── the share: the dialog confirms BEFORE anything leaves the page ──
	function askShare(): void {
		shareDone = false;
		shareFault = null;
		shareDialogOpen = true;
	}

	function cancelShare(): void {
		shareDialogOpen = false;
	}

	async function copyShare(): Promise<void> {
		if (sharing) return;
		sharing = true;
		shareFault = null;
		stampDay();
		const outcome = await shareDaySheet(day);
		sharing = false;
		if (outcome.kind !== 'ok') {
			shareFault =
				outcome.kind === 'offline'
					? m['today.offline']()
					: outcome.kind === 'refused'
						? m['today.share.failed']()
						: m['today.malformed']();
			return;
		}
		// Clipboard inside the webview (`navigator.clipboard.writeText`). The
		// browser fallback is the page's degradation: a copy that cannot run
		// is NAMED, never silent. Never a new Tauri plugin for this.
		try {
			await navigator.clipboard.writeText(outcome.text);
			shareDone = true;
			shareDialogOpen = false;
		} catch {
			shareFault = m['today.share.failed']();
		}
	}
	// The kind's sentence, resolved against the closed list the compiler
	// checks: each kind maps to its catalog key, and an unknown kind (the
	// list is closed kernel-side, so unreachable) renders the raw value.
	const KIND_KEYS: Record<EntryKind, () => string> = {
		ticket: () => m['today.kind.ticket'](),
		call: () => m['today.kind.call'](),
		chat: () => m['today.kind.chat'](),
		email: () => m['today.kind.email'](),
		meeting: () => m['today.kind.meeting'](),
		admin: () => m['today.kind.admin'](),
		task: () => m['today.kind.task'](),
		other: () => m['today.kind.other']()
	};
	function kindSentence(kind: string): string {
		return KIND_KEYS[kind as EntryKind]?.() ?? kind;
	}
	// The linked entry's title line (plan 05 §3): the target's own title
	// when it still resolves; "removed" when it does not — the entry is
	// still the person's true statement, and the sheet never fails on a
	// dangling link. The icon names the link's TYPE (decoration, aria-hidden;
	// the sentence carries the meaning).
	function linkSentence(entry: SheetEntry): string {
		if (entry.link === null) return '';
		if (!entry.link.resolved) return m['today.link.removed']();
		return entry.link.title ?? '';
	}
</script>

<div class="grid gap-5" data-testid="today-surface">
	<div class="flex flex-wrap items-baseline justify-between gap-2">
		<div>
			<h1 data-testid="today-title">{m['today.title']()} · {title}</h1>
			<p class="text-muted-foreground">{m['today.subtitle']()}</p>
		</div>
		<p class="text-xs text-muted-foreground" data-testid="today-totals">
			{#if view.kind === 'live'}
				{m['today.entries_count']({ count: view.count })}
				{#if view.minutes !== null}
					· {minutesLabel(view.minutes)} {m['today.time_recorded']()}
				{:else}
					· {m['today.no_time_recorded']()}
				{/if}
			{/if}
		</p>
	</div>

	<!-- The composer: one text field plus three optional controls. Enter
	     adds (a real submit button in a form). THE TEXT STAYS on an offline
	     or refused add; the alert below the form names the fault. -->
	<form class="grid gap-2" onsubmit={file} data-testid="today-composer">
		<div class="flex flex-wrap items-end gap-2">
			<label class="grid min-w-0 flex-1 gap-1 text-sm">
				<span class="sr-only">{m['today.composer.label']()}</span>
				<Input
					bind:value={composer}
					placeholder={m['today.composer.placeholder']()}
					aria-label={m['today.composer.label']()}
					aria-invalid={addFault !== null}
					data-testid="today-text-input"
				/>
			</label>
			<label class="grid gap-1 text-sm">
				<span class="sr-only">{m['today.kind']()}</span>
				<select
					bind:value={composerKind}
					aria-label={m['today.kind']()}
					data-testid="today-kind-select"
					class="h-8 rounded-md border border-input bg-background px-2 text-sm"
				>
					{#each kindOptions as kind (kind)}
						<option value={kind}>{KIND_KEYS[kind]()}</option>
					{/each}
				</select>
			</label>
			<label class="grid gap-1 text-sm">
				<span class="sr-only">{m['today.minutes']()}</span>
				<Input
					type="number"
					min={1}
					max={1440}
					bind:value={composerMinutes}
					placeholder={m['today.minutes']()}
					aria-label={m['today.minutes']()}
					data-testid="today-minutes-input"
				/>
			</label>
			<Button type="submit" size="sm" disabled={composer.trim().length === 0 || filing} data-testid="today-add">
				{m['today.add']()}
			</Button>
		</div>
		{#if draftedNote}
			<p role="status" data-testid="today-drafted">{m['today.drafted_from_chat']()}</p>
		{/if}
		{#if addFault !== null}
			<p role="alert" data-testid="today-add-fault">{addFault}</p>
		{/if}
		{#if filedNote}
			<p role="status" data-testid="today-filed">{m['today.filed_ok']()}</p>
		{/if}
	</form>

	{#if view.kind === 'loading'}
		<div aria-busy="true" data-testid="today-loading">
			<span class="sr-only" role="status">{m['today.loading']()}</span>
			<div class="space-y-3" aria-hidden="true">
				<Skeleton class="h-12 w-full rounded-lg" />
				<Skeleton class="h-12 w-full rounded-lg" />
				<Skeleton class="h-12 w-full rounded-lg" />
			</div>
		</div>
	{:else if view.kind === 'empty'}
		<p role="status" data-testid="today-empty">{m['today.empty']()}</p>
	{:else if view.kind === 'offline'}
		<Alert role="status" data-testid="today-offline">
			<p class="font-medium">{m['today.offline.title']()}</p>
			<p data-testid="today-offline-reason">{wireFaultMessage(view.fault)}</p>
		</Alert>
		<Button variant="outline" size="sm" onclick={() => void load()} data-testid="today-retry">
			{m['today.retry']()}
		</Button>
	{:else if view.kind === 'refused'}
		<Alert variant="destructive" role="alert" data-testid="today-refused">
			<p class="font-medium">{m['today.refused.title']()}</p>
			<p data-testid="today-refused-reason">{refusalMessage(view.status, view.fault)}</p>
		</Alert>
		<Button variant="outline" size="sm" onclick={() => void load()} data-testid="today-retry">
			{m['today.retry']()}
		</Button>
	{:else if view.kind === 'malformed'}
		<Alert variant="destructive" role="alert" data-testid="today-malformed">
			{m['today.malformed']()}
		</Alert>
		<Button variant="outline" size="sm" onclick={() => void load()} data-testid="today-retry">
			{m['today.retry']()}
		</Button>
	{:else if view.kind === 'live'}
		<!-- The day's entries, oldest at the top near the composer: the page
		     reads like a conversation the person is having with their own day.
		     NO aria-live on the list — the re-read would re-announce the day;
		     the filed line above announces once. -->
		<ul class="grid gap-2" data-testid="today-entries">
			{#each view.entries as entry (entry.id)}
				<li class="grid gap-1 rounded-lg border p-3" data-testid="today-entry">
					{#if editingId === entry.id}
						<!-- Inline correct: text + minutes, the same fences as the
						     composer; Cancel discards the draft. -->
						<div class="grid gap-2">
							<Input
								bind:value={editDraft}
								aria-label={m['today.edit.label']()}
								data-testid="today-edit-input"
							/>
							<div class="flex flex-wrap items-center gap-2">
								<Input
									type="number"
									min={1}
									max={1440}
									bind:value={editMinutes}
									placeholder={m['today.minutes']()}
									aria-label={m['today.minutes']()}
									class="w-24"
									data-testid="today-edit-minutes"
								/>
								<Button type="button" size="sm" onclick={() => void commitEdit()} data-testid="today-edit-save">
									{m['today.edit.save']()}
								</Button>
								<Button type="button" size="sm" variant="outline" onclick={cancelEdit} data-testid="today-edit-cancel">
									{m['today.edit.cancel']()}
								</Button>
							</div>
						</div>
					{:else}
						<div class="flex flex-wrap items-baseline gap-2">
							<p class="min-w-0 flex-1 text-sm" data-testid="today-entry-text">{entry.text}</p>
							{#if entry.client.length > 0}
								<span class="text-xs text-muted-foreground" data-testid="today-entry-client">{entry.client}</span>
							{/if}
							{#if entry.ref.length > 0}
								<span class="font-mono text-xs text-muted-foreground" data-testid="today-entry-ref">{entry.ref}</span>
							{/if}
							{#if entry.minutes !== null}
								<span class="text-xs text-muted-foreground" data-testid="today-entry-minutes">{entry.minutes} min</span>
							{/if}
							{#if entry.link}
								<!-- The link's title line (plan 05): the target's own
								     title, or "removed" for an erased target. The
								     icon is decoration; the sentence carries it. -->
								<span class="flex items-center gap-1 text-xs text-muted-foreground" data-testid="today-entry-link" data-resolved={entry.link.resolved}>
									{#if entry.link.resolved}
										{#if entry.link.type === 'chat'}
											<MessageSquareIcon aria-hidden="true" class="size-3" />
										{:else}
											<FileTextIcon aria-hidden="true" class="size-3" />
										{/if}
									{:else}
										<Link2OffIcon aria-hidden="true" class="size-3" />
									{/if}
									<span>{linkSentence(entry)}</span>
								</span>
							{/if}
							<span class="text-xs text-muted-foreground" data-testid="today-entry-kind">{kindSentence(entry.kind)}</span>
						</div>
						<div class="flex gap-1">
							<Button type="button" size="sm" variant="ghost" onclick={() => startEdit(entry)} data-testid="today-entry-correct">
								{m['today.edit']()}
							</Button>
							<Button type="button" size="sm" variant="ghost" onclick={() => void remove(entry)} data-testid="today-entry-remove">
								{m['today.remove']()}
							</Button>
						</div>
					{/if}
				</li>
			{/each}
		</ul>

		{#if view.targets.length > 0}
			<!-- Targets: a progress bar for a count target (the TEXT is the
			     accessible value, the bar is decorative), one Done button for a
			     flag target. -->
			<section class="grid gap-2" data-testid="today-targets">
				<h2 class="text-sm font-semibold">{m['today.targets']()}</h2>
				{#each view.targets as target (target.id)}
					<div class="grid gap-1 rounded-lg border p-3" data-testid="today-target">
						<div class="flex flex-wrap items-center gap-2">
							<p class="min-w-0 flex-1 text-sm" data-testid="today-target-label">{target.label}</p>
							{#if target.kind === 'count'}
								<span data-testid="today-target-progress">
									{m['today.target.of']({ current: target.progress.current, target: target.progress.target })}
								</span>
							{:else if target.progress.reached}
								<span data-testid="today-target-state">{m['today.target.done']()}</span>
							{:else if target.progress.current > 0}
								<span data-testid="today-target-state">{m['today.target.not_done']()}</span>
							{:else}
								<span data-testid="today-target-state">{m['today.target.not_checked_in']()}</span>
							{/if}
						</div>
						{#if target.kind === 'count'}
							<!-- Decorative bar: aria-hidden, the text above carries the
							     value (the design law: the raw count is the accessible
							     value). -->
							<div
								class="h-1.5 w-full overflow-hidden rounded-full bg-surface-2"
								aria-hidden="true"
								data-testid="today-target-bar"
							>
								<div
									class="h-full rounded-full bg-brand"
									style="width: {target.progress.target > 0
										? Math.min(100, Math.round((target.progress.current / target.progress.target) * 100))
										: 0}%"
								></div>
							</div>
						{:else if !target.progress.reached}
							<div>
								<Button type="button" size="sm" onclick={() => void done(target)} data-testid="today-target-done">
									{m['today.target.done_action']()}
								</Button>
							</div>
						{/if}
					</div>
				{/each}
			</section>
		{/if}
	{/if}

	<!-- The one act that produces something for someone else. It confirms
	     first: the dialog opens, and Copy calls the share route once. -->
	<Button type="button" size="sm" variant="outline" class="w-fit" onclick={askShare} data-testid="today-share">
		{m['today.share']()}
	</Button>

	{#if shareDialogOpen}
		<div
			class="fixed inset-0 z-50 grid place-items-center bg-background/80 p-4"
			role="presentation"
			data-testid="today-share-dialog"
		>
			<div
				role="dialog"
				aria-modal="true"
				aria-labelledby="today-share-title"
				class="grid w-full max-w-md gap-3 rounded-lg border bg-popover p-4 text-popover-foreground shadow-md"
			>
				<h2 id="today-share-title" class="text-base font-semibold" data-testid="today-share-title">
					{m['today.share.confirm_title']({ day: title })}
				</h2>
				<p class="text-sm text-muted-foreground" data-testid="today-share-body">
					{m['today.share.confirm_body']()}
				</p>
				{#if shareFault !== null}
					<p role="alert" data-testid="today-share-fault">{shareFault}</p>
				{/if}
				<div class="flex justify-end gap-2">
					<Button type="button" size="sm" variant="outline" onclick={cancelShare} data-testid="today-share-cancel">
						{m['today.share.cancel']()}
					</Button>
					<Button type="button" size="sm" disabled={sharing} onclick={() => void copyShare()} data-testid="today-share-copy">
						{m['today.share.copy']()}
					</Button>
				</div>
			</div>
		</div>
	{/if}
	{#if shareDone}
		<p role="status" data-testid="today-share-copied">{m['today.share.copied']()}</p>
	{/if}
</div>
