/**
 * The three knowledge doors — memory text, markdown, and PDF — behind ONE
 * named-outcome contract.
 *
 * WHY THESE ROUTES AND NOT `/add`: `/ingest/memory`, `/ingest/markdown`, and
 * `/ingest/document` enforce the write posture SERVER-SIDE. Under
 * `BRAIN_WRITE_POSTURE=review` each files a proposal and answers 202 instead
 * of inserting; the human gate is the product's law, so a GUI that calls
 * these doors inherits it rather than bypassing it. This module makes the
 * two success arms distinct on purpose (`landed` vs `proposed`) — a caller
 * can never render a pending proposal as a landed memory.
 *
 * The wire is the generated one (D5): every request shape comes from
 * `schema.d.ts`. The generated types narrow 202/400/409/413/422/503/507 to
 * `content?: never`, and `openapi-fetch` still parses the JSON those
 * statuses carry, so the undeclared bodies are read through
 * `asRecord(...)` after the status check and validated field-by-field. An
 * answer this module cannot prove is `malformed`, never a silent success.
 */

import { client } from '#lib/api/client.js';
import { faultOf } from '#lib/api/wire-fault.js';
import type { WireFault } from '#lib/api/client.js';

/** The shared request-body cap (`config::MAX_REQUEST_SIZE`, 1 MiB). The
 * memory door reads its body raw; a larger text is refused before the wire. */
export const INGEST_MAX_BYTES = 1024 * 1024;

/** The markdown door's content cap (`Content too large (max 1MB)`). */
export const MARKDOWN_CONTENT_MAX = 1_000_000;

/** A named refusal carrying whatever the kernel said, never a guess. Empty
 * bodies (409/413/422/503) leave `code`/`message` null and the caller names
 * the refusal from the status. */
export type IngestRefusal = {
	readonly status: number | null;
	readonly code: string | null;
	readonly message: string;
	readonly fault: WireFault | null;
};

/**
 * The one outcome union. `landed` and `proposed` are BOTH successes and are
 * deliberately different: one inserted rows, the other queued a review.
 */
export type IngestOutcome<T> =
	| { readonly kind: 'landed'; readonly detail: T }
	| {
			readonly kind: 'proposed';
			readonly proposalIds: readonly number[];
			readonly correctedProposalIds?: readonly number[];
	  }
	| { readonly kind: 'refused'; readonly refusal: IngestRefusal }
	| { readonly kind: 'offline'; readonly fault: WireFault }
	| { readonly kind: 'malformed' };

/** The memory door's landed facts (`/ingest/memory`, 200). */
export type MemoryIngestDetail = {
	/** `success` when rows landed, `unchanged` when every entry deduped. */
	readonly status: 'success' | 'unchanged';
	readonly entriesAdded: number;
	readonly duplicatesSkipped: number;
	/** How many landed rows the injection screen flagged for review. */
	readonly quarantined: number;
	readonly chunkId: number | null;
};

/** The markdown door's landed facts (`/ingest/markdown`, 200). The vault
 * door names a document by its content-hash hex string (not a rowid), so
 * `documentId` is a string here and a number on the PDF door. */
export type MarkdownIngestDetail = {
	readonly documentId: string;
	/** The first inserted chunk's rowid (`"id"` on the wire), null when the
	 * document fully deduped. */
	readonly firstChunkId: number | null;
	readonly chunksInserted: number;
	readonly chunksDuplicate: number;
	readonly totalChunks: number;
};

/** The PDF door's landed facts (`/ingest/document`, 200). */
export type DocumentIngestDetail = {
	readonly documentId: number;
	readonly tier: string;
	readonly pages: number;
	readonly entriesAdded: number;
	readonly duplicatesSkipped: number;
	readonly quarantined: number;
	/** True when a corrected variant rode along (only when `correct` asked). */
	readonly corrected: boolean;
};

export type MarkdownIngestInput = {
	readonly content: string;
	readonly title?: string;
	readonly sourcePath?: string;
	readonly domain?: string;
};

export type DocumentTier = 'text-layer' | 'docling' | 'ocr' | 'vlm';

export type DocumentIngestInput = {
	/** base64 of the PDF bytes (base64-in-JSON, the auth.rs idiom). */
	readonly data: string;
	readonly title: string;
	readonly source?: string;
	readonly domain?: string;
	readonly tier?: DocumentTier;
	readonly correct?: boolean;
};

/**
 * The body of an answer. openapi-fetch parses 2xx bodies into `data` and
 * non-2xx bodies into `error` — the named refusals (400/413/503) ride the
 * second slot, so both must be read or every refusal loses its message.
 */
function answerBody(result: { data?: unknown; error?: unknown }): Record<string, unknown> {
	return asRecord((result.data ?? result.error) as unknown);
}

function asRecord(value: unknown): Record<string, unknown> {
	return typeof value === 'object' && value !== null ? (value as Record<string, unknown>) : {};
}

function asNumber(value: unknown): number | null {
	return typeof value === 'number' && Number.isFinite(value) ? value : null;
}

function asString(value: unknown): string | null {
	return typeof value === 'string' ? value : null;
}

function asIntArray(value: unknown): number[] {
	if (!Array.isArray(value)) return [];
	return value.filter((entry): entry is number => typeof entry === 'number' && Number.isSafeInteger(entry));
}

/** The code a message leads with, for doors that answer `{error:"code (...)"}`. */
function codeFromMessage(message: string | null): string | null {
	if (message === null) return null;
	const head = message.split(' (', 1)[0]?.trim() ?? '';
	return head.includes('_') ? head : null;
}

/** Whatever the kernel's refusal body carried, described honestly. */
function refusalOf(status: number, raw: unknown): IngestRefusal {
	const body = asRecord(raw);
	const error = body['error'];
	const nested = asRecord(error);
	const code = asString(body['code']) ?? asString(nested['code']) ?? null;
	const message = asString(nested['message']) ?? asString(error) ?? asString(body['message']) ?? '';
	return {
		status,
		code: code ?? codeFromMessage(message),
		message,
		fault: null
	};
}

/** A thrown wire failure, named. Only `unreachable` is "offline"; every
 * other named fault (auth, origin) is a refusal with no status. */
function thrownOutcome<T>(error: unknown): IngestOutcome<T> {
	const fault = faultOf(error);
	if (fault === 'unreachable') return { kind: 'offline', fault };
	return {
		kind: 'refused',
		refusal: { status: null, code: null, message: '', fault }
	};
}

/**
 * `/ingest/memory` — free text into the memory store. The body is
 * `text/plain`, not JSON; `bodySerializer` passes the string through so
 * openapi-fetch does not JSON-encode it.
 */
export async function ingestMemory(text: string): Promise<IngestOutcome<MemoryIngestDetail>> {
	try {
		const result = await client.POST('/ingest/memory', {
			body: text,
			bodySerializer: (body) => body,
			headers: { 'Content-Type': 'text/plain' }
		});
		const status = result.response.status;
		const body = answerBody(result);

		if (status === 202) {
			const proposalId = asNumber(body['proposal_id']);
			if (proposalId === null) return { kind: 'malformed' };
			return { kind: 'proposed', proposalIds: [proposalId] };
		}
		if (status !== 200) return { kind: 'refused', refusal: refusalOf(status, body) };

		// Legacy errors ride a 200 with `success:false` (invalid_utf8,
		// entry_too_large). The status field is `error` there — not a landing.
		const reported = asString(body['status']);
		if (body['success'] === false || reported === 'error') {
			return { kind: 'refused', refusal: refusalOf(status, body) };
		}

		const entriesAdded = asNumber(body['entries_added']) ?? 0;
		return {
			kind: 'landed',
			detail: {
				status: reported === 'unchanged' || entriesAdded === 0 ? 'unchanged' : 'success',
				entriesAdded,
				duplicatesSkipped: asNumber(body['duplicates_skipped']) ?? 0,
				quarantined: asIntArray(body['quarantined_chunk_ids']).length,
				chunkId: asNumber(body['chunk_id'])
			}
		};
	} catch (error) {
		return thrownOutcome(error);
	}
}

/**
 * `/ingest/markdown` — a markdown document into the store. Under review
 * posture the kernel answers 202 with `proposal_ids`; otherwise 200 names
 * the document and its chunk counts.
 */
export async function ingestMarkdown(
	input: MarkdownIngestInput
): Promise<IngestOutcome<MarkdownIngestDetail>> {
	try {
		const result = await client.POST('/ingest/markdown', {
			body: {
				content: input.content,
				...(input.title !== undefined ? { title: input.title } : {}),
				...(input.sourcePath !== undefined ? { source_path: input.sourcePath } : {}),
				...(input.domain !== undefined ? { domain: input.domain } : {})
			}
		});
		const status = result.response.status;
		const body = answerBody(result);

		if (status === 202) {
			const proposalIds = asIntArray(body['proposal_ids']);
			if (proposalIds.length === 0) return { kind: 'malformed' };
			return { kind: 'proposed', proposalIds };
		}
		if (status !== 200) return { kind: 'refused', refusal: refusalOf(status, body) };

		const documentId = asString(body['document_id']);
		if (documentId === null) return { kind: 'malformed' };
		return {
			kind: 'landed',
			detail: {
				documentId,
				firstChunkId: asNumber(body['id']),
				chunksInserted: asNumber(body['chunks_inserted']) ?? 0,
				chunksDuplicate: asNumber(body['chunks_duplicate']) ?? 0,
				totalChunks:
					asNumber(body['total_chunks']) ??
					(asNumber(body['chunks_inserted']) ?? 0) + (asNumber(body['chunks_duplicate']) ?? 0)
			}
		};
	} catch (error) {
		return thrownOutcome(error);
	}
}

/**
 * `/ingest/document` — a PDF (base64) through the document pipeline. The
 * 202 arm can carry both verbatim and corrected proposal ids; the 200 arm
 * can carry a `corrected` block only when `correct` asked.
 */
export async function ingestDocument(
	input: DocumentIngestInput
): Promise<IngestOutcome<DocumentIngestDetail>> {
	try {
		const result = await client.POST('/ingest/document', {
			body: {
				data: input.data,
				title: input.title,
				...(input.source !== undefined ? { source: input.source } : {}),
				...(input.domain !== undefined ? { domain: input.domain } : {}),
				...(input.tier !== undefined ? { tier: input.tier } : {}),
				...(input.correct !== undefined ? { correct: input.correct } : {})
			}
		});
		const status = result.response.status;
		const body = answerBody(result);

		if (status === 202) {
			const proposalIds = asIntArray(body['proposal_ids']);
			const correctedProposalIds = asIntArray(body['corrected_proposal_ids']);
			if (proposalIds.length === 0 && correctedProposalIds.length === 0) {
				return { kind: 'malformed' };
			}
			return {
				kind: 'proposed',
				proposalIds,
				...(correctedProposalIds.length > 0 ? { correctedProposalIds } : {})
			};
		}
		if (status !== 200) return { kind: 'refused', refusal: refusalOf(status, body) };

		const documentId = asNumber(body['document_id']);
		if (documentId === null) return { kind: 'malformed' };
		return {
			kind: 'landed',
			detail: {
				documentId,
				tier: asString(body['tier']) ?? 'text-layer',
				pages: asNumber(body['pages']) ?? 0,
				entriesAdded: asNumber(body['entries_added']) ?? 0,
				duplicatesSkipped: asNumber(body['duplicates_skipped']) ?? 0,
				quarantined: asIntArray(body['quarantined_chunk_ids']).length,
				corrected: asRecord(body['corrected'])['status'] !== undefined
					? true
					: body['corrected'] != null
			}
		};
	} catch (error) {
		return thrownOutcome(error);
	}
}
