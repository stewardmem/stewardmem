import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { render, screen, waitFor } from '@testing-library/svelte';
import { flushSync } from 'svelte';
import { m } from '$paraglide/messages.js';
import { setLocale } from '$paraglide/runtime.js';
import { shellRoot } from './fixtures';

type Handler = (event: { payload: unknown }) => void;

const bridge = vi.hoisted(() => ({
	handlers: new Map<string, Handler>(),
	snapshot: [] as unknown[],
	read: [] as unknown[]
}));

vi.mock('@tauri-apps/api/event', () => ({
	listen: vi.fn(async (name: string, handler: Handler) => {
		bridge.handlers.set(name, handler);
		return () => bridge.handlers.delete(name);
	})
}));

vi.mock('@tauri-apps/api/core', () => ({
	invoke: vi.fn(async (command: string) => (command === 'jobs_snapshot' ? bridge.snapshot : null))
}));

vi.mock('../src/lib/api/jobs', () => ({
	readJobs: vi.fn(async () => bridge.read)
}));

const { jobs } = await import('../src/lib/shell/jobs.svelte');
const JobStatus = (await import('../src/lib/components/JobStatus.svelte')).default;

function job(overrides: Record<string, unknown>) {
	return {
		id: '3f2c8a91-5b7e-4d0a-9c16-2e8f4b7a0d53',
		kind: 'import',
		state: 'running',
		phase: 'knowledge',
		done: 12,
		total: 40,
		message: '',
		source: 'shell',
		error: '',
		created_at: 1,
		updated_at: 2,
		finished_at: null,
		...overrides
	};
}

function emit(payload: unknown): void {
	const handler = bridge.handlers.get('job');
	if (handler === undefined) throw new Error('no job listener');
	handler({ payload });
	flushSync();
}

beforeEach(() => {
	vi.stubGlobal('__TAURI_INTERNALS__', {});
	jobs.list = [];
	jobs.ended = null;
	bridge.handlers.clear();
	bridge.snapshot = [];
	bridge.read = [];
});

afterEach(() => vi.unstubAllGlobals());

test('a job event shows its phase under the composer and in the import section', async () => {
	await jobs.start();
	render(JobStatus);
	render(JobStatus, { props: { kind: 'import' } });
	expect(screen.queryAllByTestId('job-status')).toHaveLength(0);
	emit({ kind: 'job', job: job({}) });
	const lines = screen.getAllByRole('status').map((line) => line.textContent?.trim());
	expect(lines).toEqual(['Import · Adding records: 12 of 40', 'Import · Adding records: 12 of 40']);
});

test('a phase is told in the language of the reader, and an unknown one as a general word', async () => {
	await jobs.start();
	render(JobStatus);
	const line = () => screen.getByTestId('job-status').textContent?.trim();
	const catalogs = ['en', 'nl', 'de', 'fr', 'es'] as const;
	for (const locale of catalogs) {
		const words = JSON.parse(
			readFileSync(join(shellRoot, 'src', 'lib', 'i18n', `${locale}.json`), 'utf8')
		) as Record<string, string>;
		await setLocale(locale, { reload: false });
		for (const phase of ['walk', 'ingest', 'knowledge', 'embedding', 'files', 'working', 'polishing']) {
			emit({ kind: 'job', job: job({ id: `${locale}-${phase}`, phase, total: 0 }) });
			const word = words[`jobs.phase.${phase}`] ?? words['jobs.phase.working'];
			expect(line(), `${locale} ${phase}`).toBe(`${words['jobs.kind.import']} · ${word}`);
		}
	}
	await setLocale('en', { reload: false });
	expect(m['jobs.phase.working']()).toBe('Working');
});

test('the copy of the records is called what settings calls it', async () => {
	await jobs.start();
	render(JobStatus);
	emit({ kind: 'job', job: job({ kind: 'mirror', state: 'completed' }) });
	const names = {
		en: 'Copy of my records as files',
		nl: 'Kopie van mijn records als bestanden',
		de: 'Kopie meiner Einträge als Dateien',
		fr: 'Copie de mes enregistrements en fichiers',
		es: 'Copia de mis registros como archivos'
	};
	for (const [locale, name] of Object.entries(names)) {
		await setLocale(locale as keyof typeof names, { reload: false });
		emit({ kind: 'job', job: job({ id: locale, kind: 'mirror', state: 'completed' }) });
		expect(screen.getByTestId('job-status').textContent?.trim()).toBe(`${name} · ${m['jobs.state.completed']()}`);
		expect(m['settings.mirror.heading']().toLowerCase(), locale).toContain(name.toLowerCase());
	}
	await setLocale('en', { reload: false });
});

test('the menu bar is told the language when the page starts and when it is chosen', async () => {
	const { invoke } = await import('@tauri-apps/api/core');
	vi.resetModules();
	const { chooseLocale } = await import('../src/lib/shell/locale.svelte');
	await waitFor(() => expect(invoke).toHaveBeenCalledWith('resident_language', { language: 'en' }));
	await chooseLocale('nl');
	expect(invoke).toHaveBeenCalledWith('resident_language', { language: 'nl' });
	await chooseLocale('en');
});

test('the import section shows only an import, and an ended job shows its state', async () => {
	await jobs.start();
	render(JobStatus);
	render(JobStatus, { props: { kind: 'import' } });
	emit({ kind: 'job', job: job({ id: '9d0c1b2a-3e4f-4a5b-8c6d-7e8f9a0b1c2d', kind: 'reindex', state: 'completed' }) });
	const lines = screen.getAllByTestId('job-status').map((line) => line.textContent?.trim());
	expect(lines).toEqual(['Reindex · Completed']);
});

test('the snapshot and the read seed the line, newest first', async () => {
	bridge.read = [job({ id: 'b', kind: 'reindex', state: 'completed' })];
	bridge.snapshot = [job({ id: 'a', phase: 'knowledge', done: 2, total: 2 })];
	await jobs.start();
	render(JobStatus);
	expect(screen.getByTestId('job-status').textContent?.trim()).toBe('Import · Adding records: 2 of 2');
});

test('the core naming the end of its stream is one status line', async () => {
	await jobs.start();
	render(JobStatus);
	emit({ kind: 'ended', code: 'job_stream_unauthorized' });
	expect(screen.getByTestId('job-ended').textContent?.trim()).toBe(
		'Progress updates stopped (job_stream_unauthorized)'
	);
});

test('a stream the core opens again clears the stopped line before any job arrives', async () => {
	await jobs.start();
	render(JobStatus);
	emit({ kind: 'ended', code: 'job_stream_closed' });
	expect(screen.getByTestId('job-ended')).toBeTruthy();
	emit({ kind: 'open' });
	await waitFor(() => expect(screen.queryByTestId('job-ended')).toBeNull());
	expect(jobs.ended).toBeNull();
});

test('the composer and the import section place the line, and the page opens no stream of its own', () => {
	const page = readFileSync(join(shellRoot, 'src', 'routes', '+page.svelte'), 'utf8');
	const section = readFileSync(
		join(shellRoot, 'src', 'lib', 'components', 'settings', 'import-section.svelte'),
		'utf8'
	);
	expect(page).toContain('<JobStatus />');
	expect(section).toContain('<JobStatus kind="import" />');
	const store = readFileSync(join(shellRoot, 'src', 'lib', 'shell', 'jobs.svelte.ts'), 'utf8');
	expect(store).not.toMatch(/fetch\(|EventSource|\/jobs\/events/);
});
