import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { render, screen } from '@testing-library/svelte';
import userEvent from '@testing-library/user-event';

/**
 * W-2/W-4 — "How StewardMem runs", pinned at the IPC seam: the section is
 * direct-channel ONLY (the mas channel renders NOTHING — the runtime half
 * of the config boundary), every transition ends in a NAMED outcome, the
 * uninstall names what it removed and OFFERS the data with its exact path
 * (never a silent deletion), and the offered removal is its own named act.
 */

const bridge = vi.hoisted(() => ({
	channel: 'direct' as string,
	posture: { posture: 'app', url: null, chosen: true } as unknown,
	install: null as unknown,
	uninstall: null as unknown,
	detect: null as unknown,
	removed: false as boolean,
	calls: [] as Array<{ command: string; args?: unknown }>
}));

/** The report the Change panel loads — the same DTO the gate's screen
 * shows (one implementation, two surfaces). */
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
		if (command === 'build_channel') return bridge.channel;
		if (command === 'service_posture') return bridge.posture;
		if (command === 'store_service_posture') return bridge.posture;
		if (command === 'service_install') {
			return bridge.install ?? { outcome: 'installed' };
		}
		if (command === 'service_uninstall') {
			return (
				bridge.uninstall ?? {
					outcome: 'uninstalled',
					removed: ['the launchd agent (com.stewardmem.shell.service)'],
					offered: [],
					residue: []
				}
			);
		}
		if (command === 'detect_cards') {
			if (bridge.detect === null) throw new Error('unexpected command detect_cards');
			return bridge.detect;
		}
		if (command === 'service_remove_data') {
			bridge.removed = true;
			return null;
		}
		throw new Error(`unexpected command ${command}`);
	})
}));

import RunModeSection from '../src/lib/components/settings/run-mode-section.svelte';

function setTauri(): void {
	(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
}

function clearTauri(): void {
	delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
}

beforeEach(() => {
	setTauri();
	bridge.channel = 'direct';
	bridge.posture = { posture: 'app', url: null, chosen: true };
	bridge.install = null;
	bridge.uninstall = null;
	bridge.removed = false;
	bridge.calls = [];
	bridge.detect = emptyReport();
	vi.clearAllMocks();
});

afterEach(() => {
	clearTauri();
	vi.clearAllMocks();
});

test('the_mas_channel_renders_nothing', async () => {
	bridge.channel = 'mas';
	render(RunModeSection);
	expect(screen.queryByTestId('settings-runmode')).toBeNull();
	expect(bridge.calls.filter((call) => call.command === 'service_posture')).toHaveLength(0);
});

test('the_current_posture_renders_and_change_discloses_three_choices', async () => {
	const user = userEvent.setup();
	render(RunModeSection);

	const section = await screen.findByTestId('settings-runmode');
	expect(section.textContent).toContain('Inside the app');
	await user.click(screen.getByText('Change'));

	expect((screen.getByTestId('settings-runmode-app') as HTMLInputElement).checked).toBe(true);
	expect(screen.getByTestId('settings-runmode-service')).toBeTruthy();
	expect(screen.getByTestId('settings-runmode-external')).toBeTruthy();
});

test('applying_the_service_with_a_held_port_names_the_holder', async () => {
	const user = userEvent.setup();
	bridge.install = {
		outcome: 'portHeld',
		kind: 'portHeld',
		holder: 'a kernel that answers as a Brain kernel, not started by this app'
	};
	render(RunModeSection);

	await screen.findByTestId('settings-runmode');
	await user.click(screen.getByText('Change'));
	await user.click(screen.getByTestId('settings-runmode-service'));
	await user.click(screen.getByRole('button', { name: 'Apply' }));

	const outcome = await screen.findByTestId('settings-runmode-outcome');
	expect(outcome.textContent).toContain('not started by this app');
});

test('uninstall_names_what_it_removed_and_offers_the_data_never_silent', async () => {
	const user = userEvent.setup();
	bridge.posture = { posture: 'service', url: null, chosen: true };
	bridge.uninstall = {
		outcome: 'uninstalled',
		removed: ['the launchd agent (com.stewardmem.shell.service)', '/Users/test/Library/LaunchAgents/com.stewardmem.shell.service.plist'],
		offered: ['/Users/test/Library/Application Support/com.stewardmem.shell/service'],
		residue: ['/Users/test/Library/Application Support/com.stewardmem.shell/service']
	};
	render(RunModeSection);

	await screen.findByTestId('settings-runmode');
	await user.click(screen.getByRole('button', { name: 'Stop using the background service' }));

	const outcome = await screen.findByTestId('settings-runmode-outcome');
	expect(outcome.textContent).toContain('com.stewardmem.shell.service');
	const offered = await screen.findByTestId('settings-runmode-offered');
	expect(offered.textContent).toContain(
		'/Users/test/Library/Application Support/com.stewardmem.shell/service'
	);
	// The data still stands until its OWN named act.
	expect(bridge.removed).toBe(false);

	await user.click(screen.getByRole('button', { name: 'Delete it' }));
	expect(await screen.findByTestId('settings-runmode-outcome')).toBeTruthy();
	expect(bridge.removed).toBe(true);
	expect(screen.queryByTestId('settings-runmode-offered')).toBeNull();
});

test('a_ghost_uninstall_is_named_not_installed_without_an_error', async () => {
	const user = userEvent.setup();
	bridge.posture = { posture: 'service', url: null, chosen: true };
	bridge.uninstall = { outcome: 'notInstalled', removed: [], offered: [], residue: [] };
	render(RunModeSection);

	await screen.findByTestId('settings-runmode');
	await user.click(screen.getByRole('button', { name: 'Stop using the background service' }));

	const outcome = await screen.findByTestId('settings-runmode-outcome');
	expect(outcome.textContent).toContain('Nothing was installed.');
});

async function applyInsideTheApp(): Promise<void> {
	const user = userEvent.setup();
	render(RunModeSection);
	await screen.findByTestId('settings-runmode');
	await user.click(screen.getByText('Change'));
	await user.click(screen.getByTestId('settings-runmode-app'));
	await user.click(screen.getByRole('button', { name: 'Apply' }));
	await screen.findByTestId('settings-runmode-outcome');
}

test('applying_inside_the_app_while_the_service_runs_removes_it_as_the_stop_button_does', async () => {
	bridge.posture = { posture: 'service', url: null, chosen: true };
	bridge.uninstall = {
		outcome: 'uninstalled',
		removed: [
			'the launchd agent (com.stewardmem.shell.service)',
			'/Users/test/Library/LaunchAgents/com.stewardmem.shell.service.plist'
		],
		offered: ['/Users/test/Library/Application Support/com.stewardmem.shell/service'],
		residue: ['/Users/test/Library/Application Support/com.stewardmem.shell/service']
	};
	await applyInsideTheApp();

	const commands = bridge.calls.map((call) => call.command);
	expect(commands).toContain('service_uninstall');
	const stored = bridge.calls.findIndex(
		(call) =>
			call.command === 'store_service_posture' &&
			(call.args as { posture: string }).posture === 'app'
	);
	expect(stored).toBeGreaterThanOrEqual(0);
	expect(stored).toBeLessThan(commands.indexOf('service_uninstall'));

	expect(screen.getByTestId('settings-runmode-outcome').textContent).toContain(
		'com.stewardmem.shell.service.plist'
	);
	expect(screen.getByTestId('settings-runmode-offered').textContent).toContain(
		'/Users/test/Library/Application Support/com.stewardmem.shell/service'
	);
	expect(screen.getByTestId('settings-runmode-current').textContent).toContain('Inside the app');
	expect(screen.queryByRole('button', { name: 'Stop using the background service' })).toBeNull();
	expect(bridge.removed).toBe(false);
});

test('a_removed_agent_is_named_once_not_twice', async () => {
	const plist = '/Users/test/Library/LaunchAgents/com.stewardmem.shell.service.plist';
	bridge.posture = { posture: 'service', url: null, chosen: true };
	bridge.uninstall = {
		outcome: 'uninstalled',
		removed: [plist],
		offered: ['/Users/test/Library/Application Support/com.stewardmem.shell/service'],
		residue: []
	};
	await applyInsideTheApp();

	const shown = screen.getByTestId('settings-runmode').textContent ?? '';
	expect(shown.split(plist)).toHaveLength(2);
	expect(screen.getByTestId('settings-runmode-outcome').textContent).toContain(plist);
});

test('applying_inside_the_app_never_says_nothing_is_installed_when_the_removal_was_refused', async () => {
	bridge.posture = { posture: 'service', url: null, chosen: true };
	bridge.uninstall = {
		outcome: 'refused',
		removed: [],
		offered: [],
		residue: ['/Users/test/Library/LaunchAgents/com.stewardmem.shell.service.plist'],
		kind: 'launchctl',
		error: 'launchctl bootout failed: no such process'
	};
	await applyInsideTheApp();

	const outcome = screen.getByTestId('settings-runmode-outcome').textContent?.trim();
	expect(outcome).toBe('Refused: macOS refused the change to the background service.');
	const current = screen.getByTestId('settings-runmode-current').textContent ?? '';
	expect(current).not.toContain('nothing is installed');
	expect(current).toContain('Background service');
	expect(screen.getByRole('button', { name: 'Stop using the background service' })).toBeTruthy();
});

test('applying_inside_the_app_removes_a_service_the_stored_choice_no_longer_names', async () => {
	bridge.posture = { posture: 'app', url: null, chosen: true };
	bridge.uninstall = {
		outcome: 'uninstalled',
		removed: ['the launchd agent (com.stewardmem.shell.service)'],
		offered: [],
		residue: []
	};
	await applyInsideTheApp();

	expect(bridge.calls.map((call) => call.command)).toContain('service_uninstall');
	expect(screen.getByTestId('settings-runmode-outcome').textContent).toContain(
		'com.stewardmem.shell.service'
	);
});

test('applying_inside_the_app_with_nothing_installed_says_so', async () => {
	bridge.posture = { posture: 'external', url: 'http://127.0.0.1:8765', chosen: true };
	bridge.uninstall = { outcome: 'notInstalled', removed: [], offered: [], residue: [] };
	await applyInsideTheApp();

	expect(screen.getByTestId('settings-runmode-outcome').textContent).toContain(
		'Nothing was installed.'
	);
	expect(screen.getByTestId('settings-runmode-current').textContent).toContain(
		'Inside the app: nothing is installed.'
	);
});

/**
 * W-T2 — Change unrolls the SAME report the gate's ONE screen shows: the
 * cards render beside the choice, loaded when the panel opens (never on
 * mount — the posture read stays the only mount-time probe).
 */
test('change_unrolls_the_detection_report_beside_the_choice', async () => {
	const user = userEvent.setup();
	render(RunModeSection);

	await screen.findByTestId('settings-runmode');
	await user.click(screen.getByText('Change'));

	const cards = await screen.findByTestId('detection-cards');
	expect(cards).toBeTruthy();
	const loads = bridge.calls.filter((call) => call.command === 'detect_cards');
	expect(loads).toHaveLength(1);
});
