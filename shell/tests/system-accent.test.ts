import { afterEach, expect, test, vi } from 'vitest';

let answer: unknown = null;
vi.mock('@tauri-apps/api/core', () => ({
	invoke: vi.fn(async (command: string) => {
		if (command === 'system_accent' && answer) return answer;
		throw new Error(`refused: ${command}`);
	})
}));

import { applySystemAccent, inkFor } from '../src/lib/system-accent';

const token = (name: string): string => document.documentElement.style.getPropertyValue(name);

afterEach(() => {
	answer = null;
	document.documentElement.removeAttribute('style');
	delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
});

test('the_users_accent_reaches_the_stylesheet', async () => {
	(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
	answer = { accent: [255, 199, 38], selection: [225, 172, 21] };
	await applySystemAccent();
	expect(token('--system-accent')).toBe('rgb(255 199 38)');
	expect(token('--system-selection')).toBe('rgb(225 172 21)');
	expect(token('--system-selection-ink')).toBe('#000000');
});

test('without_an_answer_the_stylesheet_keeps_its_fallback', async () => {
	await applySystemAccent(); // a browser
	(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
	await applySystemAccent(); // an older core refuses the command
	expect(token('--system-accent')).toBe('');
});

test('ink_on_the_fill_is_the_readable_one', () => {
	expect(inkFor([0, 100, 225])).toBe('#ffffff');
	expect(inkFor([196, 38, 43])).toBe('#ffffff');
	expect(inkFor([225, 172, 21])).toBe('#000000');
});
