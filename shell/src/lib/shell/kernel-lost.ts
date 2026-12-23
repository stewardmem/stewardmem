export async function onKernelLost(lost: (exit: string) => void): Promise<() => void> {
	if (typeof window === 'undefined' || !('__TAURI_INTERNALS__' in window)) return () => {};
	try {
		const { listen } = await import('@tauri-apps/api/event');
		return await listen<string>('kernel://lost', ({ payload }) => lost(payload));
	} catch {
		return () => {};
	}
}
