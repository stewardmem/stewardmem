/**
 * Dedicated-port browser harness.
 *
 * The shell tests boot a fresh, temporary kernel on 127.0.0.1:8799. The
 * operator's 8765 service is never queried or mutated. Both the R25 recall
 * fixture and the R32 decision fixture are synthetic and are seeded through
 * the kernel's public HTTP routes before the browser starts.
 *
 * A SECOND temporary kernel boots beside it on 127.0.0.1:8809 (its own
 * scratch db, the same token-stripped posture) with BRAIN_CHAT_CASCADE=1 —
 * the cascade lane's armed posture (plan 18 §1). The un-armed kernel keeps
 * every existing pin byte-identical; each kernel's streams tee into its own
 * log file (E2E_KERNEL_LOG / E2E_CASCADE_KERNEL_LOG), which the specs read
 * as the kernel-side witness beside the page's rendered state.
 */
import { spawn, spawnSync, type ChildProcess } from 'node:child_process';
import { createConnection } from 'node:net';
import { appendFileSync, mkdtempSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

const shellRoot = join(dirname(fileURLToPath(import.meta.url)), '..');
const kernelRoot = join(shellRoot, '..');
const KERNEL_PORT = Number(process.env['E2E_KERNEL_PORT'] ?? 8799);
const KERNEL_URL = `http://127.0.0.1:${KERNEL_PORT}`;
// The cascade lane's kernel (plan 18 §1): a SECOND dedicated kernel with
// BRAIN_CHAT_CASCADE=1 armed, on its own port and its own scratch db. The
// un-armed kernel above keeps the R139 posture byte-identical — the OFF law
// is asserted against IT, the armed wiring against this one.
const CASCADE_PORT = Number(process.env['E2E_CASCADE_PORT'] ?? 8809);
const CASCADE_URL = `http://127.0.0.1:${CASCADE_PORT}`;

let kernel: ChildProcess | null = null;
let dataDir: string | null = null;
let cascadeKernel: ChildProcess | null = null;
let cascadeDataDir: string | null = null;

function isRecord(value: unknown): value is Record<string, unknown> {
	return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function requiredNumber(value: unknown, label: string): number {
	if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 0) {
		throw new Error(`e2e seed ${label} was not a non-negative safe integer`);
	}
	return value;
}

function requiredDigest(value: unknown, label: string): string {
	if (typeof value !== 'string' || !/^[0-9a-f]{64}$/.test(value)) {
		throw new Error(`e2e seed ${label} was not a lowercase SHA-256 digest`);
	}
	return value;
}

async function postJson(base: string, path: string, body: Record<string, unknown>): Promise<Record<string, unknown>> {
	const response = await fetch(`${base}${path}`, {
		method: 'POST',
		headers: { 'content-type': 'application/json' },
		body: JSON.stringify(body)
	});
	if (!response.ok) throw new Error(`e2e seed POST ${path} failed (${response.status})`);
	const parsed: unknown = await response.json();
	if (!isRecord(parsed)) throw new Error(`e2e seed POST ${path} returned a non-object`);
	return parsed;
}

async function getJson(path: string): Promise<Record<string, unknown>> {
	const response = await fetch(`${KERNEL_URL}${path}`);
	if (!response.ok) throw new Error(`e2e verification GET ${path} failed (${response.status})`);
	const parsed: unknown = await response.json();
	if (!isRecord(parsed)) throw new Error(`e2e verification GET ${path} returned a non-object`);
	return parsed;
}

function portIsFree(port: number): Promise<boolean> {
	return new Promise((resolve) => {
		const socket = createConnection({ port, host: '127.0.0.1' });
		socket.once('connect', () => {
			socket.destroy();
			resolve(false);
		});
		socket.once('error', () => {
			socket.destroy();
			resolve(true);
		});
	});
}

async function waitForHealth(base: string, child: ChildProcess | null, timeoutMs: number): Promise<void> {
	const deadline = Date.now() + timeoutMs;
	while (Date.now() < deadline) {
		if (child && child.exitCode !== null) {
			throw new Error(`the e2e kernel exited early (code ${child.exitCode})`);
		}
		try {
			const response = await fetch(`${base}/health`);
			if (response.ok) return;
		} catch {
			// The child is still starting.
		}
		await new Promise((resolve) => setTimeout(resolve, 500));
	}
	throw new Error(`the e2e kernel did not become healthy on ${base} in time`);
}

/**
 * BIND-FIRST: the kernel binds BEFORE the retrieval model finishes loading
 * (the fetch runs on a background thread), so `/health` answering ok no
 * longer implies the embedder is Ready — and every seeded WRITE embeds. The
 * harness therefore waits for `/health/db`'s named posture (`model_state`:
 * loading/ready/failed, with `model_error` on failure) before seeding, the
 * same contract the app's own Settings surface follows. A Failed posture is
 * a NAMED refusal, never a silent seed of vec-less rows.
 */
async function waitForModelReady(base: string, child: ChildProcess | null, timeoutMs: number): Promise<void> {
	const deadline = Date.now() + timeoutMs;
	while (Date.now() < deadline) {
		if (child && child.exitCode !== null) {
			throw new Error(`the e2e kernel exited early (code ${child.exitCode})`);
		}
		let posture: Record<string, unknown> | null = null;
		try {
			const response = await fetch(`${base}/health/db`);
			if (response.ok) {
				const parsed: unknown = await response.json();
				if (typeof parsed === 'object' && parsed !== null) {
					posture = parsed as Record<string, unknown>;
				}
			}
		} catch {
			// The posture endpoint is not answering yet — keep polling.
		}
		if (posture) {
			const state = posture['model_state'];
			if (state === 'ready') return;
			if (state === 'failed') {
				const detail = posture['model_error'];
				throw new Error(
					`the e2e kernel's retrieval model failed to load${
						detail ? `: ${String(detail)}` : ''
				}`
				);
			}
		}
		await new Promise((resolve) => setTimeout(resolve, 500));
	}
	throw new Error(
		`the e2e kernel's retrieval model did not become ready in time (bind-first: the fetch runs in the background)`
	);
}

async function cleanup(): Promise<void> {
	const child = kernel;
	kernel = null;
	if (child && child.exitCode === null) {
		child.kill('SIGTERM');
		await new Promise<void>((resolve) => child.once('exit', () => resolve()));
	}
	const cascadeChild = cascadeKernel;
	cascadeKernel = null;
	if (cascadeChild && cascadeChild.exitCode === null) {
		cascadeChild.kill('SIGTERM');
		await new Promise<void>((resolve) => cascadeChild.once('exit', () => resolve()));
	}
	const directory = dataDir;
	dataDir = null;
	if (directory) rmSync(directory, { recursive: true, force: true });
	const cascadeDirectory = cascadeDataDir;
	cascadeDataDir = null;
	if (cascadeDirectory) rmSync(cascadeDirectory, { recursive: true, force: true });
}

async function seedRecallFixture(base: string): Promise<void> {
	const add = await postJson(base, '/add', {
		text: 'StewardMem R32 decision explorer seed: r32 decision explorer seed supports a governed decision trace.',
		title: 'R32 e2e seed'
	});
	if (add['success'] !== true) throw new Error('the e2e /add seed did not report success');

	const recall = await postJson(base, '/recall', {
		v: 1,
		query: 'verbatim export gate',
		limit: 10,
		trace: true
	});
	const traceId = requiredNumber(recall['trace_id'], 'recall trace_id');
	process.env['E2E_TRACE_ID'] = String(traceId);
	console.log(`[e2e] traced recall recorded: trace_id ${traceId}`);
}

async function seedDecisionFixture(): Promise<void> {
	const run = await postJson(KERNEL_URL, '/workflow/runs', {
		domain: 'global',
		kind: 'troubleshoot',
		state_json: '{}'
	});
	const runId = requiredNumber(run['run_id'], 'workflow run_id');

	const rulesConfig: Record<string, unknown> = {
		model_id: 'rules-r32-e2e',
		model_version: '1.0.0',
		rules: [
			{
				question_id: 'needs_human',
				min_evidence: 1,
				min_tier: 'untrusted',
				output: {
					Choice: { options: ['act', 'reject'], label: 'act' }
				}
			}
		]
	};
	const registration = await postJson(KERNEL_URL, '/workflow/model-registry/register', {
		kind: 'deterministic-rules',
		rules_config: rulesConfig
	});
	if (registration['id'] !== 'rules-r32-e2e' || registration['version'] !== '1.0.0') {
		throw new Error('the e2e model registration identity was not the synthetic candidate');
	}
	if (registration['status'] !== 'candidate') throw new Error('the e2e model was not a candidate');
	const configDigest = requiredDigest(registration['config_digest'], 'model config_digest');

	const config: Record<string, unknown> = {
		config_schema: 'harness.pipeline/v1',
		pipeline_id: 'r32-e2e',
		stages: [
			'normalize',
			'retrieve_context',
			'candidate_generation',
			'decision_model',
			'rules_policy',
			'rerank',
			'threshold',
			'action_escalation'
		],
		retrieval: { rrf_k: 60, limit: 5, leg: 'both' },
		model: { key: 'rules:rules-r32-e2e', digest: configDigest },
		thresholds: {
			act_labels: ['act'],
			reject_labels: ['reject'],
			score_act_at_or_above: 50,
			score_reject_at_or_below: 10,
			noul_act_when: true,
			fallback: 'approve'
		}
	};
	const decision = await postJson(KERNEL_URL, '/workflow/decision-runs', {
		config,
		rules_config: rulesConfig,
		run_id: runId,
		mode: 'exploratory',
		request_id: 'r32-e2e-request',
		question_id: 'needs_human',
		question_kind: 'choice',
		question_ids: ['needs_human'],
		query: 'r32 decision explorer seed'
	});
	const traceId = requiredNumber(decision['trace_id'], 'decision trace_id');
	const trace = await getJson(`/workflow/decision-runs/${traceId}`);
	if (trace['run_id'] !== runId || trace['mode'] !== 'exploratory') {
		throw new Error('the e2e decision trace identity/mode did not verify');
	}
	requiredDigest(trace['config_hash'], 'trace config_hash');
	requiredDigest(trace['input_digest'], 'trace input_digest');
	const modelRefs = trace['model_refs'];
	if (
		!Array.isArray(modelRefs) ||
		!modelRefs.some(
			(reference) =>
				isRecord(reference) &&
				reference['id'] === 'rules-r32-e2e' &&
				reference['version'] === '1.0.0' &&
				isRecord(reference['registry_ref']) &&
				reference['registry_ref']['registry_id'] === 'rules-r32-e2e' &&
				reference['registry_ref']['registry_version'] === '1.0.0'
		) ||
		!Array.isArray(trace['stages'])
	) {
		throw new Error('the e2e decision trace provenance did not verify');
	}
	process.env['E2E_DECISION_RUN_ID'] = String(runId);
	process.env['E2E_DECISION_TRACE_ID'] = String(traceId);
	process.env['E2E_DECISION_CONFIG_DIGEST'] = configDigest;
	console.log(`[e2e] decision trace recorded: trace_id ${traceId}`);
}

/**
 * The cascade lane's document fixture (plan 18 §1, R18-10): ONE compact
 * memory whose content is a complete GFM document — a heading, a table, and
 * a fenced mermaid diagram — small enough to ride a single ingest chunk, so
 * the evidence-as-answer route (answer_from_memory) serves it VERBATIM and
 * the live DOM must render the whole pipeline: heading, table, island SVG.
 */
async function seedDocumentFixture(base: string): Promise<void> {
	const document = [
		'## Payload seal drill',
		'',
		'The drill has two stages and one gate.',
		'',
		'| stage | result |',
		'| --- | --- |',
		'| seal | verified |',
		'| verify | green |',
		'',
		'```mermaid',
		'graph TD; seal --> verify; verify -->|pass| push;',
		'```',
		'',
		'The drill ends with the push.'
	].join('\n');
	const add = await postJson(base, '/add', {
		text: document,
		title: 'Cascade e2e payload drill'
	});
	if (add['success'] !== true) throw new Error('the e2e document seed did not report success');
	console.log('[e2e] cascade document fixture seeded');
}

/**
 * Tee a kernel's streams into its own log FILE (the browser lane reads the
 * log as the kernel-side witness — R18-9/12's gate-trace half) while keeping
 * the harness's `[kernel]`-prefixed mirror on the runner's stdout. Raw chunk
 * append: the file is byte-faithful, line splits are the reader's business.
 */
function teeKernelLog(child: ChildProcess, logPath: string, prefix: string): void {
	writeFileSync(logPath, '');
	const pump = (stream: NodeJS.ReadableStream | null): void => {
		stream?.on('data', (chunk: Buffer) => {
			appendFileSync(logPath, chunk.toString());
			process.stdout.write(`[${prefix}] ${chunk}`);
		});
	};
	pump(child.stdout);
	pump(child.stderr);
}

export default async function (): Promise<() => Promise<void>> {
	if (!(await portIsFree(KERNEL_PORT))) {
		throw new Error(
			`port ${KERNEL_PORT} is already in use — refusing to run e2e against a process this harness did not boot`
		);
	}
	if (!(await portIsFree(CASCADE_PORT))) {
		throw new Error(
			`cascade port ${CASCADE_PORT} is already in use — refusing to run e2e against a process this harness did not boot`
		);
	}

	try {
		console.log('[e2e] building the current kernel server binary (debug)…');
		const build = spawnSync('cargo', ['build', '--offline', '--locked', '--bin', 'brain-server'], {
			cwd: kernelRoot,
			stdio: 'inherit'
		});
		if (build.status !== 0) throw new Error('kernel server build failed');

		// The chat bridge (M3-c, plan 23) is resolved BEFORE the spawn: the
		// env must be in the child's initial environment (chat_bridge() is a
		// once-initialized lazy). The e2e kernel runs from target/debug, so
		// the bridge is exported EXPLICITLY when a candidate binary exists
		// (the R139 posture: a machine without the bridge keeps every OTHER
		// surface — the sessions spec skips-with-reason on the 503 the kernel
		// answers by name).
		const bridgeCandidates = [
			process.env['BRAIN_AFM_BRIDGE'],
			join(kernelRoot, 'target', 'debug', 'brain-afm'),
			join(kernelRoot, 'shell-macos', '.build', 'out', 'Products', 'Debug', 'brain-afm'),
			join(kernelRoot, 'shell-macos', '.build', 'out', 'Products', 'Release', 'brain-afm')
		].filter((p): p is string => typeof p === 'string' && p.length > 0);
		const bridge = bridgeCandidates.find((p) => {
			try {
				return statSync(p).isFile();
			} catch {
				return false;
			}
		});
		if (bridge) {
			process.env['E2E_AFM_BRIDGE'] = bridge;
			console.log(`[e2e] AFM bridge resolved: ${bridge}`);
		} else {
			console.log('[e2e] no AFM bridge binary found — the chat-turn surfaces will answer chat_bridge_unavailable');
		}

		dataDir = mkdtempSync(join(tmpdir(), 'decision-e2e-kernel-'));
		const childEnv = { ...process.env };
		delete childEnv['AUTH_TOKEN'];
		delete childEnv['AUTH_TOKEN_FILE'];
		delete childEnv['BRAIN_TOKEN'];
		delete childEnv['BRAIN_TOKEN_FILE'];
		// THE TIER POSTURE (the writer-posture round's law, applied here): an
		// unset BRAIN_CHAT_MODEL now selects the default MLX writer tier, but
		// this harness's chat contract was built around the AFM tier — the
		// explicit EMPTY value omits the model field from the bridge wire
		// (Foundation Models, `on_device`), the same documented AFM escape the
		// vitest pins ride via `set_chat_model(Some(""))`. The harness env is
		// pinned so a machine's ambient default can never change what the
		// specs assert (the tier is part of the contract under test).
		delete childEnv['BRAIN_CHAT_MODEL'];
		const kernelBinary = join(kernelRoot, 'target/debug/brain-server');
		const inScratch = join(kernelRoot, 'scripts/in-scratch.sh');
		kernel = spawn(inScratch, [dataDir, String(KERNEL_PORT), kernelBinary], {
			cwd: kernelRoot,
			env: {
				...childEnv,
				BRAIN_CHAT_MODEL: '',
				BIND_HOST: '127.0.0.1',
				BRAIN_WRITE_POSTURE: 'open',
				BRAIN_AUDIT_READ_EVENTS: 'on',
				// The second is the app's own origin on Linux (sidecar.rs, APP_ORIGIN).
				CORS_ORIGINS: 'http://127.0.0.1:4173,http://tauri.localhost',
				// The AFM bridge is EXPLICIT here (never inherited): the candidate
				// was resolved above, and a machine without one keeps the kernel's
				// named 503 posture.
				...(process.env['E2E_AFM_BRIDGE']
					? { BRAIN_AFM_BRIDGE: process.env['E2E_AFM_BRIDGE'] }
					: {})
			},
			stdio: ['ignore', 'pipe', 'pipe']
		});
		const kernelLog = join(dataDir, 'kernel.log');
		teeKernelLog(kernel, kernelLog, 'kernel');
		process.env['E2E_KERNEL_LOG'] = kernelLog;
		await waitForHealth(KERNEL_URL, kernel, 120_000);
		console.log('[e2e] e2e kernel healthy');
		await waitForModelReady(KERNEL_URL, kernel, 120_000);
		console.log('[e2e] retrieval model ready — the bind-first load window is closed');

		await seedRecallFixture(KERNEL_URL);
		await seedDecisionFixture();

		// ── THE CASCADE KERNEL (plan 18 §1): the SAME binary, a SECOND
		// scratch db, the gate ARMED. The un-armed kernel above keeps every
		// existing pin's posture byte-identical; the armed wiring (R18-9/10)
		// runs against this one, reached through the page's own origin
		// override (the settings panel's law, loopback-enforced). The gate
		// env is EXPLICIT — the armed-values law: only the exact armed
		// values count.
		cascadeDataDir = mkdtempSync(join(tmpdir(), 'cascade-e2e-kernel-'));
		const cascadeLog = join(cascadeDataDir, 'kernel.log');
		process.env['E2E_CASCADE_KERNEL_LOG'] = cascadeLog;
		process.env['E2E_CASCADE_PORT'] = String(CASCADE_PORT);
		cascadeKernel = spawn(inScratch, [cascadeDataDir, String(CASCADE_PORT), kernelBinary], {
			cwd: kernelRoot,
			env: {
				...childEnv,
				// The same AFM-tier pin as the main kernel: this harness's chat
				// contract is the on_device posture on every kernel it boots (the
				// cascade lane's own writer tier is BRAIN_CASCADE_WRITER_MODEL,
				// untouched by this pin).
				BRAIN_CHAT_MODEL: '',
				BIND_HOST: '127.0.0.1',
				BRAIN_WRITE_POSTURE: 'open',
				BRAIN_AUDIT_READ_EVENTS: 'on',
				CORS_ORIGINS: 'http://127.0.0.1:4173',
				BRAIN_CHAT_CASCADE: '1',
				...(process.env['E2E_AFM_BRIDGE']
					? { BRAIN_AFM_BRIDGE: process.env['E2E_AFM_BRIDGE'] }
					: {})
			},
			stdio: ['ignore', 'pipe', 'pipe']
		});
		teeKernelLog(cascadeKernel, cascadeLog, 'cascade-kernel');
		await waitForHealth(CASCADE_URL, cascadeKernel, 120_000);
		console.log('[e2e] cascade kernel healthy');
		await waitForModelReady(CASCADE_URL, cascadeKernel, 120_000);
		console.log('[e2e] cascade retrieval model ready');

		await seedRecallFixture(CASCADE_URL);
		await seedDocumentFixture(CASCADE_URL);
		return cleanup;
	} catch (error) {
			await cleanup();
		throw error;
	}
}
