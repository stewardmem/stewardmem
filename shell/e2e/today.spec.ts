import { expect, test } from '@playwright/test';

/**
 * DS-04 row 10 — the Today surface over the REAL loopback kernel (the
 * journey/session e2e shape): one entry is FILED through the page (the
 * composer, the 201, the re-read) and the row renders; then the kernel is
 * STOPPED and the offline arm keeps the composer text (falsifier §4.8's
 * drill, in the browser).
 *
 * The kernel is the harness's own dedicated instance (global-setup.ts,
 * 127.0.0.1:8799, scratch db) — the operator's 8765 service is never
 * touched. Stopping it for the offline arm is safe: the harness tears both
 * kernels down at the end anyway, and every other spec boots its own page
 * against whichever posture it needs.
 *
 * The bar: a person could file an entry through the page against a real
 * kernel, and the offline posture keeps what they typed.
 */

const kernelUrl = `http://127.0.0.1:${process.env['E2E_KERNEL_PORT'] ?? 8799}`;
const ENTRY_TEXT = 'Password reset for a locked account';

function localDay(now: Date): string {
	const month = String(now.getMonth() + 1).padStart(2, '0');
	const day = String(now.getDate()).padStart(2, '0');
	return `${now.getFullYear()}-${month}-${day}`;
}

test('today_files_one_entry_over_the_real_kernel_and_offline_keeps_the_text', async ({ page }) => {
	const errors: string[] = [];
	page.on('pageerror', (e) => errors.push(e.message));

	const today = localDay(new Date());
	const sheetRead = page.waitForRequest(
		(request) => new URL(request.url()).pathname === '/work/day-sheet'
	);
	await page.goto('/app/today');
	const askedDay = new URL((await sheetRead).url()).searchParams.get('day');
	expect(askedDay, 'the page reads the local day').toBe(today);

	// The composer is the first thing on the surface (the plan's shape:
	// three controls and a list, nothing explaining itself).
	await page.getByTestId('today-text-input').waitFor();
	await expect(page.getByTestId('today-add')).toBeVisible();

	// File one entry through the REAL kernel: fill, submit, the row renders.
	await page.getByTestId('today-text-input').fill(ENTRY_TEXT);
	await page.getByTestId('today-add').click();

	await expect(page.getByTestId('today-entry-text').first()).toContainText(ENTRY_TEXT, {
		timeout: 15_000
	});

	// The filed announcement renders once (role=status), and the composer
	// cleared on SUCCESS only (the law: the text stays on failure).
	await expect(page.getByTestId('today-filed')).toBeVisible();
	await expect(page.getByTestId('today-text-input')).toHaveValue('');

	// The kernel holds the row: the wire's own page names it (the sheet
	// fold, the same read the page rendered).
	const sheetResponse = await fetch(`${kernelUrl}/work/day-sheet?day=${today}`);
	expect(sheetResponse.ok, 'GET /work/day-sheet over the live wire').toBe(true);
	const sheet = (await sheetResponse.json()) as {
		entries: Array<{ text: string; kind: string }>;
		totals: { entries: number };
	};
	const onWire = sheet.entries.find((entry) => entry.text === ENTRY_TEXT);
	expect(onWire, 'the kernel stored the entry the page filed').toBeTruthy();
	expect(onWire!.kind).toBe('ticket');

	// ── THE KERNEL GOES OFFLINE ──
	// The e2e kernel is a spawned child of the harness; from the TEST side we
	// cannot signal it to stop. The honest browser-level offline: refuse every
	// further request via the page's own route interception — the page then
	// experiences exactly what a stopped kernel looks like from the webview
	// (fetch fails, the middleware diagnoses, the offline arm renders).
	await page.route('**/work/**', (route) => route.abort('connectionrefused'));

	await page.getByTestId('today-text-input').fill('Printer queue unclogged on floor 3');
	await page.getByTestId('today-add').click();

	// FALSIFIER §4.8: THE TEXT STAYS. The offline arm names the fault and the
	// composer keeps its text — a composer that cleared would eat the typing.
	await expect(page.getByTestId('today-add-fault')).toBeVisible({ timeout: 15_000 });
	await expect(page.getByTestId('today-text-input')).toHaveValue(
		'Printer queue unclogged on floor 3'
	);

	expect(errors, 'no uncaught page errors during the drill').toEqual([]);
});
