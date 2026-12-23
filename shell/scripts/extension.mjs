#!/usr/bin/env node
// @ts-nocheck
import {
	chmodSync,
	copyFileSync,
	existsSync,
	mkdirSync,
	readdirSync,
	rmSync,
	writeFileSync
} from 'node:fs';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';
import { must, placeAnswers, Refusal } from './native.mjs';
import { machoArchs, REPO_ROOT } from './sidecar.mjs';

const STAGED = join(REPO_ROOT, 'shell', 'src-tauri', 'binaries', 'extensions');
const ENTITLEMENTS = join(REPO_ROOT, 'shell', 'src-tauri', 'Entitlements-extension.plist');
const OURS = '.wrapped-by-extension-mjs';

const isExecutable = (path) => existsSync(path) && machoArchs(path).length > 0;

export function wrap({ executable, into, name, id, point, minimum, version, build, extra = {} }) {
	if (!isExecutable(executable)) throw new Refusal('extension_input_not_executable', executable);
	const appex = join(into, `${name}.appex`);
	const mark = join(into, `${name}${OURS}`);
	if (existsSync(appex) && !existsSync(mark)) throw new Refusal('extension_target_held', appex);
	rmSync(appex, { recursive: true, force: true });
	mkdirSync(join(appex, 'Contents', 'MacOS'), { recursive: true });
	mkdirSync(join(appex, 'Contents', 'Resources'));
	writeFileSync(mark, '');
	const binary = join(appex, 'Contents', 'MacOS', name);
	copyFileSync(executable, binary);
	chmodSync(binary, 0o755);
	const plist = join(appex, 'Contents', 'Info.plist');
	writeFileSync(
		plist,
		JSON.stringify({
			CFBundleExecutable: name,
			CFBundleIdentifier: id,
			CFBundleName: name,
			CFBundlePackageType: 'XPC!',
			CFBundleShortVersionString: version,
			CFBundleSupportedPlatforms: ['MacOSX'],
			CFBundleVersion: build,
			LSMinimumSystemVersion: minimum,
			NSExtension: { NSExtensionPointIdentifier: point },
			...extra
		})
	);
	must('plutil', ['-convert', 'xml1', plist]);
	return appex;
}

export function place({ app, sign, staged = STAGED }) {
	const found = existsSync(staged)
		? readdirSync(staged).filter((name) => name.endsWith('.appex')).sort()
		: [];
	for (const name of found) {
		const home = join(app, 'Contents', 'PlugIns');
		const placed = join(home, name);
		mkdirSync(home, { recursive: true });
		rmSync(placed, { recursive: true, force: true });
		must('ditto', ['--noextattr', '--noqtn', join(staged, name), placed]);
		must('codesign', [
			'--force', '--options', 'runtime', ...(sign === '-' ? [] : ['--timestamp']),
			'--entitlements', ENTITLEMENTS, '--sign', sign, placed
		]);
		must('codesign', ['--verify', '--strict', placed]);
	}
	return found;
}

function main([command, ...rest]) {
	const text = { type: 'string' };
	if (command === 'place') {
		const { values, positionals } = parseArgs({ args: rest, allowPositionals: true, options: { sign: text } });
		if (positionals.length === 1 && values.sign) {
			const app = resolve(positionals[0]);
			console.log(`for Siri, Shortcuts and Spotlight: ${placeAnswers({ app }).join(' ')}`);
			const placed = place({ app, sign: values.sign });
			console.log(`extensions placed: ${placed.join(' ') || 'none staged'}`);
			return;
		}
	}
	if (command === 'wrap') {
		const keys = ['name', 'id', 'point', 'minimum', 'version', 'build'];
		const { values, positionals } = parseArgs({
			args: rest,
			allowPositionals: true,
			options: Object.fromEntries(keys.map((key) => [key, text]))
		});
		if (positionals.length === 1 && keys.every((key) => values[key])) {
			mkdirSync(STAGED, { recursive: true });
			console.log(wrap({ executable: resolve(positionals[0]), into: STAGED, ...values }));
			return;
		}
	}
	console.error('usage: node shell/scripts/extension.mjs place <app> --sign <identity>|-');
	console.error('       node shell/scripts/extension.mjs wrap <executable> --name N --id ID --point P --minimum M --version V --build B');
	process.exit(2);
}

if (process.argv[1] !== undefined && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
	try {
		main(process.argv.slice(2));
	} catch (error) {
		console.error(`[extension] ${error instanceof Error ? error.message : String(error)}`);
		process.exit(1);
	}
}
