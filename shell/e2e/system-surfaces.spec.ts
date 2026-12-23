import { expect, test } from '@playwright/test';

type Settings = { intents: boolean; find: boolean; text: boolean; full_answers: boolean };

test('the_switches_for_siri_and_spotlight_are_drawn_named_and_kept', async ({ page }) => {
	await page.addInitScript(() => {
		const kept = () =>
			JSON.parse(
				window.sessionStorage.getItem('surface') ??
					'{"intents":true,"find":true,"text":false,"full_answers":false}'
			) as Settings;
		const status = () => ({ settings: kept(), records: kept().find ? 3412 : 0, full: false });
		const invoke = async (command: string, args?: { settings: Settings }) => {
			if (command === 'kernel_status') return { state: 'ready', consentGranted: true };
			if (command === 'surface_status') return status();
			if (command === 'surface_set' && args) {
				window.sessionStorage.setItem('surface', JSON.stringify(args.settings));
				return status();
			}
			throw new Error('unknown_command');
		};
		Object.assign(window, { __TAURI_INTERNALS__: { invoke, transformCallback: () => 0 } });
	});
	await page.goto('/app/settings');
	const section = page.getByTestId('settings-surfaces');
	await expect(section.getByRole('heading', { name: 'Siri & Spotlight' })).toBeVisible({ timeout: 15_000 });
	const intents = section.getByRole('switch', { name: 'Let Shortcuts and Siri use StewardMem' });
	const find = section.getByRole('switch', { name: 'Let Spotlight find my records' });
	const text = section.getByRole('switch', { name: 'Let Spotlight search the text of my records' });
	const full = section.getByRole('switch', { name: 'Full answers in Shortcuts and Siri' });
	await expect(intents).toBeChecked();
	await expect(find).toBeChecked();
	await expect(text).not.toBeChecked();
	await expect(full).not.toBeChecked();
	await expect(full).toHaveAccessibleDescription(/Siri can then read the start of a record/);
	await expect(section.getByTestId('settings-surfaces-line')).toHaveText('Spotlight: 3,412 records');

	await intents.uncheck();
	await find.uncheck();
	await expect(section.getByTestId('settings-surfaces-line')).toHaveText('Spotlight: 0 records');
	await page.reload();
	await expect(intents).not.toBeChecked({ timeout: 15_000 });
	await expect(find).not.toBeChecked();
	await expect(text).not.toBeChecked();
});
