import { expect, test, vi } from 'vitest';

const order = vi.hoisted((): string[] => []);

vi.mock('@tauri-apps/api/core', () => ({
	invoke: vi.fn(async (command: string, { language }: { language: string }) => {
		order.push(`${command} ${language}`);
	})
}));

vi.mock('$paraglide/runtime.js', async (original) => ({
	...(await original<typeof import('$paraglide/runtime.js')>()),
	setLocale: (locale: string, options?: { reload?: boolean }) => {
		const act = options?.reload === false ? 'set' : 'reload';
		order.push(`${act} ${locale}, kept ${sessionStorage.getItem('shell.locale')}`);
	}
}));

Object.assign(window, { __TAURI_INTERNALS__: {} });
vi.spyOn(navigator, 'language', 'get').mockReturnValue('nl-NL');
const { chooseLocale } = await import('../src/lib/shell/locale.svelte');

test('the start sets the language without a reload and names it in the document', async () => {
	await vi.waitFor(() => expect(order).toEqual(['set nl, kept null', 'resident_language nl']));
	expect(document.documentElement.lang).toBe('nl');
});

test('a choice is kept and told before its one reload', async () => {
	await vi.waitFor(() => expect(order).toHaveLength(2));
	order.length = 0;
	await chooseLocale('de');
	expect(order).toEqual(['resident_language de', 'reload de, kept de']);
});
