import { expect, test, type Page } from '@playwright/test';
import { answering } from './core.js';

test.use({ locale: 'nl-NL' });

async function settingsWithoutCookies(page: Page) {
	await page.addInitScript(() => {
		Object.defineProperty(Document.prototype, 'cookie', { get: () => '', set: () => {} });
		const invoke = async (command: string, args?: { language: string }) => {
			if (command === 'kernel_status') return { state: 'ready', consentGranted: true, proven: true };
			if (command === 'resident_language' && args) {
				const told = window.sessionStorage.getItem('told');
				window.sessionStorage.setItem('told', told ? `${told} ${args.language}` : args.language);
				return null;
			}
			throw new Error('unknown_command');
		};
		Object.assign(window, { __TAURI_INTERNALS__: { invoke, transformCallback: () => 0 } });
	});
	const loads: string[] = [];
	page.on('request', (request) => {
		if (request.isNavigationRequest()) loads.push(request.url());
	});
	await page.goto('/app/settings');
	const shows = async (language: string, general: string) => {
		await expect(page.getByRole('heading', { name: general, exact: true })).toBeVisible({ timeout: 15_000 });
		await expect(page.locator('html')).toHaveAttribute('lang', language);
	};
	const told = () => page.evaluate(() => window.sessionStorage.getItem('told'));
	return { loads, shows, told };
}

test('a_page_that_keeps_no_cookie_starts_once_in_the_language_of_the_mac', async ({ page }) => {
	const { loads, shows, told } = await settingsWithoutCookies(page);
	await shows('nl', 'Algemeen');
	await expect(page.getByLabel('Taal')).toHaveValue('nl');
	expect(await told()).toBe('nl');
	expect(loads).toHaveLength(1);
	expect(await page.evaluate(() => Object.values(window.localStorage))).not.toContain('nl');
});

test('a_chosen_language_loads_the_page_once_more_and_stays', async ({ page }) => {
	const { loads, shows, told } = await settingsWithoutCookies(page);
	await shows('nl', 'Algemeen');
	await page.getByLabel('Taal').selectOption('de');
	await shows('de', 'Allgemein');
	await expect(page.getByLabel('Sprache')).toHaveValue('de');
	expect(await told()).toBe('nl de de');
	expect(loads).toHaveLength(2);
});

test('each_chosen_language_is_there_when_the_app_is_opened_again', async ({ page, context }) => {
	let open = page;
	const languages = { de: 'Allgemein', fr: 'Général', es: 'General', en: 'General', nl: 'Algemeen' };
	for (const [language, general] of Object.entries(languages)) {
		const chosen = await settingsWithoutCookies(open);
		await open.locator('#setting-locale').selectOption(language);
		await chosen.shows(language, general);
		await open.close();
		open = await context.newPage();
		const again = await settingsWithoutCookies(open);
		await again.shows(language, general);
		await expect(open.locator('#setting-locale')).toHaveValue(language);
		expect(await again.told()).toBe(language);
		expect(again.loads).toHaveLength(1);
		await open.close();
		open = await context.newPage();
	}
});

test('a_language_chosen_in_one_window_leaves_the_other_window_alone', async ({ page, context }) => {
	const other = await context.newPage();
	for (const window of [page, other]) {
		await answering(window);
		await window.goto('/app/settings');
		await expect(window.getByRole('heading', { name: 'Algemeen', exact: true })).toBeVisible({ timeout: 15_000 });
	}
	await other.getByLabel('Taal').selectOption('de');
	await expect(other.getByRole('heading', { name: 'Allgemein', exact: true })).toBeVisible({ timeout: 15_000 });
	await page.getByRole('button', { name: 'Geavanceerd', exact: true }).click();
	await expect(page.getByTestId('settings-model-state')).toContainText('De lokale kernel wordt gecontroleerd');
	expect(await page.evaluate(() => document.cookie)).toBe('');
});
