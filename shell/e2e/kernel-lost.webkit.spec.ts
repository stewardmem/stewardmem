import { expect, test, type Page } from '@playwright/test';

type Told = { event: string; id: number; payload: unknown };

async function connected(page: Page) {
	await page.addInitScript(() => {
		const calls: ((told: Told) => void)[] = [];
		const heard = new Map<string, number>();
		const invoke = async (command: string, args?: { event: string; handler: number }) => {
			if (command === 'plugin:event|listen' && args) {
				heard.set(args.event, args.handler);
				return args.handler;
			}
			if (command === 'kernel_status') return { state: 'ready', consentGranted: true, proven: true };
			if (command === 'kernel_proven') return false;
			if (command === 'kernel_token') return null;
			if (command === 'build_channel') return 'mas';
			throw new Error('unknown_command');
		};
		const transformCallback = (call: (told: Told) => void) => calls.push(call) - 1;
		Object.assign(window, {
			__TAURI_INTERNALS__: { invoke, transformCallback },
			tell: (event: string, payload: unknown) => {
				const id = heard.get(event);
				if (id === undefined) return false;
				calls[id]?.({ event, id, payload });
				return true;
			}
		});
	});
	await page.goto('/app/');
	const composer = page.getByTestId('chat-composer');
	await composer.click({ timeout: 15_000 });
	const tell = (event: string, payload: unknown = null) =>
		page.evaluate(
			([name, value]) =>
				(window as unknown as { tell: (event: unknown, payload: unknown) => boolean }).tell(name, value),
			[event, payload] as const
		);
	return { composer, tell, stopped: page.getByTestId('kernel-refusal') };
}

test('text_not_yet_sent_waits_behind_the_stopped_screen', async ({ page }) => {
	const { composer, tell, stopped } = await connected(page);
	await expect(composer).toBeFocused();
	await page.keyboard.type('half a thought');

	await expect.poll(() => tell('kernel://lost', 'signal: 9 (SIGKILL)')).toBe(true);
	await expect(stopped).toBeFocused();
	await expect(stopped.getByRole('heading')).toHaveText('The local kernel stopped');
	await expect(composer).toBeHidden();
	await expect(page.getByRole('textbox')).toHaveCount(0);

	const palette = page.locator('[data-slot="command-input"]');
	expect(await tell('settings://open')).toBe(true);
	for (const key of ['Meta+k', 'Tab', 'x', 'Tab', 'y', 'Shift+Tab', 'z', 'Meta+Enter']) {
		await page.keyboard.press(key);
		expect(await page.evaluate(() => document.activeElement?.closest('[inert]') ?? null)).toBeNull();
	}
	await expect(palette).toHaveCount(0);
	await expect(composer).toHaveValue('half a thought');
	await expect(page).toHaveURL(/\/app\/?$/);

	await stopped.getByRole('button').click();
	await expect(stopped).toHaveCount(0);
	await expect(composer).toBeVisible();
	await expect(composer).toBeFocused();
	await page.keyboard.type(', finished');
	await expect(composer).toHaveValue('half a thought, finished');
	await expect(page.getByTestId('chat-turn')).toHaveCount(0);

	await page.keyboard.press('Meta+k');
	await expect(palette).toBeFocused();
	expect(await tell('kernel://lost', 'signal: 9 (SIGKILL)')).toBe(true);
	await expect(palette).toHaveCount(0);
	await stopped.getByRole('button').click();
	await expect(composer).toBeVisible();
	await expect(composer).toHaveValue('half a thought, finished');
});

test('the_page_fills_the_window_and_the_window_never_scrolls', async ({ page }) => {
	const { composer, tell, stopped } = await connected(page);
	const measured = () =>
		page.evaluate(() => {
			window.scrollTo(0, 500);
			const { x, y, width, height } = document
				.querySelector('[data-slot="app-shell"]')!
				.getBoundingClientRect();
			const { scrollWidth, scrollHeight } = document.documentElement;
			return { shell: [x, y, width, height], document: [scrollWidth, scrollHeight], scrolled: window.scrollY };
		});
	const fills = async () => {
		for (const [width, height] of [
			[1280, 800],
			[920, 560]
		] as const) {
			await page.setViewportSize({ width, height });
			await expect
				.poll(measured)
				.toEqual({ shell: [0, 0, width, height], document: [width, height], scrolled: 0 });
			await expect(composer).toBeInViewport({ ratio: 1 });
		}
	};
	await fills();
	await expect.poll(() => tell('kernel://lost', 'signal: 9 (SIGKILL)')).toBe(true);
	await stopped.getByRole('button').click();
	await expect(composer).toBeVisible();
	await fills();
});
