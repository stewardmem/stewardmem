import { createHash } from 'node:crypto';
import { spawn, spawnSync, type ChildProcess } from 'node:child_process';
import { mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { expect, test } from '@playwright/test';

const port = process.env['E2E_KERNEL_PORT'] ?? '8799';
const kernelUrl = `http://127.0.0.1:${port}`;
const tauriRoot = join(import.meta.dirname, '..', 'src-tauri');
const laneBinary = join(tauriRoot, 'target', 'debug', 'examples', 'mirror_lane');
const keepFolder = process.env['MIRROR_KEEP_FOLDER'] === '1';
const asJson = { 'content-type': 'application/json' };
const marker = `zq${Date.now().toString(36)}`;

type Status = { available: boolean; root: string | null; files: number };

function lane(args: string[]): unknown {
	const ran = spawnSync(laneBinary, args, { encoding: 'utf8', timeout: 120_000 });
	expect(ran.status, ran.stderr).toBe(0);
	return JSON.parse(ran.stdout);
}

async function post(path: string, body: unknown): Promise<Record<string, unknown>> {
	const answer = await fetch(`${kernelUrl}${path}`, { method: 'POST', headers: asJson, body: JSON.stringify(body) });
	expect(answer.ok, await answer.clone().text()).toBe(true);
	return (await answer.json()) as Record<string, unknown>;
}

async function remember(text: string): Promise<string> {
	const made = await post('/ump/remember', { record: { kind: 'semantic', body: { text } } });
	return String(made['id']);
}

async function listed(): Promise<number[]> {
	const ids: number[] = [];
	let cursor = 0;
	for (;;) {
		const answer = await fetch(`${kernelUrl}/ump/manifest?cursor=${cursor}&limit=1000`);
		expect(answer.ok).toBe(true);
		const page = (await answer.json()) as { ids: { id: number }[]; next_cursor: number | null };
		ids.push(...page.ids.map((entry) => entry.id));
		if (page.next_cursor === null) return ids;
		cursor = page.next_cursor;
	}
}

function markdown(folder: string): string[] {
	return readdirSync(folder)
		.filter((name) => name.endsWith('.md') && name !== 'mine.md')
		.sort();
}

function idOf(name: string): number {
	return Number(/-(\d+)\.md$/.exec(name)?.[1] ?? Number.NaN);
}

function mine(folder: string): Map<string, string> {
	const found = new Map<string, string>();
	for (const name of markdown(folder)) {
		const text = readFileSync(join(folder, name), 'utf8');
		const tag = new RegExp(`${marker}-(\\w+)`).exec(text)?.[1];
		if (tag) found.set(tag, name);
	}
	return found;
}

function digest(path: string): string {
	return createHash('sha256').update(readFileSync(path)).digest('hex');
}

async function until(test: () => boolean, ms: number): Promise<number> {
	const start = Date.now();
	while (Date.now() - start < ms) {
		if (test()) return Date.now() - start;
		await new Promise((resolve) => setTimeout(resolve, 100));
	}
	return Number.POSITIVE_INFINITY;
}

test('the_copy_follows_the_kernel_and_leaves_only_the_persons_files', async () => {
	const built = spawnSync('cargo', ['build', '--offline', '--locked', '--example', 'mirror_lane'], {
		cwd: tauriRoot,
		encoding: 'utf8',
		timeout: 600_000
	});
	expect(built.status, built.stderr).toBe(0);
	const folder = realpathSync(mkdtempSync(join(tmpdir(), 'mirror-e2e-copy-')));
	const data = mkdtempSync(join(tmpdir(), 'mirror-e2e-data-'));
	const thumbs = mkdtempSync(join(tmpdir(), 'mirror-e2e-thumbs-'));
	writeFileSync(join(folder, 'mine.md'), '# My own note\n');
	let runner: ChildProcess | null = null;
	try {
		const ids = {
			garden: await remember(`Garden plan for spring tomatoes ${marker}-garden`),
			quarter: await remember(`Quarter plan for the steward release ${marker}-quarter`),
			harbour: await remember(`Notes on the harbour walk ${marker}-harbour`),
			rule: await remember(`---\ntitle: not front matter\n---\nA note that opens with a rule ${marker}-rule`)
		};
		const before = await listed();
		const chosen = lane(['choose', port, data, folder]) as Status;
		expect(chosen.root).toBe(folder);

		runner = spawn(laneBinary, ['run', port, data], { stdio: 'ignore' });
		const settled = await until(() => mine(folder).size === 4, 30_000);
		expect(settled, 'the launch sync writes the four records').toBeLessThan(30_000);
		const files = markdown(folder);
		const index = lane(['status', port, data]) as Status;
		expect(index.files).toBe(files.length);
		const written = new Set(files.map(idOf));
		expect(before.filter((id) => !written.has(id))).toEqual([]);
		for (const name of files) {
			const text = readFileSync(join(folder, name), 'utf8');
			expect(text.startsWith('---'), name).toBe(false);
			expect(text.trimEnd().split('\n').at(-1), name).toMatch(/^urn:ump:/);
		}
		const kept = mine(folder);
		const sums = new Map([...kept].map(([tag, name]) => [tag, digest(join(folder, name))]));

		const oldQuarter = kept.get('quarter') ?? '';
		await post('/ump/revise', {
			id: ids.quarter,
			patch: { body: { text: `Quarter plan for the steward release, revised ${marker}-quarter` } }
		});
		const revised = await until(() => {
			const now = mine(folder);
			return now.size === 4 && now.get('quarter') !== oldQuarter;
		}, 5_000);
		expect(revised, 'a revise reaches the folder within five seconds').toBeLessThan(5_000);
		const after = mine(folder);
		for (const tag of ['garden', 'harbour', 'rule']) {
			expect(after.get(tag), tag).toBe(kept.get(tag));
			expect(digest(join(folder, after.get(tag) ?? '')), tag).toBe(sums.get(tag));
		}
		expect(readdirSync(folder)).not.toContain(oldQuarter);

		await post('/ump/forget', { id: ids.garden });
		const forgotten = await until(() => !readdirSync(folder).includes(after.get('garden') ?? ''), 5_000);
		expect(forgotten, 'a forget removes the file within five seconds').toBeLessThan(5_000);
		console.log(`[mirror] forget reached the folder in ${forgotten} ms`);

		const sample = join(folder, after.get('harbour') ?? '');
		// Spotlight and Quick Look exist on a Mac only.
		if (process.platform === 'darwin') {
			const imported = spawnSync('mdimport', ['-n', '-d2', sample], { encoding: 'utf8', timeout: 60_000 });
			expect(`${imported.stdout}${imported.stderr}`).toContain('RichText.mdimporter');
			const looked = spawnSync('qlmanage', ['-t', '-x', '-s', '1200', '-o', thumbs, sample], {
				encoding: 'utf8',
				timeout: 60_000
			});
			expect(looked.status, looked.stderr).toBe(0);
			expect(readdirSync(thumbs)).toHaveLength(1);
		}

		if (keepFolder) {
			console.log(`[mirror] kept folder: ${folder}`);
			return;
		}
		const stopped = lane(['stop', port, data]) as { removed: number; left: number };
		expect(stopped.left).toBe(0);
		expect(readdirSync(folder)).toEqual(['mine.md']);
		await remember(`A change that wakes the loop ${marker}-wake`);
		const ended = await until(() => runner?.exitCode !== null, 10_000);
		expect(ended, 'the loop ends once the copy is stopped').toBeLessThan(10_000);
	} finally {
		if (runner && runner.exitCode === null) runner.kill('SIGTERM');
		rmSync(data, { recursive: true, force: true });
		rmSync(thumbs, { recursive: true, force: true });
		if (!keepFolder) rmSync(folder, { recursive: true, force: true });
	}
});
