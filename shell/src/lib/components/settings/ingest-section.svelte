<script lang="ts">
	// The knowledge ingest doors as a settings section: pasted text, a
	// markdown document, or a PDF file, through the SAME three routes the
	// kernel serves everywhere (`/ingest/memory`, `/ingest/markdown`,
	// `/ingest/document`). The write posture is the KERNEL's, not this
	// form's: under review the kernel answers 202 with proposals and the
	// section says exactly that, never "stored". On the store edition, and
	// when the edition cannot be read, text typed here is always a proposal
	// (`#lib/api/propose.js`).
	//
	// The typed contract (`#lib/api/ingest.js`) makes the two success arms
	// distinct and refuses to call a 202 a landing, so this markup only
	// renders what the outcome union names: landed, proposed, refused,
	// offline, malformed. HTTP routes, both channels: the form is NOT gated
	// on the Tauri runtime; a dead kernel is `offline`, honestly.
	import { onMount } from 'svelte';
	import { m } from '$paraglide/messages.js';
	import { NOT_READY, notReady } from '#lib/shell/search-model.svelte.js';
	import {
		INGEST_MAX_BYTES,
		MARKDOWN_CONTENT_MAX,
		ingestDocument,
		ingestMarkdown,
		ingestMemory,
		type IngestOutcome
	} from '#lib/api/ingest.js';
	import { readEdition, type Edition } from '#lib/api/channel.js';
	import {
		EDITION_UNREAD,
		PROPOSAL_CONTENT_MAX,
		proposeMemory,
		type ProposeOutcome
	} from '#lib/api/propose.js';
	import { wireFaultMessage } from '#lib/api/wire-fault.js';
	import type { WireFault } from '#lib/api/client.js';

	type IngestKind = 'memory' | 'markdown' | 'pdf';

	type SectionOutcome =
		| { kind: 'landed'; text: string }
		| { kind: 'proposed'; text: string }
		| { kind: 'refused'; text: string }
		| { kind: 'offline'; text: string }
		| { kind: 'malformed'; text: string };

	let kind = $state<IngestKind>('memory');
	let memoryText = $state('');
	let markdownText = $state('');
	let markdownTitle = $state('');
	let pdfTitle = $state('');
	let pdfFileName = $state('');
	let pdfData = $state('');
	let outcome = $state<SectionOutcome | null>(null);
	let busy = $state(false);
	let channel = $state<Edition | null>(null);

	const edition = readEdition();

	onMount(async () => {
		channel = await edition;
	});

	function waitsInReview(read: Edition | null): boolean {
		return read === 'mas' || read === 'unknown';
	}

	function utf8Bytes(text: string): number {
		return new TextEncoder().encode(text).length;
	}

	/** The request-body size a PDF upload produces: base64-in-JSON, so the
	 * wire carries the ENCODED length (ceil(bytes/3)*4), not the raw one. */
	function base64WireLength(bytes: Uint8Array): number {
		return Math.ceil(bytes.length / 3) * 4;
	}

	function base64Of(bytes: Uint8Array): string {
		let binary = '';
		const chunk = 0x8000;
		for (let i = 0; i < bytes.length; i += chunk) {
			binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
		}
		return btoa(binary);
	}

	function formatLimit(limit: number): string {
		const mb = limit / 1_000_000;
		return mb >= 1 ? `${Math.round(mb)} MB` : `${Math.round(limit / 1000)} kB`;
	}

	function refuse(reason: string): void {
		outcome = { kind: 'refused', text: m['settings.ingest.refused']({ reason }) };
	}

	function refusedLine(
		message: string,
		code: string | null,
		status: number | null,
		fault: WireFault | null
	): string {
		if (code === NOT_READY) return notReady();
		const reason =
			message !== ''
				? message
				: fault !== null
					? wireFaultMessage(fault)
					: code !== null
						? code
						: m['settings.ingest.refused.status']({ status: status ?? 0 });
		return m['settings.ingest.refused']({ reason });
	}

	/** The one place an outcome union becomes display text. A proposal is
	 * NEVER worded as stored; a refusal is never empty; offline claims
	 * neither a save nor a loss. */
	function toSection<T>(
		result: IngestOutcome<T>,
		landedLine: (detail: T) => string
	): SectionOutcome {
		switch (result.kind) {
			case 'landed':
				return { kind: 'landed', text: landedLine(result.detail) };
			case 'proposed': {
				const base = m['settings.ingest.proposed']({
					count: result.proposalIds.length,
					ids: result.proposalIds.join(', ')
				});
				const corrected =
					result.correctedProposalIds !== undefined
						? ` ${m['settings.ingest.proposed.corrected']({ ids: result.correctedProposalIds.join(', ') })}`
						: '';
				return { kind: 'proposed', text: `${base}${corrected}` };
			}
			case 'refused':
				return {
					kind: 'refused',
					text: refusedLine(
						result.refusal.message,
						result.refusal.code,
						result.refusal.status,
						result.refusal.fault
					)
				};
			case 'offline':
				return { kind: 'offline', text: m['settings.ingest.offline']() };
			case 'malformed':
				return { kind: 'malformed', text: m['settings.ingest.malformed']() };
		}
	}

	function proposalSection(result: ProposeOutcome): SectionOutcome {
		switch (result.kind) {
			case 'filed':
				return {
					kind: 'proposed',
					text:
						channel === 'unknown'
							? m['settings.ingest.landed.review.unread']()
							: m['settings.ingest.landed.review']()
				};
			case 'refused':
				return {
					kind: 'refused',
					text: refusedLine('', null, result.status, result.status === null ? result.fault : null)
				};
			case 'notReady':
				return { kind: 'refused', text: refusedLine('', NOT_READY, null, null) };
			default:
				return toSection(result, () => '');
		}
	}

	async function propose(text: string, title = ''): Promise<void> {
		if ([...text].length > PROPOSAL_CONTENT_MAX) {
			refuse(m['settings.ingest.tooLarge']({ limit: formatLimit(PROPOSAL_CONTENT_MAX) }));
			return;
		}
		const reason = (await edition) === 'unknown' ? EDITION_UNREAD : '';
		outcome = proposalSection(await proposeMemory(text, 'fact', title, reason));
	}

	async function submitMemory(): Promise<void> {
		if (busy) return;
		busy = true;
		outcome = null;
		try {
			if (waitsInReview(await edition)) return await propose(memoryText);
			if (utf8Bytes(memoryText) > INGEST_MAX_BYTES) {
				refuse(m['settings.ingest.tooLarge']({ limit: formatLimit(INGEST_MAX_BYTES) }));
				return;
			}
			const result = await ingestMemory(memoryText);
			outcome = toSection(result, (detail) =>
				detail.status === 'unchanged'
					? m['settings.ingest.landed.unchanged']()
					: m['settings.ingest.landed.memory']({
							added: detail.entriesAdded,
							duplicates: detail.duplicatesSkipped,
							quarantined: detail.quarantined
						})
			);
		} finally {
			busy = false;
		}
	}

	async function submitMarkdown(): Promise<void> {
		if (busy) return;
		busy = true;
		outcome = null;
		try {
			const title = markdownTitle.trim();
			if (waitsInReview(await edition)) return await propose(markdownText, title);
			if (utf8Bytes(markdownText) > MARKDOWN_CONTENT_MAX) {
				refuse(m['settings.ingest.tooLarge']({ limit: formatLimit(MARKDOWN_CONTENT_MAX) }));
				return;
			}
			const result = await ingestMarkdown({
				content: markdownText,
				...(title !== '' ? { title } : {})
			});
			outcome = toSection(result, (detail) =>
				m['settings.ingest.landed.markdown']({
					document: detail.documentId,
					inserted: detail.chunksInserted,
					duplicates: detail.chunksDuplicate,
					total: detail.totalChunks
				})
			);
		} finally {
			busy = false;
		}
	}

	async function onPdfChosen(event: Event): Promise<void> {
		const input = event.currentTarget as HTMLInputElement;
		const file = input.files?.[0];
		if (file === undefined) {
			pdfFileName = '';
			pdfData = '';
			outcome = null;
			return;
		}
		const bytes = new Uint8Array(await file.arrayBuffer());
		pdfFileName = file.name;
		// The cap is named on the CHOSEN file, before any wire call: the
		// kernel's 1 MiB body cap sees the base64 length, not the raw bytes.
		if (base64WireLength(bytes) > INGEST_MAX_BYTES) {
			pdfData = '';
			refuse(m['settings.ingest.tooLarge']({ limit: formatLimit(INGEST_MAX_BYTES) }));
			return;
		}
		pdfData = base64Of(bytes);
		outcome = null;
	}

	async function submitPdf(): Promise<void> {
		if (busy) return;
		const title = pdfTitle.trim();
		if (title === '') {
			refuse(m['settings.ingest.titleRequired']());
			return;
		}
		if (pdfData === '') {
			refuse(m['settings.ingest.pdf.none']());
			return;
		}
		busy = true;
		outcome = null;
		try {
			const result = await ingestDocument({ data: pdfData, title });
			outcome = toSection(result, (detail) =>
				m['settings.ingest.landed.pdf']({ pages: detail.pages, added: detail.entriesAdded })
			);
		} finally {
			busy = false;
		}
	}
</script>

<div class="grid gap-2" data-testid="settings-ingest">
	<h3 class="text-sm font-semibold">{m['settings.ingest.heading']()}</h3>
	<p class="text-xs text-muted-foreground">{m['settings.ingest.hint']()}</p>
	<p class="text-xs text-muted-foreground" data-testid="settings-ingest-note">
		{waitsInReview(channel) && kind !== 'pdf'
			? m['settings.ingest.note.review']()
			: m['settings.ingest.note']()}
	</p>

	<label class="grid gap-1" for="ingest-kind">
		<span class="text-sm">{m['settings.ingest.kind.label']()}</span>
		<select
			id="ingest-kind"
			class="max-w-xs text-sm"
			bind:value={kind}
			data-testid="settings-ingest-kind"
		>
			<option value="memory">{m['settings.ingest.kind.memory']()}</option>
			<option value="markdown">{m['settings.ingest.kind.markdown']()}</option>
			<option value="pdf">{m['settings.ingest.kind.pdf']()}</option>
		</select>
	</label>

	{#if kind === 'memory'}
		<label class="grid gap-1" for="ingest-memory">
			<span class="text-sm">{m['settings.ingest.memory.label']()}</span>
			<textarea
				id="ingest-memory"
				class="max-w-xl rounded-md border border-border bg-background px-3 py-2 text-sm"
				rows="6"
				bind:value={memoryText}
				placeholder={m['settings.ingest.memory.placeholder']()}
				data-testid="settings-ingest-text"
			></textarea>
		</label>
		<div class="flex items-center gap-2">
			<button
				type="button"
				class="text-sm"
				disabled={busy}
				onclick={submitMemory}
				data-testid="settings-ingest-submit"
			>
				{m['settings.ingest.memory.submit']()}
			</button>
			{#if busy}<span class="text-xs text-muted-foreground">{m['settings.ingest.busy']()}</span>{/if}
		</div>
	{:else if kind === 'markdown'}
		<label class="grid gap-1" for="ingest-markdown">
			<span class="text-sm">{m['settings.ingest.markdown.label']()}</span>
			<textarea
				id="ingest-markdown"
				class="max-w-xl rounded-md border border-border bg-background px-3 py-2 text-sm"
				rows="8"
				bind:value={markdownText}
				placeholder={m['settings.ingest.markdown.placeholder']()}
				data-testid="settings-ingest-markdown"
			></textarea>
		</label>
		<label class="grid gap-1" for="ingest-markdown-title">
			<span class="text-sm">{m['settings.ingest.markdown.title']()}</span>
			<input
				id="ingest-markdown-title"
				type="text"
				class="max-w-xl rounded-md border border-border bg-background px-3 py-2 text-sm"
				bind:value={markdownTitle}
				placeholder={m['settings.ingest.markdown.titlePlaceholder']()}
				data-testid="settings-ingest-title"
			/>
		</label>
		<div class="flex items-center gap-2">
			<button
				type="button"
				class="text-sm"
				disabled={busy}
				onclick={submitMarkdown}
				data-testid="settings-ingest-submit"
			>
				{m['settings.ingest.markdown.submit']()}
			</button>
			{#if busy}<span class="text-xs text-muted-foreground">{m['settings.ingest.busy']()}</span>{/if}
		</div>
	{:else}
		<label class="grid gap-1" for="ingest-pdf">
			<span class="text-sm">{m['settings.ingest.pdf.pick']()}</span>
			<input
				id="ingest-pdf"
				type="file"
				accept="application/pdf,.pdf"
				class="max-w-xl text-sm"
				onchange={onPdfChosen}
				data-testid="settings-ingest-file"
			/>
		</label>
		<p class="text-xs text-muted-foreground">
			{pdfFileName === '' ? m['settings.ingest.pdf.none']() : pdfFileName}
		</p>
		<label class="grid gap-1" for="ingest-pdf-title">
			<span class="text-sm">{m['settings.ingest.pdf.title']()}</span>
			<input
				id="ingest-pdf-title"
				type="text"
				class="max-w-xl rounded-md border border-border bg-background px-3 py-2 text-sm"
				bind:value={pdfTitle}
				placeholder={m['settings.ingest.pdf.titlePlaceholder']()}
				data-testid="settings-ingest-title"
			/>
		</label>
		<div class="flex items-center gap-2">
			<button
				type="button"
				class="text-sm"
				disabled={busy}
				onclick={submitPdf}
				data-testid="settings-ingest-submit"
			>
				{m['settings.ingest.pdf.submit']()}
			</button>
			{#if busy}<span class="text-xs text-muted-foreground">{m['settings.ingest.busy']()}</span>{/if}
		</div>
	{/if}

	{#if outcome}
		<div role="status" aria-live="polite">
			{#if outcome.kind === 'landed'}
				<p class="text-sm text-brand" data-testid="settings-ingest-outcome">{outcome.text}</p>
			{:else if outcome.kind === 'proposed'}
				<p class="text-sm text-brand" data-testid="settings-ingest-proposed">{outcome.text}</p>
			{:else if outcome.kind === 'refused'}
				<p class="text-sm text-destructive" data-testid="settings-ingest-refusal">{outcome.text}</p>
			{:else if outcome.kind === 'offline'}
				<p class="text-sm text-destructive" data-testid="settings-ingest-offline">{outcome.text}</p>
			{:else}
				<p class="text-sm text-destructive" data-testid="settings-ingest-malformed">
					{outcome.text}
				</p>
			{/if}
		</div>
	{/if}
</div>
