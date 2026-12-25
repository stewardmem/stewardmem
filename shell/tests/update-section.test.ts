import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import { render, screen, cleanup } from '@testing-library/svelte';

// The software update section, direct edition (2026-12-25).
//
// Measured that day: the About pane showed "The update endpoint could not be
// reached." while the published manifest was there and parsed. The core's
// cause never reached the page, and every failure read the same. These pins
// hold what the page now says for each answer the core gives, and that the
// pane no longer states the same two versions twice.

const state = vi.hoisted(() => ({
	outcome: null as Record<string, unknown> | null,
	runningKernel: '1.29.56' as string | null
}));

vi.mock('@tauri-apps/api/core', () => ({
	invoke: vi.fn(async (command: string) => {
		if (command === 'build_channel') return 'direct';
		if (command === 'update_check') return state.outcome;
		return null;
	})
}));

vi.mock('#lib/api/kernel-facts.js', () => ({
	fetchKernelFacts: vi.fn(async () => ({
		kind: 'ok',
		facts: { version: state.runningKernel, count: null }
	}))
}));

import UpdateSection from '../src/lib/components/settings/update-section.svelte';

const base = { currentVersion: '1.0.0', currentKernel: '1.29.56' };

beforeEach(() => {
	state.outcome = { ...base, state: 'current' };
	state.runningKernel = '1.29.56';
	(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
});

afterEach(() => {
	cleanup();
	delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
	vi.clearAllMocks();
});

describe('the software update section', () => {
	test('an_unreachable_check_names_its_cause', async () => {
		state.outcome = {
			...base,
			state: 'unreachable',
			lastError: 'dns error: failed to lookup address information'
		};
		render(UpdateSection);
		const alert = await screen.findByRole('alert');
		expect(alert.textContent).toContain('The update server could not be reached');
		expect(alert.textContent, 'the core named the cause; the page must show it').toContain(
			'dns error: failed to lookup address information'
		);
	});

	test('an_unpublished_answer_is_not_a_network_fault', async () => {
		state.outcome = { ...base, state: 'unpublished', lastError: null };
		render(UpdateSection);
		const status = await screen.findByRole('status');
		expect(status.textContent).toContain('No update information is published yet.');
		expect(screen.queryByText(/could not be reached/)).toBeNull();
		expect(screen.queryByRole('alert')).toBeNull();
	});

	test('a_manifest_without_this_macs_build_is_a_named_refusal', async () => {
		state.outcome = {
			...base,
			state: 'refused',
			kind: 'no_build_for_this_mac',
			lastError: 'the published update has no build for this Mac (looked for darwin-x86_64)'
		};
		render(UpdateSection);
		const alert = await screen.findByRole('alert');
		expect(alert.textContent).toContain('no build for this Mac');
	});

	test('the_versions_are_not_repeated_when_the_bundled_kernel_is_the_running_one', async () => {
		render(UpdateSection);
		await screen.findByRole('status');
		expect(screen.queryByText(/Running version/)).toBeNull();
		expect(screen.queryByTestId('settings-update-bundled')).toBeNull();
	});

	test('the_bundled_kernel_is_named_when_a_different_kernel_answers', async () => {
		state.runningKernel = '1.29.40';
		render(UpdateSection);
		const line = await screen.findByTestId('settings-update-bundled');
		expect(line.textContent).toContain('1.29.56');
	});
});
