import { afterEach, describe, expect, test, vi } from 'vitest';

/**
 * The three ingest doors (`/ingest/memory`, `/ingest/markdown`,
 * `/ingest/document`) against the REAL typed client and the REAL middleware
 * chain — only `fetch` itself is stubbed, routed by `Request.url`.
 *
 * The two success arms are distinct on purpose and this file pins the
 * distinction: a 200 means rows landed (or everything deduped, which is a
 * landing of nothing), while a 202 means the write posture filed a PROPOSAL
 * that no operator has approved — a caller that renders a 202 as "saved"
 * lies about the human gate. The legacy 200 error envelope
 * (`{success:false, status:"error"}`) is pinned as a REFUSAL for the same
 * reason: it arrives on a success status, so only the body's own verdict
 * keeps it from rendering as a landing.
 *
 * Every body here is copied from the handler's own `serde_json::json!`
 * (`src/server/router/memory.rs`) — no invented field, no invented code.
 */

/** The fault the (mocked) core diagnoses; `offline` needs `unreachable`. */
let wireStatusKind: string = 'unknown';

vi.mock('@tauri-apps/api/core', () => ({
	invoke: vi.fn(async (command: string) => {
		if (command === 'kernel_wire_status') return { kind: wireStatusKind };
		if (command === 'kernel_proven') return true;
		if (command === 'kernel_token') return 'ingest-wire-test-token';
		throw new Error(`unexpected command ${command}`);
	})
}));

/**
 * The measured order (credential-self-heal): reset the module registry,
 * install the fetch stub, THEN import the api module — openapi-fetch
 * resolves its fetch at client creation, so a stub assigned after the
 * import answers nothing and the calls reach the real loopback kernel.
 */
async function fresh(
	handler: (input: RequestInfo | URL) => Promise<Response>,
	fault = 'unknown'
): Promise<typeof import('../src/lib/api/ingest.js')> {
	vi.resetModules();
	wireStatusKind = fault;
	vi.stubGlobal('fetch', vi.fn(handler));
	return await import('../src/lib/api/ingest.js');
}

function jsonResponse(body: unknown, status: number): Response {
	return new Response(JSON.stringify(body), {
		status,
		headers: { 'content-type': 'application/json' }
	});
}

function requestOf(input: RequestInfo | URL): Request {
	return input instanceof Request ? input : new Request(String(input));
}

afterEach(() => {
	vi.unstubAllGlobals();
});

describe('the memory door (/ingest/memory)', () => {
	test('landed_200_carries_the_raw_text_body_and_the_success_facts', async () => {
		let sentText = '';
		let sentType = '';
		const api = await fresh(async (input) => {
			const request = requestOf(input);
			expect(new URL(request.url).pathname).toBe('/ingest/memory');
			sentText = await request.clone().text();
			sentType = request.headers.get('content-type') ?? '';
			return jsonResponse(
				{
					status: 'success',
					chunk_id: 7,
					chunk_ids: [7, 8],
					entries_added: 2,
					duplicates_skipped: 0,
					quarantined_chunk_ids: [],
					entry_id: 7,
					similarity_score: 1.0
				},
				200
			);
		});
		const outcome = await api.ingestMemory('the launch checklist lives in the vault');
		// The body is the TEXT ITSELF, not a JSON string of it — the
		// bodySerializer pass-through is what keeps the kernel's text/plain
		// parser from reading a quoted literal.
		expect(sentText).toBe('the launch checklist lives in the vault');
		expect(sentType).toBe('text/plain');
		expect(outcome.kind).toBe('landed');
		if (outcome.kind === 'landed') {
			expect(outcome.detail.status).toBe('success');
			expect(outcome.detail.entriesAdded).toBe(2);
			expect(outcome.detail.duplicatesSkipped).toBe(0);
			expect(outcome.detail.quarantined).toBe(0);
			expect(outcome.detail.chunkId).toBe(7);
		}
	});

	test('all_duplicates_answers_unchanged_and_lands_nothing', async () => {
		const api = await fresh(async () =>
			jsonResponse(
				{
					status: 'unchanged',
					chunk_id: null,
					chunk_ids: [],
					entries_added: 0,
					duplicates_skipped: 3,
					quarantined_chunk_ids: []
				},
				200
			)
		);
		const outcome = await api.ingestMemory('already stored');
		expect(outcome.kind).toBe('landed');
		if (outcome.kind === 'landed') {
			expect(outcome.detail.status).toBe('unchanged');
			expect(outcome.detail.entriesAdded).toBe(0);
			expect(outcome.detail.duplicatesSkipped).toBe(3);
			expect(outcome.detail.chunkId).toBeNull();
		}
	});

	test('the_legacy_200_error_envelope_is_a_refusal_not_a_landing', async () => {
		const api = await fresh(async () =>
			jsonResponse({ success: false, status: 'error', error: 'No valid entries found' }, 200)
		);
		const outcome = await api.ingestMemory('no ## [entry] markers here');
		expect(outcome.kind).toBe('refused');
		if (outcome.kind === 'refused') {
			// The legacy envelope rides a SUCCESS status; the refusal names it
			// honestly and carries the `error` string as its message.
			expect(outcome.refusal.status).toBe(200);
			expect(outcome.refusal.message).toBe('No valid entries found');
			expect(outcome.refusal.code).toBeNull();
		}
	});

	test('the_400_named_arm_carries_code_and_message', async () => {
		const api = await fresh(async () =>
			jsonResponse(
				{
					success: false,
					status: 'error',
					code: 'entry_too_large',
					message: 'memory entry too large (20000 chars; limit 10000)'
				},
				400
			)
		);
		const outcome = await api.ingestMemory('too much');
		expect(outcome.kind).toBe('refused');
		if (outcome.kind === 'refused') {
			expect(outcome.refusal.status).toBe(400);
			expect(outcome.refusal.code).toBe('entry_too_large');
			expect(outcome.refusal.message).toBe('memory entry too large (20000 chars; limit 10000)');
		}
	});

	test('review_posture_answers_202_with_one_proposal_id', async () => {
		const api = await fresh(async () =>
			jsonResponse({ success: true, status: 'proposal_pending', proposal_id: 41 }, 202)
		);
		const outcome = await api.ingestMemory('a fact awaiting approval');
		expect(outcome.kind).toBe('proposed');
		if (outcome.kind === 'proposed') {
			expect(outcome.proposalIds).toEqual([41]);
		}
	});

	test('a_202_without_a_proposal_id_is_malformed', async () => {
		const api = await fresh(async () => jsonResponse({}, 202));
		const outcome = await api.ingestMemory('anything');
		expect(outcome.kind).toBe('malformed');
	});
});

describe('the markdown door (/ingest/markdown)', () => {
	test('landed_200_names_a_hex_document_and_the_first_chunk_rowid', async () => {
		let sentBody: Record<string, unknown> = {};
		const api = await fresh(async (input) => {
			const request = requestOf(input);
			expect(new URL(request.url).pathname).toBe('/ingest/markdown');
			sentBody = (await request.clone().json()) as Record<string, unknown>;
			return jsonResponse(
				{
					success: true,
					id: 41,
					document_id: 'a1b2c3d4e5f60718',
					chunks_inserted: 5,
					chunks_duplicate: 0,
					edges_skipped: 1,
					total_chunks: 5
				},
				200
			);
		});
		const outcome = await api.ingestMarkdown({
			content: '# a document',
			sourcePath: 'notes/vault.md'
		});
		expect(sentBody['content']).toBe('# a document');
		expect(sentBody['source_path']).toBe('notes/vault.md');
		expect(sentBody['title']).toBeUndefined();
		expect(outcome.kind).toBe('landed');
		if (outcome.kind === 'landed') {
			// The vault door names documents by a content-hash HEX STRING, not
			// a rowid — reading it as a number would mangle every id.
			expect(outcome.detail.documentId).toBe('a1b2c3d4e5f60718');
			expect(outcome.detail.firstChunkId).toBe(41);
			expect(outcome.detail.chunksInserted).toBe(5);
			expect(outcome.detail.chunksDuplicate).toBe(0);
			expect(outcome.detail.totalChunks).toBe(5);
		}
	});

	test('review_posture_answers_202_with_the_proposal_ids', async () => {
		const api = await fresh(async () => jsonResponse({ proposal_ids: [11, 12] }, 202));
		const outcome = await api.ingestMarkdown({ content: '# review me' });
		expect(outcome.kind).toBe('proposed');
		if (outcome.kind === 'proposed') {
			expect(outcome.proposalIds).toEqual([11, 12]);
		}
	});

	test('a_202_with_no_proposal_ids_is_malformed', async () => {
		const api = await fresh(async () => jsonResponse({ proposal_ids: [] }, 202));
		const outcome = await api.ingestMarkdown({ content: '# empty review' });
		expect(outcome.kind).toBe('malformed');
	});

	test('a_400_bare_error_string_refuses_with_the_message', async () => {
		const api = await fresh(async () => jsonResponse({ error: 'Title is required' }, 400));
		const outcome = await api.ingestMarkdown({ content: '# untitled' });
		expect(outcome.kind).toBe('refused');
		if (outcome.kind === 'refused') {
			expect(outcome.refusal.status).toBe(400);
			expect(outcome.refusal.message).toBe('Title is required');
			expect(outcome.refusal.code).toBeNull();
		}
	});

	test('a_200_without_a_document_id_is_malformed', async () => {
		const api = await fresh(async () =>
			jsonResponse({ success: true, id: 1, chunks_inserted: 1, total_chunks: 1 }, 200)
		);
		const outcome = await api.ingestMarkdown({ content: '# no id' });
		expect(outcome.kind).toBe('malformed');
	});
});

describe('the document door (/ingest/document)', () => {
	/** The verbatim 200 body, copied from the handler's json! (IMPROVE16's
	 * additive law: `corrected` exists ONLY when a correction ran). */
	const landedBody = {
		success: true,
		status: 'created',
		document_id: 9,
		sha256: 'ab',
		tier: 'text-layer',
		extractor: 'pdf-text/1',
		ocr_engine: 'none',
		pages: 3,
		low_confidence_pages: [],
		layout_unverified: true,
		chunk_ids: [31, 32, 33, 34],
		entries_added: 4,
		duplicates_skipped: 1,
		quarantined_chunk_ids: [],
		markdown: '# scanned'
	};

	test('landed_200_reports_the_pdf_facts', async () => {
		const api = await fresh(async (input) => {
			expect(new URL(requestOf(input).url).pathname).toBe('/ingest/document');
			return jsonResponse(landedBody, 200);
		});
		const outcome = await api.ingestDocument({ data: 'cGRm', title: 'a pdf' });
		expect(outcome.kind).toBe('landed');
		if (outcome.kind === 'landed') {
			expect(outcome.detail.documentId).toBe(9);
			expect(outcome.detail.tier).toBe('text-layer');
			expect(outcome.detail.pages).toBe(3);
			expect(outcome.detail.entriesAdded).toBe(4);
			expect(outcome.detail.duplicatesSkipped).toBe(1);
			expect(outcome.detail.quarantined).toBe(0);
			expect(outcome.detail.corrected).toBe(false);
		}
	});

	test('a_corrected_ride_along_flips_the_detail', async () => {
		const api = await fresh(async () =>
			jsonResponse(
				{
					...landedBody,
					corrected: {
						document_id: 10,
						sha256: 'cd',
						tier: 'text-layer',
						corrector: 'gpt/1',
						pages: 3,
						chunk_ids: [35],
						entries_added: 1,
						duplicates_skipped: 0,
						quarantined_chunk_ids: [],
						markdown: '# corrected'
					}
				},
				200
			)
		);
		const outcome = await api.ingestDocument({ data: 'cGRm', title: 'a pdf', correct: true });
		expect(outcome.kind).toBe('landed');
		if (outcome.kind === 'landed') {
			expect(outcome.detail.corrected).toBe(true);
		}
	});

	test('review_posture_answers_202_with_verbatim_and_corrected_ids', async () => {
		const api = await fresh(async () =>
			jsonResponse({ proposal_ids: [21], corrected_proposal_ids: [22, 23] }, 202)
		);
		const outcome = await api.ingestDocument({ data: 'cGRm', title: 'a pdf', correct: true });
		expect(outcome.kind).toBe('proposed');
		if (outcome.kind === 'proposed') {
			expect(outcome.proposalIds).toEqual([21]);
			expect(outcome.correctedProposalIds).toEqual([22, 23]);
		}
	});

	test('the_413_named_refusal_carries_the_handler_code', async () => {
		const api = await fresh(async () =>
			jsonResponse(
				{
					error: {
						code: 'document_too_large',
						message:
							'document exceeds the shared request cap (1048576 bytes); scan-grade PDFs are a plan-05/06 surface'
					}
				},
				413
			)
		);
		const outcome = await api.ingestDocument({ data: 'cGRm', title: 'too big' });
		expect(outcome.kind).toBe('refused');
		if (outcome.kind === 'refused') {
			expect(outcome.refusal.status).toBe(413);
			expect(outcome.refusal.code).toBe('document_too_large');
			expect(outcome.refusal.message).toContain('document exceeds the shared request cap');
		}
	});

	test('a_202_with_no_ids_at_all_is_malformed', async () => {
		const api = await fresh(async () => jsonResponse({}, 202));
		const outcome = await api.ingestDocument({ data: 'cGRm', title: 'x' });
		expect(outcome.kind).toBe('malformed');
	});
});

describe('thrown wire failures', () => {
	test('an_unreachable_diagnosis_is_offline', async () => {
		const api = await fresh(async () => {
			throw new TypeError('fetch failed');
		}, 'unreachable');
		const outcome = await api.ingestMemory('anything');
		expect(outcome.kind).toBe('offline');
		if (outcome.kind === 'offline') {
			expect(outcome.fault).toBe('unreachable');
		}
	});

	test('a_credential_fault_is_a_refusal_with_no_status', async () => {
		const api = await fresh(async () => {
			throw new TypeError('fetch failed');
		}, 'unauthorized');
		const outcome = await api.ingestMarkdown({ content: '# x' });
		expect(outcome.kind).toBe('refused');
		if (outcome.kind === 'refused') {
			expect(outcome.refusal.status).toBeNull();
			expect(outcome.refusal.fault).toBe('unauthorized');
		}
	});

	test('an_undiagnosed_failure_stays_an_unknown_refusal_not_offline', async () => {
		const api = await fresh(async () => {
			throw new TypeError('fetch failed');
		}, 'unknown');
		const outcome = await api.ingestDocument({ data: 'cGRm', title: 'x' });
		expect(outcome.kind).toBe('refused');
		if (outcome.kind === 'refused') {
			expect(outcome.refusal.fault).toBe('unknown');
			expect(outcome.refusal.status).toBeNull();
		}
	});
});
