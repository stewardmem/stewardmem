import { spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterAll, beforeAll, expect, test, vi } from 'vitest';
import { shellRoot } from './fixtures';

const script = join(shellRoot, '..', 'scripts', 'witness-macos.sh');
const ADDRESS = '192.168.64.9';
const CLEAN = 'local  stewardmem-clean 50 GB 32 GB 11 hours ago stopped';
const listed = (state: string): string =>
	`Source Name Disk Size Accessed State\nlocal  stewardmem-27-3  50 GB 30 GB 9 hours ago  ${state}\n${CLEAN}\n`;

const STUBS = {
	tart: 'case "$1" in list) cat "$STUB/list" ;; ip) test -s "$STUB/ip" && cat "$STUB/ip" ;; esac',
	ssh: 'test -s "$STUB/version" || { echo "Permission denied (publickey)." >&2; exit 255; }; printf \'ProductName:\\t\\tmacOS\\nProductVersion:\\t\\t%s\\n\' "$(cat "$STUB/version")"',
	sleep: 'exit 0'
};

const root = mkdtempSync(join(tmpdir(), 'witness-'));
const bin = join(root, 'bin');
beforeAll(() => {
	mkdirSync(bin);
	for (const [name, body] of Object.entries(STUBS)) {
		const text = `#!/bin/sh\necho "${name} $*" >> "$STUB/calls"\n${body}\n`;
		writeFileSync(join(bin, name), text, { mode: 0o755 });
		expect(spawnSync(join(bin, name), { env: { STUB: root, PATH: '/usr/bin:/bin' } }).error).toBeUndefined();
	}
});
afterAll(() => rmSync(root, { recursive: true, force: true }));

function witness(args: string[], machine: { list?: string; ip?: string; version?: string } = {}) {
	const stub = mkdtempSync(join(root, 'case-'));
	const told = { list: listed('stopped'), ip: ADDRESS, version: '27.3', ...machine, calls: '' };
	for (const [name, text] of Object.entries(told)) writeFileSync(join(stub, name), text);
	const env = { STUB: stub, PATH: `${bin}:/usr/bin:/bin`, WITNESS_WAIT_SECONDS: '4' };
	const ran = spawnSync('/bin/bash', [script, ...args], { env, encoding: 'utf8' });
	const called = () => readFileSync(join(stub, 'calls'), 'utf8').split('\n').filter(Boolean);
	const calls = called();
	expect(calls.filter((call) => call.startsWith('tart exec') || call.includes('stewardmem-clean'))).toEqual([]);
	return { ...ran, calls, called, last: ran.stdout.trimEnd().split('\n').at(-1) };
}

test('a_stopped_witness_is_booted_and_its_address_printed', async () => {
	const ran = witness([]);
	expect(ran.status, ran.stderr).toBe(0);
	expect(ran.last).toBe(ADDRESS);
	await vi.waitFor(() => expect(ran.called()).toContain('tart run stewardmem-27-3 --no-graphics'));
	expect(ran.calls.some((call) => call.startsWith('ssh'))).toBe(false);
});

test('a_running_witness_is_not_booted_twice', () => {
	const ran = witness([], { list: listed('running') });
	expect(ran.status, ran.stderr).toBe(0);
	expect(ran.calls.some((call) => call.startsWith('tart run'))).toBe(false);
});

test('a_machine_without_the_witness_is_refused_and_nothing_else_is_booted', () => {
	const ran = witness([], { list: `${CLEAN}\n` });
	expect(ran.status).toBe(1);
	expect(ran.stderr).toContain('witness_missing');
	expect(ran.calls).toEqual(['tart list']);
});

test('an_address_or_a_login_that_never_comes_ends_the_wait', () => {
	for (const [args, machine] of [
		[[], { ip: '' }],
		[['check'], { version: '' }]
	] as const) {
		const ran = witness([...args], machine);
		expect(ran.status).toBe(1);
		expect(ran.stderr).toContain('witness_unreachable');
		expect(ran.calls.filter((call) => call === 'sleep 1')).toHaveLength(4);
		expect(ran.stderr.trim().split('\n')).toHaveLength(1);
	}
});

test('a_refused_login_says_what_ssh_said_and_how_to_grant_the_key', () => {
	const ran = witness(['check'], { version: '' });
	expect(ran.stderr).toContain('Permission denied (publickey).');
	expect(ran.stderr).toContain(`ssh-copy-id stewardmem@${ADDRESS}`);
});

test('check_accepts_27_3_and_later_and_ends_with_the_ssh_target', () => {
	for (const version of ['27.3', '27.3.1', '27.10', '28.0']) {
		const ran = witness(['check'], { version });
		expect(ran.status, `${version} ${ran.stderr}`).toBe(0);
		expect(ran.stdout).toContain(version);
		expect(ran.last).toBe(`stewardmem@${ADDRESS}`);
		expect(ran.calls).toContain(
			`ssh -o BatchMode=yes -o StrictHostKeyChecking=accept-new stewardmem@${ADDRESS} sw_vers`
		);
	}
});

test('check_refuses_an_older_or_unreadable_system', () => {
	for (const version of ['27.2.1', '26.9', '10.15', 'twenty', '27']) {
		const ran = witness(['check'], { version });
		expect(ran.status, version).toBe(1);
		expect(ran.stderr).toContain('witness_wrong_os');
		expect(ran.stdout).not.toContain('stewardmem@');
	}
});

test('stop_stops_the_witness_and_nothing_else', () => {
	const ran = witness(['stop']);
	expect(ran.status, ran.stderr).toBe(0);
	expect(ran.calls).toEqual(['tart stop stewardmem-27-3']);
});

test('any_other_argument_is_refused_before_anything_runs', () => {
	for (const args of [['mark;reboot'], ['Check'], [''], ['check', 'stewardmem-clean'], ['--help']]) {
		const ran = witness(args);
		expect(ran.status, args.join(' ')).toBe(1);
		expect(ran.stderr).toContain('witness_argument_invalid');
		expect(ran.calls).toEqual([]);
	}
});
