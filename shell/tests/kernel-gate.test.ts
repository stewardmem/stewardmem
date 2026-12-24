import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { render, screen } from '@testing-library/svelte';
import userEvent from '@testing-library/user-event';
import { shellRoot } from './fixtures';

/**
 * III-3 — the gate above the chrome, pinned at the IPC seam.
 *
 * The Rust contract is pinned in `src-tauri/src/sidecar_tests.rs`. This file
 * pins the only thing the webview owns: the STATE MACHINE. A refusal renders
 * no children; consent Cancel never starts; Continue starts once with
 * `consent: true`; a recorded consent starts without the dialog; the PWA
 * bypasses without invoking Tauri at all.
 *
 * The IPC stub is shared by `kernel_status`/`kernel_start` and by
 * `refreshBearer`'s `kernel_token` — the same import the app makes. A command
 * the component is not supposed to send throws, so an accidental second path
 * is a finding, not an `undefined`.
 */

const bridge = vi.hoisted(() => ({
	status: null as unknown,
	statusQueue: [] as unknown[],
	start: null as unknown,
	startQueue: [] as unknown[],
	token: 'test-token' as string | null,
	channel: 'direct' as string,
	posture: { posture: 'app', url: null, chosen: true } as unknown,
	install: null as unknown,
	detect: null as unknown,
	calls: [] as Array<{ command: string; args?: unknown }>
}));

/** The empty machine: every card absent, the port free — the report the
 * detection core returns over a bare home. */
const emptyReport = () => ({
	existing: null,
	openclaw: null,
	workspace: null,
	kernelOnPort: {
		running: false,
		version: null,
		holder: null,
		evidence: "GET /health on 127.0.0.1:8765 — the app's own probe"
	},
	updates: []
});

vi.mock('@tauri-apps/api/core', () => ({
	invoke: vi.fn(async (command: string, args?: unknown) => {
		bridge.calls.push({ command, args });
		if (command === 'kernel_status') {
			return bridge.statusQueue.length > 0 ? bridge.statusQueue.shift() : bridge.status;
		}
		if (command === 'kernel_start') {
			return bridge.startQueue.length > 0 ? bridge.startQueue.shift() : bridge.start;
		}
		if (command === 'kernel_proven') return true;
		if (command === 'kernel_token') return bridge.token;
		if (command === 'build_channel') return bridge.channel;
		if (command === 'service_posture') return bridge.posture;
		if (command === 'store_service_posture') return bridge.posture;
		if (command === 'detect_cards') {
			if (bridge.detect === null) throw new Error('unexpected command detect_cards');
			return bridge.detect;
		}
		if (command === 'service_install') {
			return (
				bridge.install ?? {
					outcome: 'installed',
					serviceLabel: 'com.stewardmem.shell.service'
				}
			);
		}
		throw new Error(`unexpected command ${command}`);
	})
}));

import { setBearer } from '../src/lib/api/token';
import { kernelRefusal } from '../src/lib/shell/app-kernel.js';
import KernelGateHost from './KernelGateHost.svelte';
import { searchModel } from '../src/lib/shell/search-model.svelte.js';

const DATA_ROOT = '/Users/test/Library/Application Support/com.stewardmem.shell/kernel';
const SERVICE_ROOT = '/Users/test/Library/Application Support/com.stewardmem.shell/service';
const SIDECAR = '/Applications/StewardMem.app/Contents/MacOS/brain-server';

function setTauri(): void {
	(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
}

function clearTauri(): void {
	delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
}

function status(overrides: Record<string, unknown> = {}): Record<string, unknown> {
	return {
		state: 'notRunning',
		kind: null,
		expected: '1.29.23',
		observed: null,
		sidecar: SIDECAR,
		dataRoot: DATA_ROOT,
		waitedMs: null,
		lastError: null,
		consentGranted: false,
		version: null,
		pid: null,
		...overrides
	};
}

async function axeViolations(): Promise<unknown[]> {
	const { default: axe } = await import('axe-core');
	const results = await axe.run(document.body, {
		runOnly: { type: 'tag', values: ['wcag2a', 'wcag2aa'] }
	});
	return results.violations;
}

beforeEach(() => {
	setTauri();
	setBearer(null);
	bridge.status = status();
	bridge.statusQueue = [];
	bridge.start = status({ state: 'started', version: '1.29.23', pid: 4242, consentGranted: true });
	bridge.startQueue = [];
	bridge.token = 'test-token';
	bridge.channel = 'direct';
	bridge.posture = { posture: 'app', url: null, chosen: true };
	bridge.install = null;
	bridge.detect = emptyReport();
	bridge.calls = [];
	vi.clearAllMocks();
});

afterEach(() => {
	vi.useRealTimers();
	clearTauri();
	setBearer(null);
	vi.clearAllMocks();
});

/**
 * P11 — a mismatch is a REFUSAL, not an empty app. Both versions are named,
 * no child content renders, and the gate never calls `kernel_start` over a
 * kernel it refused to adopt.
 */
test('mismatch_refuses_without_children', async () => {
	bridge.status = status({
		state: 'refused',
		kind: 'mismatch',
		expected: '1.29.23',
		observed: '9.9.9'
	});
	render(KernelGateHost);

	const refusal = await screen.findByTestId('kernel-refusal');
	expect(refusal.textContent).toContain('1.29.23');
	expect(refusal.textContent).toContain('9.9.9');
	expect(refusal.textContent).toContain(SIDECAR);
	expect(screen.queryByTestId('host-content')).toBeNull();
	expect(bridge.calls.filter((call) => call.command === 'kernel_start')).toHaveLength(0);

	expect(await axeViolations()).toEqual([]);
});

/**
 * P12a — Cancel is a blocked state, never a fall-through. The Rust side has
 * created nothing (consent=false returns before `create_dir_all`), so the
 * pin's UI half is "no start call, no children".
 */
test('consent_cancel_does_not_start', async () => {
	const user = userEvent.setup();
	render(KernelGateHost);

	const dialog = await screen.findByRole('dialog');
	expect(dialog.getAttribute('aria-modal')).toBe('true');
	expect(dialog.getAttribute('aria-labelledby')).toBe('kernel-consent-heading');
	expect(await axeViolations()).toEqual([]);

	await user.click(screen.getByRole('button', { name: 'Cancel' }));

	expect(await screen.findByTestId('kernel-blocked')).toBeTruthy();
	expect(bridge.calls.filter((call) => call.command === 'kernel_start')).toHaveLength(0);
	expect(screen.queryByTestId('host-content')).toBeNull();
});

/**
 * P12b — Continue starts ONCE with consent, then the bearer is read and the
 * app renders. The anti-vacuity arm asserts the IPC seam really received the
 * start and the token read.
 */
test('consent_continue_starts_then_ready_renders', async () => {
	const user = userEvent.setup();
	render(KernelGateHost);

	await screen.findByRole('dialog');
	await user.click(screen.getByRole('button', { name: 'Continue' }));

	expect(await screen.findByTestId('host-content')).toBeTruthy();
	const starts = bridge.calls.filter((call) => call.command === 'kernel_start');
	expect(starts).toHaveLength(1);
	expect(starts[0]?.args).toEqual({ consent: true });
	expect(bridge.calls.some((call) => call.command === 'kernel_token')).toBe(true);
});

/**
 * A recorded consent skips the dialog and starts on mount. This is the
 * second-launch path, and it must not show a consent screen it already has.
 */
test('a_recorded_consent_starts_without_the_dialog', async () => {
	bridge.status = status({ consentGranted: true });
	bridge.start = status({
		state: 'alreadyRunning',
		version: '1.29.23',
		consentGranted: true
	});
	render(KernelGateHost);

	expect(await screen.findByTestId('host-content')).toBeTruthy();
	expect(screen.queryByRole('dialog')).toBeNull();
	expect(bridge.calls.filter((call) => call.command === 'kernel_start')).toHaveLength(1);
});

/**
 * A start that succeeds in Rust but leaves no readable bearer must NOT render
 * an app that will receive 401s on every call. This is the fail-closed half of
 * "authentication is mandatory".
 */
test('a_started_kernel_without_a_readable_token_refuses', async () => {
	const user = userEvent.setup();
	bridge.token = null;
	render(KernelGateHost);

	await screen.findByRole('dialog');
	await user.click(screen.getByRole('button', { name: 'Continue' }));

	const refusal = await screen.findByTestId('kernel-refusal');
	expect(refusal.textContent).toContain('keychain');
	expect(screen.queryByTestId('host-content')).toBeNull();
});

/**
 * The PWA keeps its serving-origin posture: no Tauri runtime means no gate,
 * no command, and children render immediately.
 */
test('the_pwa_bypasses_the_gate_and_invokes_nothing', async () => {
	clearTauri();
	render(KernelGateHost);

	expect(await screen.findByTestId('host-content')).toBeTruthy();
	expect(bridge.calls).toHaveLength(0);
});

// ── W-2 — the posture decision (the ONE screen, offered once) ──────────────

/**
 * First run, consent recorded, NO posture marker: the ONE screen renders
 * with the three choices, A pre-selected, and NO start call yet — the
 * decision is the gate's only blocker, and B/C never block it.
 */
test('the_first_run_offers_the_posture_once_with_app_preselected', async () => {
	bridge.status = status({ consentGranted: true });
	bridge.posture = { posture: 'app', url: null, chosen: false };
	render(KernelGateHost);

	const screen_ = await screen.findByTestId('posture-screen');
	expect(screen_.getAttribute('aria-modal')).toBe('true');
	expect((screen.getByTestId('posture-app') as HTMLInputElement).checked).toBe(true);
	expect((screen.getByTestId('posture-service') as HTMLInputElement).checked).toBe(false);
	expect((screen.getByTestId('posture-external') as HTMLInputElement).checked).toBe(false);
	// The decision is the only blocker: nothing started behind it.
	expect(bridge.calls.filter((call) => call.command === 'kernel_start')).toHaveLength(0);
	expect(await axeViolations()).toEqual([]);
});

// ── W-T2 — the proposal cards: the machine's report beside the ONE choice ──

/**
 * D4 — a kernel already runs on 8765: the card names it with its version
 * and its evidence, and C arrives PRE-SELECTED with the loopback URL
 * prefilled — attach is the honest default when a kernel already runs.
 */
test('a_running_kernel_preselects_attach_and_the_card_names_it', async () => {
	bridge.status = status({ consentGranted: true });
	bridge.posture = { posture: 'app', url: null, chosen: false };
	bridge.detect = {
		...emptyReport(),
		kernelOnPort: {
			running: true,
			version: '1.29.38',
			holder: 'a kernel that answers as a Brain kernel, not started by this app',
			evidence: "GET /health on 127.0.0.1:8765 — the app's own probe"
		}
	};
	render(KernelGateHost);

	await screen.findByTestId('posture-screen');
	await screen.findByTestId('detection-card-kernel');
	expect((screen.getByTestId('posture-external') as HTMLInputElement).checked).toBe(true);
	expect((screen.getByTestId('posture-app') as HTMLInputElement).checked).toBe(false);
	expect(
		(screen.getByTestId('posture-url') as HTMLInputElement).value
	).toBe('http://127.0.0.1:8765');
	expect(screen.getByTestId('detection-card-kernel').textContent).toContain('1.29.38');
	expect(screen.getByTestId('detection-evidence-kernel').textContent).toContain(
		'GET /health on 127.0.0.1:8765'
	);
});

/**
 * D1 — an existing install: the card names the service's version, its path,
 * and the plist it was read from. A claim without a path is a lie.
 */
test('the_existing_service_card_names_the_version_the_path_and_the_evidence', async () => {
	bridge.status = status({ consentGranted: true });
	bridge.posture = { posture: 'app', url: null, chosen: false };
	bridge.detect = {
		...emptyReport(),
		existing: {
			binaryPath: '/Users/mark/.local/bin/brain-server',
			version: '1.29.37',
			running: false,
			evidence:
				'/Users/mark/Library/LaunchAgents/com.brain.server.plist → ProgramArguments[0] = /Users/mark/.local/bin/brain-server'
		}
	};
	render(KernelGateHost);

	await screen.findByTestId('posture-screen');
	await screen.findByTestId('detection-card-existing');
	// The existing service does NOT pre-select anything — the machine's fact
	// is named; the choice stays the user's (A keeps the HIG default).
	expect((screen.getByTestId('posture-app') as HTMLInputElement).checked).toBe(true);
	const card = screen.getByTestId('detection-card-existing');
	expect(card.textContent).toContain('1.29.37');
	expect(card.textContent).toContain('/Users/mark/.local/bin/brain-server');
	expect(screen.getByTestId('detection-evidence-existing').textContent).toContain(
		'Library/LaunchAgents/com.brain.server.plist'
	);
});

/**
 * D3 — the workspace memory: counted and sized, NEVER opened, and the
 * import is explicitly deferred to Settings (the installer never migrates
 * data).
 */
test('the_workspace_card_counts_and_defers_the_import', async () => {
	bridge.status = status({ consentGranted: true });
	bridge.posture = { posture: 'app', url: null, chosen: false };
	bridge.detect = {
		...emptyReport(),
		workspace: {
			databases: [
				{ name: 'brain-global.db', sizeBytes: 0, modifiedEpoch: 1 },
				{ name: 'brain-import-dom-10345000.db', sizeBytes: 8192, modifiedEpoch: 2 }
			],
			totalBytes: 8192,
			evidence: '/Users/mark/.openclaw/workspace — names, sizes, mtimes'
		}
	};
	render(KernelGateHost);

	await screen.findByTestId('posture-screen');
	const card = await screen.findByTestId('detection-card-workspace');
	expect(card.textContent).toContain('2');
	expect(card.textContent).toContain('8 KB');
	expect(card.textContent).toContain('import them later from Settings');
	expect(screen.getByTestId('detection-evidence-workspace').textContent).toContain(
		'/Users/mark/.openclaw/workspace'
	);
});

/**
 * D5 — the update card names BOTH versions: installed X, offered Y.
 */
test('the_update_card_names_both_versions', async () => {
	bridge.status = status({ consentGranted: true });
	bridge.posture = { posture: 'app', url: null, chosen: false };
	bridge.detect = {
		...emptyReport(),
		updates: [
			{
				binary: 'brain-server',
				installedVersion: '1.29.37',
				offeredVersion: '1.29.38',
				evidence:
					'/Users/mark/.local/bin/brain-server (--version) vs /offer/brain-server (--version)'
			}
		]
	};
	render(KernelGateHost);

	await screen.findByTestId('posture-screen');
	const card = await screen.findByTestId('detection-card-update');
	expect(card.textContent).toContain('brain-server');
	expect(card.textContent).toContain('1.29.37');
	expect(card.textContent).toContain('1.29.38');
	expect(screen.getByTestId('detection-evidence-update').textContent).toContain('--version');
});

/**
 * D2 — the OpenClaw integration is named with the config that carries it.
 */
test('the_openclaw_card_names_its_config', async () => {
	bridge.status = status({ consentGranted: true });
	bridge.posture = { posture: 'app', url: null, chosen: false };
	bridge.detect = {
		...emptyReport(),
		openclaw: { pluginEnabled: true, evidence: '/Users/mark/.openclaw/openclaw.json' }
	};
	render(KernelGateHost);

	await screen.findByTestId('posture-screen');
	expect(await screen.findByTestId('detection-card-openclaw').then((el) => el.textContent)).toContain('OpenClaw');
	expect(screen.getByTestId('detection-evidence-openclaw').textContent).toContain(
		'openclaw.json'
	);
});

/**
 * An EMPTY machine: A keeps the HIG default, and the absence is NAMED —
 * "nothing was touched", never a silent blank.
 */
test('an_empty_machine_leaves_app_preselected_and_names_the_nothing_found_law', async () => {
	bridge.status = status({ consentGranted: true });
	bridge.posture = { posture: 'app', url: null, chosen: false };
	render(KernelGateHost);

	await screen.findByTestId('posture-screen');
	expect((screen.getByTestId('posture-app') as HTMLInputElement).checked).toBe(true);
	expect((await screen.findByTestId('detection-nothing-found')).textContent).toContain(
		'nothing was touched'
	);
	expect(screen.queryByTestId('detection-card-existing')).toBeNull();
});

/**
 * An older core without the detector: no cards, the gate stands as it was —
 * a missing detection is never a crash and never a guess.
 */
test('an_older_core_without_the_detector_leaves_a_standing_gate', async () => {
	bridge.status = status({ consentGranted: true });
	bridge.posture = { posture: 'app', url: null, chosen: false };
	bridge.detect = null; // the handler throws — the command does not exist
	render(KernelGateHost);

	await screen.findByTestId('posture-screen');
	expect((screen.getByTestId('posture-app') as HTMLInputElement).checked).toBe(true);
	expect(screen.queryByTestId('detection-cards')).toBeNull();
	expect(await axeViolations()).toEqual([]);
});

/**
 * Continue with A: the choice is STORED first, then the kernel starts —
 * the same start-once contract as the consent screen.
 */
test('choosing_app_stores_the_marker_and_starts_once', async () => {
	const user = userEvent.setup();
	bridge.status = status({ consentGranted: true });
	bridge.posture = { posture: 'app', url: null, chosen: false };
	render(KernelGateHost);

	await screen.findByTestId('posture-screen');
	await user.click(screen.getByTestId('posture-continue'));

	expect(await screen.findByTestId('host-content')).toBeTruthy();
	const stores = bridge.calls.filter((call) => call.command === 'store_service_posture');
	expect(stores).toHaveLength(1);
	expect(stores[0]?.args).toEqual({ posture: 'app' });
	const starts = bridge.calls.filter((call) => call.command === 'kernel_start');
	expect(starts).toHaveLength(1);
	expect(starts[0]?.args).toEqual({ consent: true });
});

/**
 * A held port REFUSES posture B naming its holder, ON the decision screen —
 * A and C remain right there. No children render over a refusal.
 */
test('a_held_port_refuses_posture_b_naming_the_holder', async () => {
	const user = userEvent.setup();
	bridge.status = status({ consentGranted: true });
	bridge.posture = { posture: 'app', url: null, chosen: false };
	bridge.install = {
		outcome: 'refused',
		kind: 'portHeld',
		holder: 'a kernel that answers as a Brain kernel, not started by this app',
		error: 'the port 127.0.0.1:8765 is held by a kernel that answers as a Brain kernel, not started by this app; posture B was not installed'
	};
	render(KernelGateHost);

	await screen.findByTestId('posture-screen');
	await user.click(screen.getByTestId('posture-service'));
	await user.click(screen.getByTestId('posture-continue'));

	const outcome = await screen.findByTestId('posture-outcome');
	expect(outcome.textContent).toContain('not started by this app');
	// The install answers `outcome: 'refused'` with `kind: 'portHeld'`; the
	// held-port sentence is chosen by the kind.
	expect(outcome.textContent).toContain('is using the port StewardMem needs');
	// No start was attempted over the refused install: the app never spawns
	// a kernel of its own while the service owns the port.
	expect(bridge.calls.filter((call) => call.command === 'kernel_start')).toHaveLength(0);
	expect(screen.queryByTestId('host-content')).toBeNull();
});

/**
 * The Signal sentence renders in B's confirmation — the factual sentence,
 * with NO install affordance for the gateway (the MAS law: describe only).
 */
test('the_signal_sentence_renders_in_the_b_confirmation', async () => {
	bridge.status = status({ consentGranted: true });
	bridge.posture = { posture: 'app', url: null, chosen: false };
	render(KernelGateHost);

	await screen.findByTestId('posture-screen');
	expect(screen.queryByTestId('posture-signal')).toBeNull();
	const user = userEvent.setup();
	await user.click(screen.getByTestId('posture-service'));
	expect(screen.getByTestId('posture-signal').textContent).toContain('Signal gateway');
	// Describe only: nothing on this screen installs, downloads, or executes
	// a gateway — the invoke stub refuses any command beyond the posture's own.
});

/**
 * Posture C with a non-loopback URL is refused at the door and stores
 * NOTHING — the wire's local-only law, named.
 */
test('a_non_loopback_url_is_refused_and_stores_nothing', async () => {
	const user = userEvent.setup();
	bridge.status = status({ consentGranted: true });
	bridge.posture = { posture: 'app', url: null, chosen: false };
	render(KernelGateHost);

	await screen.findByTestId('posture-screen');
	await user.click(screen.getByTestId('posture-external'));
	await user.type(screen.getByTestId('posture-url'), 'https://kernel.example.com:8765');
	await user.click(screen.getByTestId('posture-continue'));

	expect(await screen.findByTestId('posture-url-invalid')).toBeTruthy();
	expect(
		bridge.calls.filter((call) => call.command === 'store_service_posture')
	).toHaveLength(0);
});

/**
 * The store edition NEVER shows the posture screen: build_channel 'mas'
 * goes straight to today's behavior (the runtime half of the config
 * boundary that compiles the commands out of the mas build).
 */
test('the_mas_channel_never_shows_the_posture_screen', async () => {
	bridge.channel = 'mas';
	bridge.status = status({ consentGranted: true });
	bridge.posture = { posture: 'app', url: null, chosen: false };
	render(KernelGateHost);

	expect(await screen.findByTestId('host-content')).toBeTruthy();
	expect(screen.queryByTestId('posture-screen')).toBeNull();
	expect(bridge.calls.some((call) => call.command === 'service_posture')).toBe(false);
	expect(bridge.calls.filter((call) => call.command === 'kernel_start')).toHaveLength(1);
});

/**
 * The wizard makes NO network call anywhere in the posture flow: the only
 * transport is the IPC seam (source-scan over the two surfaces the wizard
 * owns).
 */
test('the_wizard_surfaces_hold_no_wire_transport', async () => {
	const { readFileSync } = await import('node:fs');
	for (const file of [
		'../src/lib/components/KernelGate.svelte',
		'../src/lib/components/settings/run-mode-section.svelte'
	]) {
		const source = readFileSync(new URL(file, import.meta.url), 'utf8');
		// fetch( appears ONLY in comments if at all; no XHR, no EventSource,
		// no import of the wire modules beyond the base accessor the gate
		// already owned (the posture phase itself never sends).
		expect(source).not.toMatch(/(?<!\/\/.*)\bfetch\s*\(/);
		expect(source).not.toContain('XMLHttpRequest');
		expect(source).not.toContain('new EventSource');
	}
});

// ── the store edition's own port (2026-12-16) ──────────────────────────────

/**
 * The store edition's kernel answers on a port of its own, which the core
 * names. The wire must follow it BEFORE the app renders, or the first read
 * goes to whatever kernel holds 8765.
 */
test('the_wire_follows_the_port_the_core_names', async () => {
	const { apiBase, resetApiBase } = await import('../src/lib/api/client');
	bridge.channel = 'mas';
	bridge.status = status({ consentGranted: true, base: 'http://127.0.0.1:18765' });
	bridge.start = status({
		state: 'started',
		consentGranted: true,
		base: 'http://127.0.0.1:28765'
	});
	render(KernelGateHost);
	try {
		expect(await screen.findByTestId('host-content')).toBeTruthy();
		expect(apiBase()).toBe('http://127.0.0.1:28765');
	} finally {
		resetApiBase();
	}
});

function serviceChosen(): void {
	bridge.status = status({ consentGranted: true });
	bridge.posture = { posture: 'service', url: null, chosen: true };
}

/**
 * A cold start of the background service can outlast the install's own
 * wait. The gate shows a starting state and keeps reading the kernel's
 * status until it answers, instead of a refusal that never clears.
 */
test('a_service_still_starting_after_install_shows_starting_and_opens_when_ready', async () => {
	vi.useFakeTimers({ toFake: ['setTimeout', 'Date'] });
	serviceChosen();
	bridge.install = { outcome: 'starting', dataRoot: SERVICE_ROOT };
	render(KernelGateHost);

	await vi.waitFor(() => screen.getByText(/background service is starting/), { timeout: 2_000 });
	expect(screen.queryByTestId('kernel-refusal')).toBeNull();
	bridge.status = status({ state: 'ready', version: '1.29.23', consentGranted: true });
	await vi.advanceTimersByTimeAsync(2_000);
	await vi.advanceTimersByTimeAsync(10);
	expect(screen.queryByTestId('host-content')).not.toBeNull();
});

test('an_installed_service_that_is_not_ready_yet_is_waited_for', async () => {
	vi.useFakeTimers({ toFake: ['setTimeout', 'Date'] });
	serviceChosen();
	bridge.install = { outcome: 'installed', dataRoot: SERVICE_ROOT };
	bridge.statusQueue = [status({ consentGranted: true }), status({ consentGranted: true })];
	render(KernelGateHost);

	await vi.waitFor(() => screen.getByText(/background service is starting/), { timeout: 2_000 });
	bridge.status = status({ state: 'ready', version: '1.29.23', consentGranted: true });
	await vi.advanceTimersByTimeAsync(2_000);
	await vi.advanceTimersByTimeAsync(10);
	expect(screen.queryByTestId('host-content')).not.toBeNull();
});

/**
 * The wait is bounded: after two minutes the gate refuses, says nothing was
 * stopped, and names the service's own data folder.
 */
test('a_service_that_never_answers_is_refused_after_two_minutes_naming_its_folder', async () => {
	vi.useFakeTimers({ toFake: ['setTimeout', 'Date'] });
	serviceChosen();
	bridge.install = { outcome: 'starting', dataRoot: SERVICE_ROOT };
	render(KernelGateHost);

	await vi.waitFor(() => screen.getByText(/background service is starting/), { timeout: 2_000 });
	for (let step = 0; step < 62; step += 1) await vi.advanceTimersByTimeAsync(2_000);
	const refusal = screen.getByTestId('kernel-refusal');
	expect(refusal.textContent).toContain('did not answer within two minutes');
	expect(refusal.textContent).toContain(SERVICE_ROOT);
	expect(refusal.textContent).not.toContain(DATA_ROOT);
	const reads = bridge.calls.filter((call) => call.command === 'kernel_status').length;
	await vi.advanceTimersByTimeAsync(30_000);
	expect(bridge.calls.filter((call) => call.command === 'kernel_status').length).toBe(reads);
});

/** A refusal in the service posture names the service's folder, not the
 * app kernel's. */
test('a_refusal_in_the_service_posture_names_the_service_folder', async () => {
	serviceChosen();
	bridge.install = { outcome: 'alreadyInstalled', dataRoot: SERVICE_ROOT };
	bridge.statusQueue = [
		status({ consentGranted: true }),
		status({ state: 'refused', kind: 'mismatch', observed: '1.0.0', consentGranted: true })
	];
	render(KernelGateHost);

	const refusal = await screen.findByTestId('kernel-refusal');
	expect(refusal.textContent).toContain('not the version this app was built with');
	expect(refusal.textContent).toContain(SERVICE_ROOT);
	expect(refusal.textContent).not.toContain(DATA_ROOT);
});

/**
 * The app's own kernel still loading at the core's bound is `starting`:
 * the gate asks again instead of refusing a kernel that is fine.
 */
test('the_app_kernel_still_starting_is_waited_for_again', async () => {
	bridge.status = status({ consentGranted: true });
	bridge.startQueue = [
		status({ state: 'starting', expected: '1.29.23', pid: 4242, waitedMs: 30000, consentGranted: true })
	];
	vi.useFakeTimers({ toFake: ['setTimeout', 'Date'] });
	render(KernelGateHost);

	const starts = () => bridge.calls.filter((call) => call.command === 'kernel_start');
	await vi.waitFor(() => expect(starts()).toHaveLength(1), { timeout: 2_000 });
	expect(screen.queryByTestId('kernel-refusal')).toBeNull();
	await vi.advanceTimersByTimeAsync(2_000);
	await vi.waitFor(() => screen.getByTestId('host-content'), { timeout: 2_000 });
	expect(starts()).toHaveLength(2);
});

test('a_kernel_that_exited_while_starting_is_named', async () => {
	bridge.status = status({ consentGranted: true });
	bridge.start = status({
		state: 'refused',
		kind: 'kernelExited',
		waitedMs: 900,
		lastError: 'the sidecar exited with exit status: 3; no response on 127.0.0.1:8765',
		consentGranted: true
	});
	render(KernelGateHost);

	const refusal = await screen.findByTestId('kernel-refusal');
	expect(refusal.textContent).toContain('stopped while it was starting');
	expect(refusal.textContent).toContain('exit status: 3');
});

test('every_reason_the_core_gives_has_one_sentence_in_one_place', () => {
	const core = readFileSync(join(shellRoot, 'src-tauri/src/sidecar.rs'), 'utf8');
	const named = core.split('impl ContractError {')[1]?.split("fn kind(&self) -> &'static str {")[1];
	const kinds = [...(named?.split('\n    }\n')[0] ?? '').matchAll(/=> "(\w+)"/g)].map((kind) => kind[1] ?? '');
	expect(kinds.length).toBeGreaterThan(12);
	expect(kinds).toContain('foreign');
	const unnamed = kernelRefusal('a reason nobody wrote');
	const page = ['unproven', 'stillStarting', 'kernelLost', 'serviceTimeout', 'statusFailed', 'startFailed'];
	for (const kind of [...kinds, ...page]) {
		expect(kernelRefusal(kind), kind).not.toBe(unnamed);
		expect(kernelRefusal(kind), kind).toMatch(/^[A-Z].* .*\.$/);
	}
	const src = join(shellRoot, 'src');
	const words = readdirSync(src, { recursive: true })
		.map(String)
		.filter((file) => /^(lib|routes)\/.*\.(ts|svelte)$/.test(file))
		.filter((file) => readFileSync(join(src, file), 'utf8').includes("'gate.refused.foreign'"));
	expect(words).toEqual(['lib/shell/app-kernel.ts']);
});

test('a_kernel_with_another_signature_is_refused_in_plain_words', async () => {
	for (const kind of ['sidecar_signature_mismatch', 'sidecar_signature_unreadable']) {
		bridge.status = status({ consentGranted: true });
		bridge.start = status({ state: 'refused', kind, consentGranted: true });
		const { unmount } = render(KernelGateHost);
		const refusal = await screen.findByTestId('kernel-refusal');
		expect(refusal.querySelector('[role="alert"]')?.textContent).toMatch(
			/brain-server.*Install StewardMem again\.$/
		);
		unmount();
	}
	bridge.posture = { posture: 'app', url: null, chosen: false };
	bridge.install = {
		outcome: 'refused',
		kind: 'sidecar_signature_mismatch',
		error: 'the bundled program brain-server does not carry this app\'s signature'
	};
	render(KernelGateHost);
	const user = userEvent.setup();
	await user.click(await screen.findByTestId('posture-service'));
	await user.click(screen.getByTestId('posture-continue'));
	const outcome = await screen.findByTestId('posture-outcome');
	expect(outcome.textContent).toMatch(/brain-server.*Install StewardMem again\./);
	expect(outcome.textContent).not.toContain('bundled program');

	bridge.install = { outcome: 'refused', kind: 'launchctl', error: 'launchctl bootstrap failed: 5' };
	await user.click(screen.getByTestId('posture-continue'));
	await vi.waitFor(() =>
		expect(screen.getByTestId('posture-outcome').textContent).toContain('macOS refused the change')
	);
	expect(screen.getByTestId('posture-outcome').textContent).not.toContain('bootstrap');
	expect(bridge.calls.some((call) => call.command === 'programs_refused')).toBe(false);
});

test('the_programs_are_checked_once_the_kernel_runs', async () => {
	bridge.status = status({ consentGranted: true });
	render(KernelGateHost);
	await screen.findByTestId('host-content');
	const order: string[] = [];
	await vi.waitFor(() => {
		order.splice(0, order.length, ...bridge.calls.map((call) => call.command));
		expect(order).toContain('programs_refused');
	});
	expect(order.filter((command) => command === 'programs_refused')).toHaveLength(1);
	expect(order.indexOf('programs_refused')).toBeGreaterThan(order.indexOf('kernel_start'));
});

test('the_search_model_is_asked_about_once_the_kernel_runs', async () => {
	searchModel.asked = false;
	bridge.status = status({ consentGranted: true });
	render(KernelGateHost);
	await screen.findByTestId('host-content');
	const order = () => bridge.calls.map((call) => call.command);
	await vi.waitFor(() => expect(order()).toContain('search_model_status'));
	expect(order().indexOf('search_model_status')).toBeGreaterThan(order().indexOf('kernel_start'));
	const layout = readFileSync(join(shellRoot, 'src/routes/+layout.svelte'), 'utf8');
	expect(layout).toContain('<SearchModelNotice />');
});

/**
 * A held port that does not answer in time is a kernel still loading, not
 * another program: the gate shows its starting state and keeps reading the
 * status instead of refusing.
 */
test('a_silent_port_is_waited_for_and_never_called_foreign', async () => {
	vi.useFakeTimers({ toFake: ['setTimeout', 'Date'] });
	bridge.statusQueue = [status({ state: 'refused', kind: 'unanswered', consentGranted: true })];
	bridge.status = status({ state: 'ready', version: '1.29.23', consentGranted: true });
	render(KernelGateHost);

	await vi.waitFor(() => screen.getByTestId('kernel-starting'), { timeout: 2_000 });
	expect(screen.queryByTestId('kernel-refusal')).toBeNull();
	await vi.advanceTimersByTimeAsync(2_000);
	await vi.waitFor(() => screen.getByTestId('host-content'), { timeout: 2_000 });
});

test('a_port_silent_for_two_minutes_is_refused_as_silent', async () => {
	vi.useFakeTimers({ toFake: ['setTimeout', 'Date'] });
	bridge.status = status({ state: 'refused', kind: 'unanswered', consentGranted: true });
	render(KernelGateHost);

	await vi.waitFor(() => screen.getByTestId('kernel-starting'), { timeout: 2_000 });
	for (let step = 0; step < 62; step += 1) await vi.advanceTimersByTimeAsync(2_000);
	const refusal = screen.getByTestId('kernel-refusal');
	expect(refusal.textContent).toContain('nothing answered');
	expect(refusal.textContent).not.toContain('does not answer as a Brain kernel');
});

/**
 * The gate never shows an empty page while a call is still out. A status
 * read that has not come back shows the checking line, and a login start
 * of a service already chosen shows the service's starting line while the
 * install runs, not the decision screen.
 */
test('a_gate_waiting_on_the_core_always_says_what_it_waits_for', async () => {
	bridge.status = new Promise(() => {}) as never;
	const pending = render(KernelGateHost);
	await vi.waitFor(() => screen.getByText(/checking/i), { timeout: 2_000 });
	expect(screen.getByTestId('kernel-starting').textContent?.trim()).not.toBe('');
	pending.unmount();

	serviceChosen();
	bridge.install = new Promise(() => {});
	render(KernelGateHost);
	await vi.waitFor(() => screen.getByText(/background service is starting/), { timeout: 2_000 });
	expect(screen.queryByTestId('posture-screen')).toBeNull();
});

const answering = (proven: boolean | null) =>
	status({ state: 'ready', version: '1.29.23', consentGranted: true, proven });

const sent = (command: string) => bridge.calls.filter((call) => call.command === command);

test('a_kernel_that_is_not_ours_is_asked_about_before_the_app_opens', async () => {
	const user = userEvent.setup();
	bridge.status = answering(false);
	bridge.detect = {
		...emptyReport(),
		kernelOnPort: { running: true, version: '1.29.38', holder: 'another kernel', evidence: 'GET /health' }
	};
	render(KernelGateHost);

	await screen.findByTestId('posture-screen');
	const outcome = await screen.findByTestId('posture-outcome');
	expect(outcome.textContent).toContain('was not started by this app');
	expect(outcome.textContent).toContain('nothing was sent to it');
	await vi.waitFor(() =>
		expect((screen.getByTestId('posture-external') as HTMLInputElement).checked).toBe(true)
	);
	expect(screen.queryByTestId('host-content')).toBeNull();
	expect(sent('kernel_token'), 'no token is read for it').toHaveLength(0);
	expect(await axeViolations()).toEqual([]);

	bridge.start = status({ state: 'alreadyRunning', consentGranted: true, proven: false });
	await user.click(screen.getByTestId('posture-app'));
	await user.click(screen.getByTestId('posture-continue'));
	const refusal = await screen.findByTestId('kernel-refusal');
	expect(refusal.textContent).toContain('was not started by this app');
	expect(sent('kernel_token')).toHaveLength(0);
});

test('a_kernel_that_proves_itself_and_one_from_an_older_core_open_the_app', async () => {
	for (const proven of [true, null]) {
		bridge.status = answering(proven);
		const opened = render(KernelGateHost);
		await screen.findByTestId('host-content');
		opened.unmount();
	}
	expect(sent('service_posture').length, 'only the external choice is read').toBeLessThanOrEqual(2);
});

test('the_background_service_is_waited_for_until_it_proves_itself', async () => {
	serviceChosen();
	bridge.statusQueue = [answering(false), answering(false)];
	bridge.status = answering(true);
	vi.useFakeTimers({ toFake: ['setTimeout', 'Date'] });
	render(KernelGateHost);
	await vi.waitFor(() => expect(sent('service_install')).toHaveLength(1), { timeout: 2_000 });
	await vi.waitFor(() => expect(sent('kernel_status')).toHaveLength(2), { timeout: 2_000 });
	expect(screen.queryByTestId('host-content')).toBeNull();
	await vi.advanceTimersByTimeAsync(2_000);
	await vi.waitFor(() => screen.getByTestId('host-content'), { timeout: 2_000 });
	expect(sent('service_install')).toHaveLength(1);
});

test('the_external_choice_opens_the_app_without_asking_whose_kernel_it_is', async () => {
	bridge.posture = { posture: 'external', url: 'http://127.0.0.1:8765', chosen: true };
	bridge.status = answering(false);
	render(KernelGateHost);
	await screen.findByTestId('host-content');
	expect(sent('kernel_status')).toHaveLength(0);
	expect(screen.queryByTestId('posture-screen')).toBeNull();
});

test('the_store_edition_refuses_a_kernel_that_is_not_its_own', async () => {
	bridge.channel = 'mas';
	bridge.status = answering(false);
	render(KernelGateHost);
	const refusal = await screen.findByTestId('kernel-refusal');
	expect(refusal.textContent).toContain('was not started by this app');
	expect(sent('service_posture')).toHaveLength(0);
	expect(screen.queryByTestId('host-content')).toBeNull();
});
