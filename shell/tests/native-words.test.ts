import { execFileSync, spawnSync } from 'node:child_process';
import { cpSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, join } from 'node:path';
import { afterAll, beforeAll, describe, expect, test, vi } from 'vitest';
import { kernelRoot, shellRoot } from './fixtures';
import {
	placeAnswers,
	siriFailures,
	stage,
	trainingFailures,
	trainPhrases,
	verifyFailures,
	wordFailures
} from '../scripts/native.mjs';

vi.setConfig({ testTimeout: 60_000, hookTimeout: 60_000 });

type Catalog = { strings: Record<string, { localizations: Record<string, { stringUnit: { value: string } }> }> };

const root = mkdtempSync(join(tmpdir(), 'native-words-'));
afterAll(() => rmSync(root, { recursive: true, force: true }));
const fresh = (name: string): string => mkdtempSync(join(root, `${name}-`));

const kit = join(kernelRoot, 'shell-macos');
const LANGUAGES = readdirSync(join(shellRoot, 'src/lib/i18n')).map((file) => basename(file, '.json'));
const catalog = JSON.parse(readFileSync(join(kit, 'Localizable.xcstrings'), 'utf8')) as Catalog;

test('every translation is there in each language of the app and keeps what is filled in', () => {
	const slots = (text: string) =>
		(text.match(/%(?:\d\$)?@|\$\{\w+\}/g) ?? []).map((slot) => slot.replace(/\d\$/, '')).sort();
	for (const [key, { localizations }] of Object.entries(catalog.strings)) {
		expect(['en', ...Object.keys(localizations)].sort(), key).toEqual([...LANGUAGES].sort());
		for (const [language, { stringUnit }] of Object.entries(localizations)) {
			expect(slots(stringUnit.value), `${language}: ${key}`).toEqual(slots(key));
		}
	}
});

const mac =
	process.platform === 'darwin' && spawnSync('xcrun', ['--find', 'appintentsmetadataprocessor']).status === 0;

describe.runIf(mac)('the words of Shortcuts and Siri', () => {
	const sdkVersion = '27.2';
	const binaries = join(root, 'staged');
	const out = join(binaries, 'native/out');
	beforeAll(() => {
		stage({ binaries, sdkVersion });
	});

	const said = (language: string) => {
		const path = join(out, `${language}.lproj/Localizable.strings`);
		return JSON.parse(execFileSync('plutil', ['-convert', 'json', '-o', '-', path], { encoding: 'utf8' })) as Record<string, string>;
	};

	test('are staged in five languages for every title, question, answer and refusal', () => {
		const english = Object.keys(said('en')).sort();
		expect(english).toEqual(Object.keys(catalog.strings).sort());
		for (const [language, ...words] of [
			['de', 'Notiz finden', 'Worum geht es in der Notiz?', 'Es gibt nichts zu speichern.'],
			['es', 'Buscar nota', '¿De qué trata la nota?', 'No hay nada que guardar.'],
			['fr', 'Trouver une note', 'De quoi parle la note ?', 'Il n’y a rien à enregistrer.'],
			['nl', 'Zoek notitie', 'Waar gaat de notitie over?', 'Er is niets om te bewaren.']
		] as const) {
			const told = said(language);
			expect(Object.keys(told).sort(), language).toEqual(english);
			expect([told['Find Note'], told['What is the note about?'], told['There is nothing to save.']]).toEqual(words);
		}
		expect(verifyFailures({ binaries, sdkVersion })).toEqual([]);
	});

	test('name every value an action needs in its sentence, or Spotlight leaves the action out', () => {
		type Action = {
			assistantDefinedSchemas?: unknown[];
			parameters: { name: string; isOptional: boolean }[];
			actionConfiguration?: { actionSummary: { wrapper: { summaryString: { parameterIdentifiers: string[] } } } };
		};
		const path = join(out, 'Metadata.appintents/extract.actionsdata');
		const { actions } = JSON.parse(readFileSync(path, 'utf8')) as { actions: Record<string, Action> };
		const own = Object.entries(actions).filter(([, action]) => !action.assistantDefinedSchemas?.length);
		expect(own.map(([name]) => name).sort()).toEqual(['FindNoteIntent', 'OpenAppIntent', 'OpenRecordIntent', 'SaveNoteIntent']);
		for (const [name, { parameters, actionConfiguration }] of own) {
			const needed = parameters.filter(({ isOptional }) => !isOptional).map((parameter) => parameter.name);
			expect(actionConfiguration?.actionSummary.wrapper.summaryString.parameterIdentifiers ?? [], name).toEqual(needed);
		}
	});

	test('do not verify when the record was made without a language', () => {
		const short = fresh('short');
		cpSync(binaries, short, { recursive: true });
		rmSync(join(short, 'native/out/nl.lproj'), { recursive: true });
		const path = join(short, 'NATIVE_PROVENANCE.json');
		const record = JSON.parse(readFileSync(path, 'utf8')) as { artifacts: Record<string, string> };
		const kept = Object.entries(record.artifacts).filter(([name]) => !name.startsWith('out/nl.lproj/'));
		writeFileSync(path, JSON.stringify({ ...record, artifacts: Object.fromEntries(kept) }));
		const told = verifyFailures({ binaries: short, sdkVersion });
		expect(told).toHaveLength(2);
		expect(told[0]).toMatch(/^native_words_missing: nl has no "[^"]+" and 2 more in AppShortcuts\.strings$/);
		expect(told[1]).toMatch(/^native_words_missing: nl has no "[^"]+" and \d+ more in Localizable\.strings$/);
		expect(wordFailures(join(short, 'native/out'))).toEqual(told);
	});

	test('are trained for the edition they are placed in, so a phrase need not be said to the letter', () => {
		const report = JSON.stringify({ summary: { findingCount: 0 } });
		const clean = () => ({ status: 0, signal: null, stdout: report, stderr: '', error: undefined });
		for (const [id, other] of [
			['com.stewardmem.shell', 'com.stewardmem.shell.mas'],
			['com.stewardmem.shell.mas', 'com.stewardmem.shell']
		] as const) {
			const app = join(fresh('app'), 'StewardMem.app');
			const named = (as: string) => {
				const plist = join(app, 'Contents/Info.plist');
				writeFileSync(plist, JSON.stringify({ CFBundleIdentifier: as, CFBundleName: 'StewardMem' }));
				execFileSync('plutil', ['-convert', 'xml1', plist]);
			};
			mkdirSync(join(app, 'Contents'), { recursive: true });
			named(id);
			placeAnswers({ app, binaries });
			expect(trainingFailures(app)).toEqual([
				...LANGUAGES.map((language) => `native_phrases_untrained: ${language}`),
				`native_phrases_untrained: not for ${id}`
			]);
			trainPhrases(app);
			expect(trainingFailures(app)).toEqual([]);
			expect(siriFailures(app, clean)).toEqual([]);
			named(other);
			expect(trainingFailures(app)).toEqual([`native_phrases_untrained: not for ${other}`]);
			named(id);
			rmSync(join(app, 'Contents/Resources/fr.lproj/nlu.appintents'), { recursive: true });
			expect(trainingFailures(app)).toEqual(['native_phrases_untrained: fr']);
		}
		const lane = readFileSync(join(shellRoot, 'scripts/extension.mjs'), 'utf8');
		expect(lane.indexOf('trainPhrases(app)')).toBeGreaterThan(lane.indexOf('placeAnswers({ app })'));
	});

	test('stop the stage when the source asks for one that no catalog has, or a language lacks one', () => {
		const from = fresh('package');
		for (const name of ['Sources', 'AppShortcuts.xcstrings']) cpSync(join(kit, name), join(from, name), { recursive: true });
		const bent = structuredClone(catalog);
		delete bent.strings['Saved for your review.'];
		delete bent.strings['Find my note about ${about}'];
		delete bent.strings['Record']?.localizations['fr'];
		writeFileSync(join(from, 'Localizable.xcstrings'), JSON.stringify(bent));
		const staged = () => stage({ sources: join(from, 'Sources'), binaries: fresh('refused'), sdkVersion });
		expect(staged).toThrow(/^native_words_missing: de has no "Find my note about \$\{about\}" and 1 more in .*; fr has no "[^"]+" and 2 more in/);
	});
});
