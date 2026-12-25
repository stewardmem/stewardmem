import { beforeEach, expect, test, vi } from 'vitest';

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
		order.push(`${act} ${locale}, kept [${Object.values(localStorage).join()}]`);
	}
}));

Object.assign(window, { __TAURI_INTERNALS__: {} });
vi.spyOn(navigator, 'language', 'get').mockReturnValue('nl-NL');

async function open() {
	sessionStorage.clear();
	vi.resetModules();
	order.length = 0;
	const opened = await import('../src/lib/shell/locale.svelte');
	await vi.waitFor(() => expect(order).toHaveLength(2));
	return opened;
}

beforeEach(() => localStorage.clear());

test('the start sets the language of the Mac without a reload and keeps nothing', async () => {
	await open();
	expect(order).toEqual(['set nl, kept []', 'resident_language nl']);
	expect(document.documentElement.lang).toBe('nl');
});

test('a choice is kept and told before its one reload', async () => {
	const { chooseLocale } = await open();
	order.length = 0;
	await chooseLocale('de');
	expect(order).toEqual(['resident_language de', 'reload de, kept [de]']);
});

test('a choice is still there when the app is opened again', async () => {
	await (await open()).chooseLocale('de');
	const { currentLocaleCode } = await open();
	expect(order).toEqual(['set de, kept [de]', 'resident_language de']);
	expect(currentLocaleCode()).toBe('de');
	expect(document.documentElement.lang).toBe('de');
});

test('a kept word that is not one of the five languages is ignored', async () => {
	await (await open()).chooseLocale('de');
	for (const key of Object.keys(localStorage)) localStorage.setItem(key, 'it');
	expect((await open()).currentLocaleCode()).toBe('nl');
	expect(order).toEqual(['set nl, kept [it]', 'resident_language nl']);
});

test('a choice still works where nothing can be kept', async () => {
	const refuse = () => {
		throw new Error('refused');
	};
	const reads = vi.spyOn(Storage.prototype, 'getItem').mockImplementation(refuse);
	const writes = vi.spyOn(Storage.prototype, 'setItem').mockImplementation(refuse);
	const { chooseLocale } = await open();
	expect(order).toEqual(['set nl, kept []', 'resident_language nl']);
	order.length = 0;
	await chooseLocale('de');
	expect(order).toEqual(['resident_language de', 'reload de, kept []']);
	reads.mockRestore();
	writes.mockRestore();
});
