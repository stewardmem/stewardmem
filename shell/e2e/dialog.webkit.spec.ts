import { expect, test, type Locator } from '@playwright/test';

test('the_cross_of_a_dialog_is_small_in_its_corner_and_closes_it', async ({ page }) => {
	await page.addInitScript(() => {
		const invoke = async (command: string) => {
			if (command === 'kernel_status') return { state: 'ready', consentGranted: true, proven: true };
			if (command === 'search_model_status') {
				return { asks: true, owned: true, bytes: 130_703_808, host: 'huggingface.co' };
			}
			throw new Error('unknown_command');
		};
		Object.assign(window, { __TAURI_INTERNALS__: { invoke, transformCallback: () => 0 } });
	});
	await page.goto('/app/settings');
	const dialog = page.getByRole('dialog', { name: 'Download the search model?' });
	const cross = dialog.locator('[data-slot="dialog-close"]');
	await expect(cross).toBeVisible({ timeout: 15_000 });
	await expect(cross).toHaveAttribute('data-variant', 'ghost');

	const place = async (part: Locator) => (await part.boundingBox())!;
	const box = await place(dialog);
	const corner = await place(cross);
	const title = await place(dialog.getByRole('heading'));
	const text = await place(dialog.locator('p'));
	const answers = await place(dialog.getByTestId('search-model-later'));
	expect(corner.width).toBe(corner.height);
	expect(corner.y - box.y).toBeCloseTo(16);
	expect(box.x + box.width - corner.x - corner.width).toBeCloseTo(16);
	const under = text.y - title.y - title.height;
	expect(under).toBeGreaterThan(0);
	expect(under).toBeLessThan(answers.y - text.y - text.height);

	await cross.click();
	await expect(dialog).toHaveCount(0);
});
