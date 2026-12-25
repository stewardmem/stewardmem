import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { afterEach, expect, test, vi } from 'vitest';
import { cleanup, render, screen } from '@testing-library/svelte';
import { shellRoot } from './fixtures';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async () => null) }));
vi.mock('#lib/api/kernel-facts.js', () => ({
	fetchKernelFacts: vi.fn(async () => ({ kind: 'ok', facts: { version: null, count: null } })),
	fetchModelState: vi.fn(async () => ({ model: null, state: 'unknown', error: null })),
	fetchRerankState: vi.fn(async () => ({ state: 'not-reported' }))
}));
vi.mock('#lib/api/audit.js', () => ({
	verifyAuditChain: vi.fn(async () => ({ kind: 'refused', status: 403, fault: 'unknown' }))
}));
vi.mock('$app/navigation', () => ({ goto: vi.fn() }));
vi.mock('$app/paths', () => ({ resolve: (p: string) => p }));
vi.mock('$app/state', () => ({ page: { url: new URL('http://localhost/'), params: {} } }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}) }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: vi.fn(async () => '0.0.0-back-pin') }));

import { goto } from '$app/navigation';
import { m } from '$paraglide/messages.js';
import SettingsPageHost from './SettingsPageHost.svelte';

const PAGE = join(shellRoot, 'src', 'routes', 'settings', '+page.svelte');

afterEach(() => {
	cleanup();
	vi.clearAllMocks();
});

const textNodes = (root: Node): string[] => {
	const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
	const out: string[] = [];
	for (let node = walker.nextNode(); node !== null; node = walker.nextNode()) {
		const text = node.textContent?.trim() ?? '';
		if (text !== '') out.push(text);
	}
	return out;
};

test('the_settings_back_button_is_icon_only_and_named_from_the_catalog', async () => {
	render(SettingsPageHost);
	const back = screen.getByTestId('settings-back');
	expect(textNodes(back), 'the back button shows no visible text').toEqual([]);
	expect(back.querySelector('svg'), 'the back button keeps its arrow').not.toBeNull();
	expect(back.getAttribute('aria-label')).toBe(m['common.back']());
	expect(m['common.back']()).toBe('Back');
	expect(screen.getByRole('button', { name: 'Back' })).toBe(back);
	back.click();
	expect(vi.mocked(goto)).toHaveBeenCalledWith('/');
});

test('the_settings_page_carries_no_hard_coded_back_label', () => {
	const source = readFileSync(PAGE, 'utf8');
	expect(source).not.toContain('aria-label="Back"');
	expect(source).not.toMatch(/>\s*Back\s*</);
	expect(source).toContain("<BackButton label={m['common.back']()}");
});
