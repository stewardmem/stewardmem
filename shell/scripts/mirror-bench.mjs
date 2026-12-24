import { spawn, spawnSync } from 'node:child_process';
import { mkdtempSync, mkdirSync, readdirSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { createConnection } from 'node:net';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const shellRoot = join(dirname(fileURLToPath(import.meta.url)), '..');
const kernelRoot = join(shellRoot, '..');
const port = Number(process.env['E2E_KERNEL_PORT'] ?? 8799);
const records = Number(process.env['MIRROR_BENCH_RECORDS'] ?? 50_000);
const keep = process.env['MIRROR_BENCH_KEEP'] === '1';
const LIVE_PORTS = new Set([8765, 18765, 28765, 38765]);
const kernelBinary = join(kernelRoot, 'target', 'debug', 'brain-server');
const inScratch = join(kernelRoot, 'scripts', 'in-scratch.sh');
const laneBinary = join(shellRoot, 'src-tauri', 'target', 'debug', 'examples', 'mirror_lane');

function refuse(code) {
	console.error(`mirror_bench: ${code}`);
	process.exit(1);
}

if (!Number.isInteger(port) || port < 1024 || port > 65535 || LIVE_PORTS.has(port)) refuse('port_refused');
if (!Number.isInteger(records) || records < 1 || records > 50_000) refuse('records_refused');

function portIsFree(target) {
	return new Promise((resolve) => {
		const socket = createConnection({ port: target, host: '127.0.0.1' });
		socket.once('connect', () => {
			socket.destroy();
			resolve(false);
		});
		socket.once('error', () => {
			socket.destroy();
			resolve(true);
		});
	});
}

function run(program, args, options = {}) {
	const result = spawnSync(program, args, { encoding: 'utf8', maxBuffer: 64 * 1024 * 1024, ...options });
	if (result.status !== 0) refuse(`${args[0]}_failed: ${result.stderr || result.error}`);
	return result.stdout;
}

function residentMiB(pid) {
	const rss = spawnSync('ps', ['-o', 'rss=', '-p', String(pid)], { encoding: 'utf8' }).stdout.trim();
	return Math.round(Number(rss) / 1024);
}

async function until(test, label, timeoutMs) {
	const deadline = Date.now() + timeoutMs;
	while (Date.now() < deadline) {
		if (kernel.exitCode !== null) refuse(`kernel_exited_${kernel.exitCode}`);
		if (await test().catch(() => false)) return;
		await new Promise((resolve) => setTimeout(resolve, 500));
	}
	refuse(`${label}_timeout`);
}

const base = `http://127.0.0.1:${port}`;
if (!(await portIsFree(port))) refuse('port_busy');
run('cargo', ['build', '--offline', '--locked', '--bin', 'brain-server'], { cwd: kernelRoot, stdio: 'inherit' });
run('cargo', ['build', '--offline', '--locked', '--example', 'mirror_lane'], {
	cwd: join(shellRoot, 'src-tauri'),
	stdio: 'inherit'
});

const scratch = mkdtempSync(join(tmpdir(), 'mirror-bench-'));
const notes = join(scratch, 'notes');
const copy = join(scratch, 'copy');
const data = join(scratch, 'app-data');
mkdirSync(notes);
mkdirSync(copy);
const env = Object.fromEntries(
	Object.entries(process.env).filter(([key]) => !key.startsWith('BRAIN_') && !key.startsWith('AUTH_'))
);
const scratchEnv = {
	...env,
	BRAIN_CHAT_MODEL: '',
	BIND_HOST: '127.0.0.1',
	BRAIN_WRITE_POSTURE: 'open',
	BRAIN_CAPACITY_TARGET: 'desktop'
};
const kernel = spawn(inScratch, [scratch, String(port), kernelBinary], { cwd: kernelRoot, env: scratchEnv, stdio: 'ignore' });
const stop = () => {
	kernel.kill('SIGTERM');
	if (!keep) rmSync(scratch, { recursive: true, force: true });
};
process.on('exit', stop);

await until(async () => (await fetch(`${base}/health`)).ok, 'health', 120_000);
await until(
	async () => (await (await fetch(`${base}/health/db`)).json())['model_state'] === 'ready',
	'model',
	120_000
);

for (let n = 1; n <= records; n += 1) {
	writeFileSync(join(notes, `note-${n}.md`), `bench record ${n} of the mirror probe\n`);
}
const ingestStart = performance.now();
const walked = JSON.parse(
	run(inScratch, [scratch, String(port), kernelBinary, '--ingest-dir', notes, '--progress', 'jsonl'], { cwd: scratch, env: scratchEnv })
		.trim()
		.split('\n')
		.at(-1)
);
const ingestSeconds = (performance.now() - ingestStart) / 1000;
const before = residentMiB(kernel.pid);

const chosen = JSON.parse(run(laneBinary, ['choose', String(port), data, copy]));
let peak = before;
const sampler = setInterval(() => {
	peak = Math.max(peak, residentMiB(kernel.pid));
}, 500);
const syncStart = performance.now();
const synced = await new Promise((resolve) => {
	const lane = spawn(laneBinary, ['sync', String(port), data], { stdio: ['ignore', 'pipe', 'pipe'] });
	let out = '';
	let err = '';
	lane.stdout.on('data', (chunk) => (out += chunk));
	lane.stderr.on('data', (chunk) => (err += chunk));
	lane.on('close', (code) => (code === 0 ? resolve(JSON.parse(out)) : refuse(`sync_failed: ${err}`)));
});
const syncSeconds = (performance.now() - syncStart) / 1000;
clearInterval(sampler);
const after = residentMiB(kernel.pid);
const files = readdirSync(copy).filter((name) => name.endsWith('.md')).length;

console.log(
	JSON.stringify({
		records,
		ingested: walked['ingested'],
		ingest_seconds: Math.round(ingestSeconds),
		root: chosen['root'] === realpathSync(copy),
		sync_seconds: Math.round(syncSeconds * 10) / 10,
		written: synced['written'],
		refused: synced['refused'].length,
		files,
		kernel_rss_mib: { before, peak, after },
		in_flight: 4,
		kept: keep ? scratch : null
	})
);
process.exit(0);
