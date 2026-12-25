import { platformCapabilities } from '#lib/api/capabilities.js';
import { native } from '#lib/shell/native.js';

export const MENU_BAR_KEY = 'stewardmem.menubar';
export const TOLD_KEY = 'stewardmem.menubar.told';

function stored(key: string): string | null {
	try {
		return window.localStorage.getItem(key);
	} catch {
		return null;
	}
}

function store(key: string, value: boolean): void {
	try {
		window.localStorage.setItem(key, String(value));
	} catch {
		return;
	}
}

class MenuBar {
	enabled = $state(true);
	#told = false;
	#open = $state(false);

	get open(): boolean {
		return this.#open;
	}

	set open(open: boolean) {
		const closing = this.#open && !open;
		this.#open = open;
		if (closing) void native('resident_hide');
	}

	async start(): Promise<() => void> {
		const choice = stored(MENU_BAR_KEY);
		this.#told = stored(TOLD_KEY) === 'true';
		this.enabled = choice === null ? (await platformCapabilities()).resident_default : choice === 'true';
		await this.#sync();
		if (typeof window === 'undefined' || !('__TAURI_INTERNALS__' in window)) return () => {};
		const { listen } = await import('@tauri-apps/api/event');
		return listen('resident://tell', () => {
			this.#told = true;
			store(TOLD_KEY, true);
			this.#open = true;
		});
	}

	setEnabled(enabled: boolean): void {
		this.enabled = enabled;
		store(MENU_BAR_KEY, enabled);
		void this.#sync();
	}

	#sync(): Promise<unknown> {
		return native('resident_sync', { enabled: this.enabled, told: this.#told });
	}
}

export const menuBar = new MenuBar();
