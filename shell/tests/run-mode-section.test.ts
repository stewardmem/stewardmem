import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { render, screen } from '@testing-library/svelte';
import userEvent from '@testing-library/user-event';

const bridge = vi.hoisted(() => ({
	posture: { posture: 'app', url: null, chosen: true } as unknown,
	readFails: false,
	reconcileFails: false,
	install: 'installed',
	calls: [] as string[]
}));

vi.mock('@tauri-apps/api/core', () => ({
	invoke: vi.fn(async (command: string) => {
		bridge.calls.push(command);
		if (command === 'build_channel') return 'direct';
		if (command === 'service_posture') return bridge.posture;
		if (command === 'store_service_posture') return bridge.posture;
		if (command === 'read_folders') {
			if (bridge.readFails) throw new Error('grant_unreachable');
			return [];
		}
		if (command === 'service_install') return { outcome: bridge.install, holder: 'another kernel' };
		if (command === 'reconcile_folders') {
			if (bridge.reconcileFails) throw new Error('grant_unreachable');
			return { recorded: [], revoked: [], refused: [] };
		}
		if (command === 'service_uninstall') {
			return { outcome: 'uninstalled', removed: [], offered: [], residue: [] };
		}
		if (command === 'detect_cards') throw new Error('no cards here');
		throw new Error(`unexpected command ${command}`);
	})
}));

import RunModeSection from '../src/lib/components/settings/run-mode-section.svelte';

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
	bridge.reconcileFails = false;
	bridge.install = 'installed';
	bridge.calls = [];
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
	bridge.install = 'portHeld';
	await user.click(screen.getByRole('button', { name: 'Apply' }));
	await vi.waitFor(() => expect(bridge.calls).toContain('service_install'));
	await screen.findByTestId('settings-runmode-outcome');
	expect(bridge.calls).not.toContain('reconcile_folders');

	bridge.calls = [];
	bridge.install = 'installed';
	await user.click(screen.getByTestId('settings-runmode-app'));
	await user.click(screen.getByRole('button', { name: 'Apply' }));
	await vi.waitFor(() => expect(bridge.calls).toContain('service_uninstall'));
	expect(bridge.calls).not.toContain('reconcile_folders');
});
