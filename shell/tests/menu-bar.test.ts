import { beforeEach, expect, test, vi } from 'vitest';

let residentDefault = false;
let fire: (() => void) | null = null;
const invoked: { command: string; args: Record<string, unknown> | undefined }[] = [];

vi.mock('@tauri-apps/api/core', () => ({
	invoke: vi.fn(async (command: string, args?: Record<string, unknown>) => {
		invoked.push({ command, args });
		if (command === 'platform_capabilities') {
			return {
				os_version: '27.3',
				build_channel: 'mas',
				live_activities: true,
				siri: true,
				resident_default: residentDefault
			};
		}
		return null;
	})
}));
vi.mock('@tauri-apps/api/event', () => ({
	listen: vi.fn(async (name: string, handler: () => void) => {
		if (name === 'resident://tell') fire = handler;
		return () => {
			if (fire === handler) fire = null;
		};
	})
}));
vi.stubGlobal('__TAURI_INTERNALS__', {});

const KEY = 'stewardmem.menubar';
const TOLD = 'stewardmem.menubar.told';

async function started() {
	vi.resetModules();
	const module = await import('../src/lib/shell/menu-bar.svelte.js');
	const stop = await module.menuBar.start();
	return { ...module, stop };
}

const calls = (command: string) => invoked.filter((call) => call.command === command);

beforeEach(() => {
	window.localStorage.clear();
	invoked.length = 0;
	fire = null;
	residentDefault = false;
});

test('the store keys are the ones this file reads', async () => {
	const { MENU_BAR_KEY, TOLD_KEY } = await started();
	expect(MENU_BAR_KEY).toBe(KEY);
	expect(TOLD_KEY).toBe(TOLD);
});

test('with nothing stored the setting is the core default, and the core is told', async () => {
	const { menuBar } = await started();
	expect(menuBar.enabled).toBe(false);
	expect(calls('resident_sync').at(-1)?.args).toEqual({ enabled: false, told: false });
	residentDefault = true;
	const again = await started();
	expect(again.menuBar.enabled).toBe(true);
	expect(calls('resident_sync').at(-1)?.args).toEqual({ enabled: true, told: false });
});

test('a stored choice wins over the default', async () => {
	window.localStorage.setItem(KEY, 'true');
	const { menuBar } = await started();
	expect(menuBar.enabled).toBe(true);
	expect(calls('resident_sync').at(-1)?.args).toEqual({ enabled: true, told: false });
});

test('a change is stored and told to the core', async () => {
	residentDefault = true;
	const { menuBar } = await started();
	menuBar.setEnabled(false);
	expect(window.localStorage.getItem(KEY)).toBe('false');
	await vi.waitFor(() => expect(calls('resident_sync').at(-1)?.args).toEqual({ enabled: false, told: false }));
});

test('the first close shows the sentence once, and closing it hides the window', async () => {
	residentDefault = true;
	const { menuBar, stop } = await started();
	await vi.waitFor(() => expect(fire).not.toBeNull());
	expect(menuBar.open).toBe(false);
	fire?.();
	expect(menuBar.open).toBe(true);
	expect(window.localStorage.getItem(TOLD)).toBe('true');
	expect(calls('resident_hide')).toHaveLength(0);
	menuBar.open = false;
	await vi.waitFor(() => expect(calls('resident_hide')).toHaveLength(1));
	stop();
	const again = await started();
	expect(calls('resident_sync').at(-1)?.args).toEqual({ enabled: true, told: true });
	again.stop();
});
