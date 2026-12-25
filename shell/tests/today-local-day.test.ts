import { afterAll, afterEach, expect, test, vi } from 'vitest';
import { cleanup, render, screen, waitFor } from '@testing-library/svelte';

const realTZ = vi.hoisted(() => {
	const before = process.env.TZ;
	process.env.TZ = 'Asia/Manila';
	return before;
});

vi.mock('@tauri-apps/api/core', () => ({
	invoke: vi.fn(async (command: string) => {
		if (command === 'kernel_wire_status') return { kind: 'unknown' };
		if (command === 'kernel_proven') return true;
		if (command === 'kernel_token') return 'today-local-day-test-token';
		throw new Error(`unexpected command ${command}`);
	})
}));

afterEach(() => {
	cleanup();
	vi.unstubAllGlobals();
	vi.useRealTimers();
});

afterAll(() => {
	if (realTZ !== undefined) process.env.TZ = realTZ;
	else delete process.env.TZ;
});

test('the_page_asks_for_and_titles_the_local_day_when_utc_is_still_yesterday', async () => {
	vi.setSystemTime(new Date('2026-12-20T23:30:00Z'));
	const askedDays: string[] = [];
	vi.stubGlobal(
		'fetch',
		vi.fn(async (input: RequestInfo | URL) => {
			const url = new URL(input instanceof Request ? input.url : String(input));
			if (url.pathname === '/work/day-sheet') {
				askedDays.push(url.searchParams.get('day') ?? '');
				return new Response(
					JSON.stringify({
						day: url.searchParams.get('day'),
						entries: [],
						totals: { entries: 0, minutes: null, by_kind: {} },
						targets: []
					}),
					{ status: 200, headers: { 'content-type': 'application/json' } }
				);
			}
			return new Response(JSON.stringify({ error: 'unexpected' }), { status: 404 });
		})
	);

	const module = await import('../src/routes/today/+page.svelte');
	render(module.default);

	await waitFor(() => expect(askedDays.length).toBeGreaterThan(0), { timeout: 3000 });
	expect(askedDays).toEqual(['2026-12-21']);
	const title = screen.getByTestId('today-title').textContent ?? '';
	expect(title).toContain('Monday December 21');
	expect(title).not.toContain('Sunday');
});
