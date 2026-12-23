import { expect, test } from '@playwright/test';

const kernelUrl = `http://127.0.0.1:${process.env['E2E_KERNEL_PORT'] ?? 8799}`;
const JOB = '3f2c8a91-5b7e-4d0a-9c16-2e8f4b7a0d53';

test('the five link shapes land on their pages', async ({ page }) => {
	const errors: string[] = [];
	page.on('pageerror', (error) => errors.push(error.message));

	await page.goto('/app/recall?q=R32%20decision%20explorer');
	await expect(page.getByTestId('recall-input')).toHaveValue('R32 decision explorer');
	await expect(page.getByTestId('recall-hit').first()).toBeVisible({ timeout: 15_000 });

	await page.goto('/app/settings?section=update');
	await expect(page.getByTestId('settings-about')).toBeVisible();
	await expect(page.getByTestId('settings-section-update')).toBeAttached();

	await page.goto('/app/?capture=Call%20Dana');
	await expect(page.getByTestId('chat-composer')).toHaveValue('Call Dana');
	await expect(page).toHaveURL(/\/app\/?$/);

	await page.goto(`/app/?job=${JOB}`);
	await expect(page.getByTestId('chat-composer')).toBeVisible();

	const manifest = (await (await fetch(`${kernelUrl}/ump/manifest?limit=50`)).json()) as {
		ids: { id: number }[];
	};
	expect(manifest.ids.length, 'the bootstrap seeded at least one memory').toBeGreaterThan(0);
	const ids = manifest.ids.map((entry) => entry.id);
	const seeded = await Promise.all(
		ids.map(async (id) => ({ id, body: await (await fetch(`${kernelUrl}/ump/file/${id}`)).text() }))
	);
	const seed = seeded.find((file) => file.body.includes('R32 e2e seed'));
	expect(seed, 'the seeded memory is in the manifest').toBeDefined();
	await page.goto(`/app/record/${seed?.id}`);
	await expect(page.getByTestId('record-view')).toContainText('R32 e2e seed');

	await page.goto('/app/record/999999999');
	await expect(page.getByTestId('record-not-found')).toBeVisible();

	expect(errors).toEqual([]);
});

test('a_capture_canary_stays_text', async ({ page }) => {
	const canary = ['<img src=x onerror=alert(1)>', '', '```html', '<script>alert(2)</script>', '```'].join('\n');
	const fired: string[] = [];
	page.on('dialog', (dialog) => {
		fired.push(dialog.message());
		void dialog.dismiss();
	});
	page.on('pageerror', (error) => fired.push(error.message));

	await page.goto(`/app/?${new URLSearchParams({ capture: canary }).toString()}`);
	await expect(page.getByTestId('chat-composer')).toHaveValue(canary);
	await expect(page).toHaveURL(/\/app\/?$/);
	await page.waitForLoadState('networkidle');

	expect(fired).toEqual([]);
	await expect(page.locator('img[src="x"]')).toHaveCount(0);
	await expect(page.getByTestId('chat-code-block')).toHaveCount(0);
});
