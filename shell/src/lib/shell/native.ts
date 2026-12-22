/** Call a command of the app's own core. `null` where there is no core to ask
 * (a browser) or it is older than the command: callers fall back on it. */
export async function native<T>(command: string, args?: Record<string, unknown>): Promise<T | null> {
	if (typeof window === 'undefined' || !('__TAURI_INTERNALS__' in window)) return null;
	try {
		return await ask<T>(command, args);
	} catch {
		return null;
	}
}

export async function ask<T>(command: string, args?: Record<string, unknown>): Promise<T> {
	const { invoke } = await import('@tauri-apps/api/core');
	return await invoke<T>(command, args);
}
