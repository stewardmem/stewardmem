import { expect, test } from '@playwright/test';

const kernelUrl = `http://127.0.0.1:${process.env['E2E_KERNEL_PORT'] ?? 8799}`;

test('a reindex job shows under the composer and reaches completed', async ({ page }) => {
	const started = await fetch(`${kernelUrl}/jobs`, {
		method: 'POST',
		headers: { 'content-type': 'application/json' },
		body: JSON.stringify({ kind: 'reindex' })
	});
	expect(started.status).toBe(202);
	const { id } = (await started.json()) as { id: string };
	expect(id).toMatch(/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/);

	await expect
		.poll(
			async () => {
				await page.goto('/app/');
				return (await page.getByTestId('job-status').textContent())?.trim();
			},
			{ timeout: 60_000, intervals: [500, 1_000, 2_000] }
		)
		.toBe('Reindex · Completed');
	await expect(page.getByRole('status').filter({ hasText: 'Reindex' })).toBeVisible();
});
