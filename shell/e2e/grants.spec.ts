import { spawnSync } from 'node:child_process';
import { mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { expect, test } from '@playwright/test';

const port = process.env['E2E_KERNEL_PORT'] ?? '8799';
const kernelUrl = `http://127.0.0.1:${port}`;
const kernelBinary = join(import.meta.dirname, '..', '..', 'target', 'debug', 'brain-server');
const inScratch = join(import.meta.dirname, '..', '..', 'scripts', 'in-scratch.sh');
const asJson = { 'content-type': 'application/json' };

async function grant(root: string, kind: 'workspace' | 'coding'): Promise<string> {
	const answer = await fetch(`${kernelUrl}/grants`, {
		method: 'POST',
		headers: asJson,
		body: JSON.stringify({ root, kind, via: 'panel' })
	});
	expect(answer.status, await answer.clone().text()).toBe(201);
	return ((await answer.json()) as { id: string }).id;
}

async function refusalOf(answer: Response): Promise<string> {
	return ((await answer.json()) as { error?: { message?: string } }).error?.message ?? '';
}

function scratchFolder(name: string): string {
	return realpathSync(mkdtempSync(join(tmpdir(), `grants-e2e-${name}-`)));
}

test('a_granted_folder_is_lit_walked_listed_and_refused_by_name_once_removed', async ({ page }) => {
	const folder = scratchFolder('notes');
	const scratch = scratchFolder('walker');
	writeFileSync(join(folder, 'drill.md'), '# Grant drill\n\nzq7 grant drill marker, one note.\n');
	try {
		const id = await grant(folder, 'workspace');
		const lit = await fetch(`${kernelUrl}/grants/${id}/report`, {
			method: 'POST',
			headers: asJson,
			body: JSON.stringify({ light: 'reading', refused: [] })
		});
		expect(lit.ok, await lit.clone().text()).toBe(true);

		const walked = spawnSync(inScratch, [scratch, port, kernelBinary, '--ingest-dir', folder, '--progress', 'jsonl'], {
			env: { PATH: process.env['PATH'] ?? '/usr/bin:/bin', HOME: process.env['HOME'] ?? '' },
			encoding: 'utf8',
			timeout: 60_000
		});
		expect(walked.status, walked.stderr).toBe(0);
		const last = JSON.parse(walked.stdout.trim().split('\n').at(-1) ?? '{}') as Record<string, unknown>;
		expect(last).toMatchObject({ files: 1, ingested: 1, failed: 0, refused_total: 0 });

		await page.goto('/app/settings?section=privacy');
		const section = page.getByTestId('settings-privacy');
		const row = section.getByRole('listitem').filter({ hasText: folder });
		await expect(row).toContainText('Readable', { timeout: 15_000 });
		await expect(row.getByRole('button', { name: `Remove ${folder}` })).toBeVisible();
		await expect(section.getByTestId('settings-privacy-add')).toHaveCount(0);
		await expect(section.getByTestId('settings-privacy-steps')).toHaveCount(0);

		const removed = await fetch(`${kernelUrl}/grants/${id}`, { method: 'DELETE' });
		expect(removed.ok, await removed.clone().text()).toBe(true);
		await page.reload();
		await expect(section.getByText('No folders picked yet.')).toBeVisible({ timeout: 15_000 });
		await expect(section.getByText(folder)).toHaveCount(0);

		const again = await fetch(`${kernelUrl}/grants/${id}/report`, {
			method: 'POST',
			headers: asJson,
			body: JSON.stringify({ light: 'reading', refused: [] })
		});
		expect(again.status).toBe(404);
		expect(await refusalOf(again)).toBe('grant_unknown');
	} finally {
		rmSync(scratch, { recursive: true, force: true });
		rmSync(folder, { recursive: true, force: true });
	}
});

test('a_project_is_listed_under_advanced_and_leaves_the_registry_when_removed', async ({ page }) => {
	const folder = scratchFolder('garden');
	try {
		const id = await grant(folder, 'coding');
		const named = async () =>
			JSON.stringify(await (await fetch(`${kernelUrl}/coding/projects`)).json()).includes(folder);
		expect(await named()).toBe(true);

		await page.goto('/app/settings?section=projects');
		const section = page.getByTestId('settings-projects');
		await expect(section.getByRole('listitem').filter({ hasText: folder })).toBeVisible({ timeout: 15_000 });
		await expect(section.getByTestId('settings-projects-add')).toHaveCount(0);

		const removed = await fetch(`${kernelUrl}/grants/${id}`, { method: 'DELETE' });
		expect(removed.ok, await removed.clone().text()).toBe(true);
		expect(await named()).toBe(false);
		const twice = await fetch(`${kernelUrl}/grants/${id}`, { method: 'DELETE' });
		expect(twice.status).toBe(404);
		expect(await refusalOf(twice)).toBe('grant_unknown');
	} finally {
		rmSync(folder, { recursive: true, force: true });
	}
});
