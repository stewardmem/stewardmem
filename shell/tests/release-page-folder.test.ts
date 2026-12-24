import { spawnSync } from 'node:child_process';
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { delimiter, join, resolve } from 'node:path';
import { afterAll, describe, expect, test } from 'vitest';
import { kernelRoot, shellRoot } from './fixtures';

const root = mkdtempSync(join(tmpdir(), 'release-page-'));
afterAll(() => rmSync(root, { recursive: true, force: true }));

const bundler = `#!/bin/bash
printf '%s\\n' "$@" > "$TOLD"
mkdir -p "\${SHELL_BUILD_DIR:-build}"
echo "the app's page" > "\${SHELL_BUILD_DIR:-build}/index.html"
`;

function buildStep(lane: string): string {
	const text = readFileSync(join(kernelRoot, 'scripts', lane), 'utf8');
	const steps = text.match(/^[ \t]*\((?:[^()]|\$\([^()]*\))*pnpm tauri build(?:[^()]|\$\([^()]*\))*\)$/gm) ?? [];
	expect(steps, lane).toHaveLength(1);
	return steps[0] ?? '';
}

describe('a release lane leaves the page a running service serves alone', () => {
	test.each(['release-app-store.sh', 'release-app-sign.sh'])('%s', (lane) => {
		const tree = mkdtempSync(join(root, 'tree-'));
		const bin = join(tree, 'bin');
		const served = join(tree, 'shell/build/index.html');
		const told = join(tree, 'told');
		for (const folder of [bin, join(tree, 'shell/build'), join(tree, 'shell/src-tauri')]) mkdirSync(folder, { recursive: true });
		writeFileSync(served, 'the served page\n');
		writeFileSync(join(bin, 'pnpm'), bundler);
		chmodSync(join(bin, 'pnpm'), 0o755);
		const names = { SHELL_DIR: join(tree, 'shell'), STAGE: tree, SIGN_KEY: '', PASSPHRASE: '', RELEASE_CONFIG: 'release.json' };
		const run = spawnSync('bash', ['-euc', buildStep(lane)], {
			cwd: tree,
			encoding: 'utf8',
			env: { ...process.env, ...names, SHELL_BUILD_DIR: '', TOLD: told, PATH: `${bin}${delimiter}${process.env['PATH'] ?? ''}` }
		});
		expect(run.status, run.stderr).toBe(0);
		expect(readFileSync(served, 'utf8')).toBe('the served page\n');

		const args = readFileSync(told, 'utf8').split('\n');
		const pages = args.flatMap((arg) => {
			if (args[args.indexOf(arg) - 1] !== '--config' || !arg.startsWith('{')) return [];
			const { build } = JSON.parse(arg) as { build?: { frontendDist?: string } };
			return build?.frontendDist ?? [];
		});
		expect(pages).toHaveLength(1);
		const bundled = resolve(tree, 'shell/src-tauri', pages[0] ?? '');
		expect(existsSync(join(bundled, 'index.html'))).toBe(true);
	});

	test('git, the linter and the type check skip the folder it builds in', () => {
		const ignored = spawnSync('git', ['check-ignore', '-q', 'build-app/index.html'], { cwd: shellRoot });
		expect(ignored.status).toBe(0);
		expect(readFileSync(join(shellRoot, 'eslint.config.js'), 'utf8')).toContain("'build-app/'");
		expect(readFileSync(join(shellRoot, 'tsconfig.json'), 'utf8')).toContain('"build-app"');
	});
});
