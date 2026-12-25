import type { Page } from '@playwright/test';

export async function answering(page: Page, answers: Record<string, unknown> = {}): Promise<void> {
	await page.addInitScript(
		(given: Record<string, unknown>) => {
			const invoke = async (command: string) => {
				if (command in given) return given[command];
				throw new Error('unknown_command');
			};
			Object.assign(window, { __TAURI_INTERNALS__: { invoke, transformCallback: () => 0 } });
		},
		{ kernel_status: { state: 'ready', consentGranted: true, proven: true }, ...answers }
	);
}
