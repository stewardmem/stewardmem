#!/usr/bin/env node
// @ts-nocheck
import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { basename, dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';
import { must, Refusal } from './native.mjs';
import { machoArchs, REPO_ROOT } from './sidecar.mjs';

const TABLE = JSON.parse(
	readFileSync(join(REPO_ROOT, 'shell/src-tauri/privacy/required-reason-symbols.json'), 'utf8')
);
const USAGE = 'usage: node shell/scripts/privacy-manifest.mjs scan --bundle <app>';

const short = (category) => category.replace('NSPrivacyAccessedAPICategory', '');
const lines = (command, args) => must(command, args).split(/\r?\n/).map((line) => line.trim());

function programsIn(app) {
	if (!existsSync(app)) return [];
	return readdirSync(app, { recursive: true, withFileTypes: true })
		.filter((entry) => entry.isFile())
		.map((entry) => join(entry.parentPath, entry.name))
		.filter((path) => machoArchs(path).length > 0)
		.sort();
}

function bundleOf(program, app) {
	let folder = dirname(program);
	while (folder !== app && !/\.(app|appex|framework|xpc)$/.test(folder)) folder = dirname(folder);
	return folder;
}

function usesOf(program) {
	const imported = new Set(lines('nm', ['-u', program]).filter(Boolean));
	if (imported.size === 0) {
		throw new Refusal('privacy_manifest_unreadable', `${basename(program)} names no import at all`);
	}
	const written = new Set(lines('strings', ['-a', program]));
	const uses = new Map();
	for (const { category, apis } of TABLE.categories) {
		for (const { api, imports = [], strings = [] } of apis) {
			if (imports.some((name) => imported.has(name)) || strings.some((name) => written.has(name))) {
				uses.set(api, [...(uses.get(api) ?? []), category]);
			}
		}
	}
	return uses;
}

function declaredIn(bundle) {
	const path = join(bundle, 'Contents', 'Resources', 'PrivacyInfo.xcprivacy');
	if (!existsSync(path)) return new Map();
	const text = readFileSync(path, 'utf8');
	const rows = [
		...text.matchAll(
			/<key>NSPrivacyAccessedAPIType<\/key>\s*<string>(\w+)<\/string>\s*<key>NSPrivacyAccessedAPITypeReasons<\/key>\s*<array>([^]*?)<\/array>/g
		)
	];
	const named = text.split('<key>NSPrivacyAccessedAPIType</key>').length - 1;
	if (!text.includes('<key>NSPrivacyAccessedAPITypes</key>') || rows.length !== named) {
		throw new Refusal('privacy_manifest_unreadable', `${basename(bundle)}: ${path}`);
	}
	return new Map(
		rows.map(([, category, reasons]) => [
			category,
			[...reasons.matchAll(/<string>([^<]*)<\/string>/g)].map(([, reason]) => reason)
		])
	);
}

const excuseFor = (program, api) =>
	TABLE.known.find((row) => row.process === basename(program) && row.api === api);

function judge(bundle, programs) {
	const declared = declaredIn(bundle);
	const name = basename(bundle);
	const used = new Set();
	const failures = [];
	for (const [program, uses] of programs) {
		for (const [api, categories] of uses) {
			if (excuseFor(program, api)) continue;
			for (const category of categories) used.add(category);
			if (!categories.some((category) => declared.has(category))) {
				failures.push(
					`privacy_manifest_undeclared: ${name}: ${basename(program)} uses ${api} (${categories.map(short).join(' or ')})`
				);
			}
		}
	}
	for (const [category, reasons] of declared) {
		if (!used.has(category)) {
			failures.push(`privacy_manifest_unused: ${name} declares ${short(category)}, and no program in it uses that`);
		}
		const given = TABLE.categories.find((row) => row.category === category)?.reasons ?? [];
		const unknown = reasons.filter((reason) => !given.includes(reason));
		if (reasons.length === 0 || unknown.length > 0) {
			failures.push(
				`privacy_manifest_reason_unknown: ${name} declares ${short(category)} with ${unknown.join(', ') || 'no reason'}; Apple gives ${given.join(', ') || 'none'}`
			);
		}
	}
	console.log(`${name} declares ${[...declared.keys()].map(short).sort().join(', ') || 'nothing'}`);
	return failures;
}

function scan(app) {
	const programs = programsIn(app).map((program) => [program, usesOf(program)]);
	if (programs.length === 0) throw new Refusal('privacy_manifest_no_binaries', `no program in ${app}`);
	const bundles = Map.groupBy(programs, ([program]) => bundleOf(program, app));
	const failures = [...bundles].flatMap(([bundle, held]) => judge(bundle, held));
	for (const { process: name, api, why } of TABLE.known) {
		const held = programs.filter(([program]) => basename(program) === name);
		if (held.some(([, uses]) => uses.has(api))) {
			console.log(`known: ${name} names ${api} and needs no reason: ${why}`);
		} else if (held.length > 0) {
			failures.push(`privacy_manifest_unused: ${name} no longer names ${api}, which the table still excuses`);
		}
	}
	return failures;
}

function main([command, ...rest]) {
	const { values } = parseArgs({ args: rest, options: { bundle: { type: 'string' } } });
	if (command !== 'scan' || !values.bundle) {
		console.error(USAGE);
		process.exit(2);
	}
	const failures = scan(resolve(values.bundle));
	for (const failure of failures) console.error(`FAIL ${failure}`);
	if (failures.length > 0) process.exit(1);
	console.log('ok: every privacy manifest matches the programs of its bundle');
}

if (process.argv[1] !== undefined && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
	try {
		main(process.argv.slice(2));
	} catch (error) {
		console.error(`FAIL ${error instanceof Error ? error.message : String(error)}`);
		process.exit(1);
	}
}
