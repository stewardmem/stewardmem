import { expect, test } from '@playwright/test';
import { answering } from './core.js';

test('every_way_back_is_the_same_arrow_in_the_same_place', async ({ page }) => {
	await answering(page);
	const places: Record<string, unknown> = {};
	for (const [path, name, target] of [
		['settings', 'Back', /\/app\/?$/],
		['record/42', 'Back', /\/app\/review$/],
		['recall/42/trace', 'Back', /\/app\/review$/],
		['decisions/42', 'Back to decisions', /\/app\/decisions$/]
	] as const) {
		await page.goto('/app/review');
		await page.goto(`/app/${path}`);
		const back = page.getByRole('main').getByRole('button', { name, exact: true });
		await expect(back).toBeVisible({ timeout: 15_000 });
		await expect(back).toHaveText('');
		await expect(back.locator('svg')).toBeVisible();
		places[path] = await back.boundingBox();
		await back.click();
		await expect(page).toHaveURL(target);
	}
	const { settings, ...others } = places;
	expect(others).toEqual({ 'record/42': settings, 'recall/42/trace': settings, 'decisions/42': settings });
});
