import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { render, screen } from '@testing-library/svelte';
import userEvent from '@testing-library/user-event';

const bridge = vi.hoisted(() => ({
	posture: { posture: 'app', url: null, chosen: true } as unknown,
	readFails: false,
	install: { outcome: 'installed' } as unknown,
	uninstall: {} as unknown,
	detect: [] as unknown[],
	detected: null as Promise<void> | null,
	reconcileFails: false,
	status: { state: 'ready' } as unknown,
	starts: [{ state: 'started', consentGranted: true }] as unknown[],
	startConsent: [] as unknown[],
	calls: [] as string[],
	epoch: (): number => 0,
	epochs: {} as Record<string, number>
}));

/** The machine's report with or without a kernel answering on 8765. */
function report(kernelRunning: boolean): unknown {
	return {
		existing: null,
		openclaw: null,
		workspace: null,
		kernelOnPort: {
			running: kernelRunning,
			version: kernelRunning ? '1.29.56' : null,
			holder: null,
			evidence: "GET /health on 127.0.0.1:8765, the app's own probe"
		},
		updates: []
	};
}

vi.mock('@tauri-apps/api/core', () => ({
	invoke: vi.fn(async (command: string, args?: { consent?: boolean }) => {
		bridge.calls.push(command);
		bridge.epochs[command] = bridge.epoch();
		if (command === 'build_channel') return 'direct';
		if (command === 'service_posture') return bridge.posture;
		if (command === 'store_service_posture') return bridge.posture;
		if (command === 'read_folders') {
			if (bridge.readFails) throw new Error('grant_unreachable');
			return [];
		}
		if (command === 'service_install') return bridge.install;
		if (command === 'kernel_start') {
			bridge.startConsent.push(args?.consent);
			const next = bridge.starts.length > 1 ? bridge.starts.shift() : bridge.starts[0];
			if (next instanceof Error) throw next;
			return next;
		}
		if (command === 'kernel_proven') return true;
		if (command === 'kernel_token') return 'app-bearer';
		if (command === 'kernel_status') return bridge.status;
		if (command === 'reconcile_folders') {
			if (bridge.reconcileFails) throw new Error('grant_unreachable');
			return { recorded: [], revoked: [], refused: [] };
		}
		if (command === 'service_uninstall') {
			if (bridge.uninstall instanceof Error) throw bridge.uninstall;
			return bridge.uninstall;
		}
		if (command === 'detect_cards') {
			const next = bridge.detect.length > 1 ? bridge.detect.shift() : bridge.detect[0];
			if (next === undefined) throw new Error('no cards here');
			await bridge.detected;
			return next;
		}
		throw new Error(`unexpected command ${command}`);
	})
}));

import RunModeSection from '../src/lib/components/settings/run-mode-section.svelte';
import { kernelRefusal } from '../src/lib/shell/app-kernel.js';
import { currentCredentialEpoch } from '../src/lib/shell/frame.svelte.js';
import en from '../src/lib/i18n/en.json';

const order = (...commands: string[]) => commands.map((command) => bridge.calls.indexOf(command));

async function choose(value: 'app' | 'service') {
	const user = userEvent.setup();
	render(RunModeSection);
	await screen.findByTestId('settings-runmode');
	await user.click(screen.getByText('Change'));
	await user.click(screen.getByTestId(`settings-runmode-${value}`));
	return user;
}

beforeEach(() => {
	(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
	bridge.posture = { posture: 'app', url: null, chosen: true };
	bridge.readFails = false;
	bridge.install = { outcome: 'installed' };
	bridge.uninstall = { outcome: 'uninstalled', removed: [], offered: [], residue: [] };
	bridge.detect = [];
	bridge.detected = null;
	bridge.reconcileFails = false;
	bridge.status = { state: 'ready' };
	bridge.starts = [{ state: 'started', consentGranted: true }];
	bridge.startConsent = [];
	bridge.calls = [];
	bridge.epoch = currentCredentialEpoch;
	bridge.epochs = {};
});

afterEach(() => {
	delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
});

test('the_service_starts_only_after_the_app_has_read_the_folders', async () => {
	const user = await choose('service');
	await user.click(screen.getByRole('button', { name: 'Apply' }));
	await screen.findByTestId('settings-runmode-outcome');
	const [read, stored, installed] = order('read_folders', 'store_service_posture', 'service_install');
	expect(read).toBeGreaterThan(-1);
	expect(read).toBeLessThan(stored ?? -1);
	expect(stored).toBeLessThan(installed ?? -1);
	expect(bridge.calls.filter((call) => call === 'read_folders')).toHaveLength(1);
});

test('a_failed_first_read_never_blocks_the_install', async () => {
	bridge.readFails = true;
	const user = await choose('service');
	await user.click(screen.getByRole('button', { name: 'Apply' }));
	const outcome = await screen.findByTestId('settings-runmode-outcome');
	const [read, installed] = order('read_folders', 'service_install');
	expect(read).toBeGreaterThan(-1);
	expect(read).toBeLessThan(installed ?? -1);
	expect(outcome.textContent).not.toContain('grant_unreachable');
});

test('choosing_the_app_posture_makes_no_read', async () => {
	const user = await choose('service');
	await user.click(screen.getByRole('button', { name: 'Apply' }));
	await screen.findByTestId('settings-runmode-outcome');
	expect(bridge.calls).toContain('read_folders');
	bridge.calls = [];
	await user.click(screen.getByTestId('settings-runmode-app'));
	await user.click(screen.getByRole('button', { name: 'Apply' }));
	await vi.waitFor(() => expect(bridge.calls).toContain('service_uninstall'));
	expect(bridge.calls).not.toContain('read_folders');
});

test('the_service_choice_says_macos_remembers_access_per_app', async () => {
	const user = await choose('service');
	expect(screen.getByTestId('settings-runmode-per-app').textContent).toContain(
		'macOS remembers folder access per app'
	);
	await user.click(screen.getByTestId('settings-runmode-app'));
	expect(screen.queryByTestId('settings-runmode-per-app')).toBeNull();
	expect(bridge.calls).not.toContain('read_folders');
});

test('the_change_panel_preselects_the_current_mode', async () => {
	bridge.posture = { posture: 'service', url: null, chosen: true };
	const user = userEvent.setup();
	render(RunModeSection);
	await screen.findByTestId('settings-runmode');
	await user.click(screen.getByText('Change'));
	expect((screen.getByTestId('settings-runmode-service') as HTMLInputElement).checked).toBe(true);
	expect((screen.getByTestId('settings-runmode-app') as HTMLInputElement).checked).toBe(false);
});

const current = () => screen.getByTestId('settings-runmode-current').textContent?.trim();
const stop = () => screen.queryByRole('button', { name: en['settings.runmode.uninstall'] });

test('a_service_still_on_this_mac_is_shown_whatever_was_chosen', async () => {
	bridge.posture = { posture: 'app', url: null, chosen: true, installed: true };
	render(RunModeSection);
	await screen.findByTestId('settings-runmode');
	expect(current()).toBe(en['settings.runmode.stillInstalled']);
	expect(screen.queryByText(en['settings.runmode.current.app'])).toBeNull();

	await userEvent.setup().click(stop() as HTMLElement);
	await vi.waitFor(() => expect(current()).toBe(en['settings.runmode.current.app']));
	expect(bridge.calls).toContain('service_uninstall');
	expect(stop()).toBeNull();
});

test('a_service_beside_another_kernel_is_shown_too', async () => {
	bridge.posture = { posture: 'external', url: 'http://127.0.0.1:9000', chosen: true, installed: true };
	render(RunModeSection);
	await screen.findByTestId('settings-runmode');
	expect(current()).toContain('http://127.0.0.1:9000');
	expect(screen.getByTestId('settings-runmode-still-installed').textContent?.trim()).toBe(
		en['settings.runmode.stillInstalled']
	);
	expect(stop()).not.toBeNull();
});

test('a_chosen_service_that_is_not_there_is_not_called_running', async () => {
	bridge.posture = { posture: 'service', url: null, chosen: true, installed: false };
	render(RunModeSection);
	await screen.findByTestId('settings-runmode');
	expect(current()).toBe(en['settings.runmode.current.missing']);
	expect(stop(), 'the choice can still be left').not.toBeNull();
});

const CORE_WORDS = 'the words of the core, in English';
const refusedWith = (kind: string | null, more: object = {}) => ({
	outcome: 'refused',
	removed: [],
	offered: [],
	residue: [],
	kind,
	error: CORE_WORDS,
	...more
});

test('every_refused_install_is_told_in_the_readers_language', async () => {
	const user = await choose('service');
	const told = () => screen.getByTestId('settings-runmode-outcome').textContent?.trim();
	for (const [kind, sentence] of [
		['consentRefused', en['gate.refused.consentRefused']],
		['versionMismatch', en['gate.refused.mismatch']],
		['missingSidecar', en['gate.refused.missingSidecar']],
		['provenanceMissing', en['gate.refused.missingProvenance']],
		['tokenUnavailable', en['posture.refused.keychain']],
		['serviceDidNotAnswer', en['posture.refused.noAnswer']],
		['launchctl', en['posture.refused.launchctl']],
		['filesystem', en['posture.refused.filesystem']],
		['agentStillRunning', en['posture.refused.stillRunning']],
		['foreignProgram', en['posture.refused.foreignProgram']],
		['a_code_of_a_later_core', en['posture.refused.other']],
		[null, en['posture.refused.other']]
	] as const) {
		bridge.install = refusedWith(kind);
		await user.click(screen.getByRole('button', { name: 'Apply' }));
		await vi.waitFor(() =>
			expect(told(), String(kind)).toBe(en['posture.outcome.refused'].replace('{error}', sentence))
		);
	}
	for (const [holderKind, holder] of [
		['kernel', en['posture.holder.kernel']],
		['foreign', en['posture.holder.foreign']],
		['unanswered', en['posture.holder.unanswered']]
	] as const) {
		bridge.install = refusedWith('portHeld', { holder: CORE_WORDS, holderKind });
		await user.click(screen.getByRole('button', { name: 'Apply' }));
		await vi.waitFor(() =>
			expect(told(), holderKind).toBe(en['posture.outcome.portHeld'].replace('{holder}', holder))
		);
	}
});

test('a_refused_removal_is_told_in_the_readers_language_and_the_service_stays_shown', async () => {
	bridge.posture = { posture: 'service', url: null, chosen: true, installed: true };
	const user = userEvent.setup();
	render(RunModeSection);
	await screen.findByTestId('settings-runmode');
	bridge.posture = { posture: 'app', url: null, chosen: true, installed: true };
	for (const [answer, sentence] of [
		[refusedWith('launchctl'), en['posture.refused.launchctl']],
		[refusedWith('filesystem'), en['posture.refused.filesystem']],
		[new Error(CORE_WORDS), en['posture.refused.other']]
	] as const) {
		bridge.uninstall = answer;
		await user.click(stop() as HTMLElement);
		await vi.waitFor(() =>
			expect(screen.getByTestId('settings-runmode-outcome').textContent?.trim()).toBe(
				en['settings.runmode.serviceError'].replace('{error}', sentence)
			)
		);
		expect(current()).toBe(en['settings.runmode.stillInstalled']);
	}
	expect(bridge.calls).not.toContain('kernel_start');
});

test('a_held_port_names_its_holder', async () => {
	bridge.install = {
		outcome: 'refused',
		kind: 'portHeld',
		holder: 'a listener that answered nothing',
		error: 'the port 127.0.0.1:8765 is held by a listener that answered nothing'
	};
	const user = await choose('service');
	await user.click(screen.getByRole('button', { name: 'Apply' }));
	const outcome = await screen.findByTestId('settings-runmode-outcome');
	expect(outcome.textContent).toContain('a listener that answered nothing');
	expect(outcome.textContent).toContain('is using the port StewardMem needs');
});

test('a_service_still_starting_is_installed_and_named_as_starting', async () => {
	bridge.install = { outcome: 'starting' };
	const user = await choose('service');
	await user.click(screen.getByRole('button', { name: 'Apply' }));
	const outcome = await screen.findByTestId('settings-runmode-outcome');
	expect(outcome.textContent).toContain('still starting');
	expect(screen.getByTestId('settings-runmode-current').textContent).toContain('Background service');
});

test('the_choices_and_apply_stay_where_they_are', async () => {
	bridge.detect = [report(true), report(false)];
	let told = () => {};
	bridge.detected = new Promise((resolve) => (told = resolve));
	const user = userEvent.setup();
	render(RunModeSection);
	const section = await screen.findByTestId('settings-runmode');
	await user.click(screen.getByText('Change'));
	const apply = screen.getByRole('button', { name: 'Apply' });
	const above = () =>
		[...section.querySelectorAll('*')]
			.filter((part) => !part.contains(apply))
			.filter((part) => part.compareDocumentPosition(apply) & Node.DOCUMENT_POSITION_FOLLOWING)
			.map((part) => `${part.tagName} ${part.getAttribute('data-testid') ?? ''} ${part.textContent}`);
	const opened = above();
	expect(opened.length).toBeGreaterThan(10);

	told();
	const box = await screen.findByTestId('detection-card-kernel');
	expect(above(), 'the box about a running kernel').toEqual(opened);
	for (const value of ['service', 'external', 'app']) {
		await user.click(screen.getByTestId(`settings-runmode-${value}`));
		expect(above(), value).toEqual(opened);
	}
	await user.click(screen.getByTestId('settings-runmode-external'));
	await user.click(apply);
	expect(await screen.findByRole('alert')).toBeTruthy();
	expect(above(), 'a refused address').toEqual(opened);

	let again = () => {};
	bridge.detected = new Promise((resolve) => (again = resolve));
	await user.click(screen.getByTestId('settings-runmode-service'));
	await user.click(apply);
	await screen.findByTestId('settings-runmode-outcome');
	await vi.waitFor(() => expect(bridge.calls.filter((call) => call === 'detect_cards')).toHaveLength(2));
	expect(box.isConnected, 'the box stays until the new report is there').toBe(true);
	again();
	await vi.waitFor(() => expect(screen.queryByTestId('detection-card-kernel')).toBeNull());
});

test('the_address_can_be_typed_only_for_your_own_kernel', async () => {
	const user = await choose('service');
	const address = screen.getByTestId('settings-runmode-url') as HTMLInputElement;
	expect(address.disabled).toBe(true);
	await user.click(screen.getByTestId('settings-runmode-external'));
	expect(address.disabled).toBe(false);
	await user.type(address, 'http://127.0.0.1:9000');
	await user.click(screen.getByRole('button', { name: 'Apply' }));
	expect((await screen.findByTestId('settings-runmode-outcome')).textContent).toContain(
		'http://127.0.0.1:9000'
	);
});

test('the_detection_is_read_again_after_uninstall', async () => {
	bridge.posture = { posture: 'service', url: null, chosen: true };
	bridge.detect = [report(true), report(false)];
	const user = userEvent.setup();
	render(RunModeSection);
	await screen.findByTestId('settings-runmode');
	await user.click(screen.getByText('Change'));
	await screen.findByTestId('detection-card-kernel');
	await user.click(screen.getByRole('button', { name: 'Stop using the background service' }));
	await screen.findByTestId('settings-runmode-outcome');
	await vi.waitFor(() => expect(screen.queryByTestId('detection-card-kernel')).toBeNull());
	expect(bridge.calls.filter((call) => call === 'detect_cards')).toHaveLength(2);
});

test('the_detection_is_read_again_after_install', async () => {
	bridge.detect = [report(false), report(true)];
	const user = await choose('service');
	await vi.waitFor(() => expect(bridge.calls).toContain('detect_cards'));
	expect(screen.queryByTestId('detection-card-kernel')).toBeNull();
	await user.click(screen.getByRole('button', { name: 'Apply' }));
	await screen.findByTestId('settings-runmode-outcome');
	expect(await screen.findByTestId('detection-card-kernel')).toBeTruthy();
	expect(bridge.calls.filter((call) => call === 'detect_cards')).toHaveLength(2);
});

test('the_service_store_takes_the_folders_after_the_install', async () => {
	const user = await choose('service');
	await user.click(screen.getByRole('button', { name: 'Apply' }));
	await screen.findByTestId('settings-runmode-outcome');
	const [read, installed, reconciled] = order('read_folders', 'service_install', 'reconcile_folders');
	expect(read).toBeGreaterThan(-1);
	expect(read).toBeLessThan(installed ?? -1);
	expect(installed).toBeLessThan(reconciled ?? -1);
	expect(bridge.calls.filter((call) => call === 'reconcile_folders')).toHaveLength(1);

	bridge.calls = [];
	bridge.reconcileFails = true;
	await user.click(screen.getByRole('button', { name: 'Apply' }));
	const outcome = await screen.findByTestId('settings-runmode-outcome');
	await vi.waitFor(() => expect(bridge.calls).toContain('reconcile_folders'));
	expect(outcome.textContent).not.toContain('grant_unreachable');

	bridge.calls = [];
	bridge.install = { outcome: 'refused', kind: 'portHeld', holder: 'another kernel' };
	await user.click(screen.getByRole('button', { name: 'Apply' }));
	await vi.waitFor(() => expect(bridge.calls).toContain('service_install'));
	await screen.findByTestId('settings-runmode-outcome');
	expect(bridge.calls).not.toContain('reconcile_folders');

	bridge.install = { outcome: 'refused', kind: 'sidecar_signature_unreadable', error: 'in English' };
	await user.click(screen.getByRole('button', { name: 'Apply' }));
	const refused = () => screen.getByTestId('settings-runmode-outcome').textContent;
	await vi.waitFor(() => expect(refused()).toMatch(/brain-server.*Install StewardMem again\./));
	expect(refused()).not.toContain('in English');

	bridge.calls = [];
	bridge.install = { outcome: 'installed' };
	await user.click(screen.getByTestId('settings-runmode-app'));
	await user.click(screen.getByRole('button', { name: 'Apply' }));
	await vi.waitFor(() => expect(bridge.calls).toContain('service_uninstall'));
	expect(bridge.calls).not.toContain('reconcile_folders');
});

test('a_service_still_starting_takes_the_folders_once_the_kernel_answers', async () => {
	vi.useFakeTimers({ toFake: ['setTimeout', 'Date'] });
	bridge.install = { outcome: 'starting' };
	bridge.status = { state: 'notRunning' };
	const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
	render(RunModeSection);
	await vi.waitFor(() => screen.getByTestId('settings-runmode'));
	await user.click(screen.getByText('Change'));
	await user.click(screen.getByTestId('settings-runmode-service'));
	await user.click(screen.getByRole('button', { name: 'Apply' }));
	await vi.waitFor(() => screen.getByTestId('settings-runmode-outcome'));
	await vi.waitFor(() => expect(bridge.calls).toContain('kernel_status'));
	expect(bridge.calls, 'the folders wait for a kernel that answers').not.toContain('reconcile_folders');
	const waiting = currentCredentialEpoch();
	bridge.status = { state: 'ready' };
	await vi.advanceTimersByTimeAsync(2_000);
	await vi.waitFor(() => expect(bridge.calls).toContain('reconcile_folders'));
	expect(bridge.calls.filter((call) => call === 'reconcile_folders')).toHaveLength(1);
	expect(bridge.epochs['reconcile_folders']).toBe(waiting);
	await vi.waitFor(() => expect(currentCredentialEpoch()).toBe(waiting + 1));
	vi.useRealTimers();
});

test('a_finished_switch_is_noted_once_after_the_folders_followed', async () => {
	const before = currentCredentialEpoch();
	const user = await choose('service');
	await user.click(screen.getByRole('button', { name: 'Apply' }));
	await screen.findByTestId('settings-runmode-outcome');
	expect(bridge.epochs['reconcile_folders']).toBe(before);
	expect(currentCredentialEpoch()).toBe(before + 1);

	bridge.install = { outcome: 'refused', kind: 'portHeld', holder: 'another kernel' };
	await user.click(screen.getByRole('button', { name: 'Apply' }));
	await vi.waitFor(() =>
		expect(screen.getByTestId('settings-runmode-outcome').textContent).toContain('another kernel')
	);
	expect(currentCredentialEpoch(), 'nothing switched').toBe(before + 1);

	await user.click(screen.getByTestId('settings-runmode-app'));
	await user.click(screen.getByRole('button', { name: 'Apply' }));
	await vi.waitFor(() =>
		expect(screen.getByTestId('settings-runmode-kernel').textContent).toContain('running')
	);
	expect(bridge.epochs['kernel_start']).toBe(before + 1);
	expect(currentCredentialEpoch()).toBe(before + 2);
});

const checked = (value: 'app' | 'service') =>
	(screen.getByTestId(`settings-runmode-${value}`) as HTMLInputElement).checked;

test('the_selected_mode_follows_the_posture_after_uninstall_and_install', async () => {
	bridge.posture = { posture: 'service', url: null, chosen: true };
	const user = userEvent.setup();
	render(RunModeSection);
	await screen.findByTestId('settings-runmode');
	await user.click(screen.getByText('Change'));
	expect(checked('service')).toBe(true);

	await user.click(screen.getByRole('button', { name: 'Stop using the background service' }));
	await screen.findByTestId('settings-runmode-outcome');
	await vi.waitFor(() => expect(checked('app')).toBe(true));
	expect(checked('service')).toBe(false);
	await user.click(screen.getByText('Change'));
	await user.click(screen.getByText('Change'));
	expect(checked('app')).toBe(true);

	await user.click(screen.getByTestId('settings-runmode-service'));
	await user.click(screen.getByRole('button', { name: 'Apply' }));
	await vi.waitFor(() =>
		expect(screen.getByTestId('settings-runmode-current').textContent).toContain('Background service')
	);
	expect(checked('service')).toBe(true);
});

/**
 * After "Stop using the background service" no kernel ran until the app was
 * opened again. The section now starts the app's own kernel the way the
 * start check does (consent given, a starting line while it loads), and the
 * kernel's streams open from that start.
 */
test('stopping_the_service_starts_the_apps_own_kernel', async () => {
	bridge.posture = { posture: 'service', url: null, chosen: true };
	bridge.starts = [
		{ state: 'starting', consentGranted: true },
		{ state: 'started', consentGranted: true }
	];
	const user = userEvent.setup();
	render(RunModeSection);
	await screen.findByTestId('settings-runmode');
	await user.click(screen.getByText('Change'));
	await user.click(screen.getByRole('button', { name: 'Stop using the background service' }));
	await vi.waitFor(() =>
		expect(screen.getByTestId('settings-runmode-kernel').textContent).toContain('Starting')
	);
	await vi.waitFor(
		() => expect(screen.getByTestId('settings-runmode-kernel').textContent).toContain('running'),
		{ timeout: 4_000 }
	);
	expect(bridge.calls.indexOf('service_uninstall')).toBeLessThan(bridge.calls.indexOf('kernel_start'));
	expect(bridge.startConsent.every((consent) => consent === true)).toBe(true);
	expect(bridge.calls).toContain('kernel_token');
});

test('a_kernel_that_did_not_start_is_told_in_the_words_of_the_start_check', async () => {
	const refused = (kind: string, more: object = {}) => ({
		state: 'refused',
		kind,
		consentGranted: true,
		...more
	});
	for (const [start, kind, detail] of [
		[refused('foreign'), 'foreign', null],
		[refused('unanswered'), 'unanswered', null],
		[refused('filesystem', { lastError: '/x: denied' }), 'filesystem', '/x: denied'],
		[refused('kernelExited', { lastError: 'exit status: 3' }), 'kernelExited', 'exit status: 3'],
		[refused('sidecar_signature_mismatch'), 'sidecar_signature_mismatch', null],
		[{ state: 'alreadyRunning', proven: false, consentGranted: true }, 'unproven', null],
		[new Error('kernel_start task failed'), 'startFailed', 'kernel_start task failed']
	] as const) {
		bridge.posture = { posture: 'service', url: null, chosen: true };
		bridge.starts = [start];
		const shown = render(RunModeSection);
		const stop = await screen.findByRole('button', { name: 'Stop using the background service' });
		await userEvent.setup().click(stop);
		const line = () => screen.getByTestId('settings-runmode-kernel').textContent;
		const sentence = kernelRefusal(kind);
		expect(sentence).toMatch(/^[A-Z].* .*\.$/);
		await vi.waitFor(() => expect(line()).toBe(`The app's own kernel did not start: ${sentence}`));
		const last = screen.queryByTestId('settings-runmode-kernel-detail');
		expect(last?.textContent ?? null, kind).toBe(
			detail === null ? null : `${en['gate.refused.lastError']}: ${detail}`
		);
		shown.unmount();
	}
});
