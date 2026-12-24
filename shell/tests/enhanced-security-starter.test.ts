import { spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { delimiter, dirname, join } from 'node:path';
import { afterAll, expect, test } from 'vitest';
import { shellRoot } from './fixtures';

const root = mkdtempSync(join(tmpdir(), 'enhanced-security-starter-'));
afterAll(() => rmSync(root, { recursive: true, force: true }));
const put = (path: string, text: string, mode = 0o644): string => {
	mkdirSync(dirname(path), { recursive: true });
	writeFileSync(path, text, { mode });
	return path;
};

const TIMES = '        2.00 real         0.00 user         0.00 sys';
const TOOLS = {
	cc: 'echo built > "$2"',
	scp: 'exit 0',
	codesign: 'while [ "$1" != --entitlements ]; do shift; done; echo "$(<"$2")" > "$SCRATCH/starter.plist"',
	ssh: 'case "$*" in *mktemp*) echo /tmp/sm-es.abc123 ;; *"starter -s"*) echo "$(<"$SCRATCH/said")" ;; esac'
};
for (const [name, body] of Object.entries(TOOLS)) put(join(root, 'bin', name), `#!/bin/bash\n${body}\n`, 0o755);

const app = join(root, 'StewardMem.app');
for (const program of ['MacOS/brain-server', 'MacOS/shell-vision', 'MacOS/shell-talk', 'Helpers/brain-afm.app/Contents/MacOS/brain-afm'])
	put(join(app, 'Contents', program), 'program', 0o755);
put(join(app, 'Contents/Resources/binaries/SIDECAR_PROVENANCE.json'), JSON.stringify({ kernel_commit: '0123456789' }));

function measured(said: string) {
	put(join(root, 'said'), said);
	const row = '| shell-talk | - | - | - | - | - | - | - | - | not measured |';
	const out = put(join(root, 'evidence.md'), `${row}\n`);
	const script = join(shellRoot, '..', 'scripts', 'enhanced-security.sh');
	const args = ['measure', '--baseline', app, '--variant', app, '--host', 'me@mac', '--out', out, '--program', 'shell-talk'];
	const env = { ...process.env, SCRATCH: root, PATH: `${join(root, 'bin')}${delimiter}${process.env['PATH'] ?? ''}` };
	return { ...spawnSync('bash', [script, ...args], { encoding: 'utf8', env }), row: () => readFileSync(out, 'utf8').trim(), before: row };
}

test('the sandboxed starter may read the memory of what it starts', () => {
	const ran = measured(`${TIMES}\n             1261928  peak memory footprint\n`);
	expect(ran.status, ran.stderr).toBe(0);
	expect(ran.row()).toMatch(/^\| shell-talk \| 2\.00 \| 2\.00 \| 1\.000 \| 1\.2 \| 1\.2 \| 1\.000 \|/);
	const rights = readFileSync(join(root, 'starter.plist'), 'utf8');
	expect(rights).toContain('<key>com.apple.security.app-sandbox</key><true/>');
	expect(rights).toContain('<string>(allow process-info-rusage)</string>');
});

test('a run that ended well without its figures is not called a crash', () => {
	const ran = measured(`${TIMES}\n             1507328  maximum resident set size\n`);
	expect(ran.status).toBe(1);
	expect(ran.stderr).toContain('enhanced_security_unreadable: shell-talk, baseline: it ran to its end');
	expect(ran.stderr).not.toContain('died');
	expect(ran.row()).toBe(ran.before);
});
