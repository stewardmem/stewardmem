import { readdirSync, readFileSync } from 'node:fs';
import { join, relative } from 'node:path';
import { afterEach, expect, test, vi } from 'vitest';
import { render, screen, waitFor } from '@testing-library/svelte';
import { parse } from 'svelte/compiler';
import { overwriteGetLocale } from '$paraglide/runtime.js';
import { validityOf } from '../src/lib/chat/provenance.js';
import type { Passage } from '../src/lib/api/recall.js';
import CodingRun from '../src/lib/components/chat/CodingRun.svelte';
import { shellRoot } from './fixtures';

const THE_SAME_IN_EVERY_LANGUAGE: Readonly<Record<string, string>> = {
	macOS: 'a product name',
	ID: 'one word in all five languages',
	min: 'the sign of a unit',
	ms: 'the sign of a unit',
	'http://127.0.0.1:8765': 'an address'
};

const SHOWN_ATTRIBUTE =
	/^(?:alt|title|placeholder|label|heading|description|summary|empty|hint|text|\w+Label|aria-(?:label|description|roledescription|valuetext|placeholder))$/;
const WORD = /\p{L}{2,}/u;

type Node = { type?: string; [key: string]: unknown };

function written(node: Node | null | undefined): string[] {
	switch (node?.type) {
		case 'Literal':
			return typeof node['value'] === 'string' ? [node['value']] : [];
		case 'TemplateLiteral':
			return [
				...(node['quasis'] as { value: { cooked: string } }[]).map((part) => part.value.cooked),
				...(node['expressions'] as Node[]).flatMap(written)
			];
		case 'ConditionalExpression':
			return [...written(node['consequent'] as Node), ...written(node['alternate'] as Node)];
		case 'LogicalExpression':
			return [...written(node['left'] as Node), ...written(node['right'] as Node)];
		case 'BinaryExpression':
			return node['operator'] === '+'
				? [...written(node['left'] as Node), ...written(node['right'] as Node)]
				: [];
		default:
			return [];
	}
}

function fixedTexts(source: string): string[] {
	const found: string[] = [];
	const walk = (value: unknown): void => {
		if (Array.isArray(value)) return value.forEach(walk);
		if (typeof value !== 'object' || value === null) return;
		const node = value as Node;
		if (node.type === 'StyleDirective') return;
		if (node.type === 'Attribute' && !SHOWN_ATTRIBUTE.test(String(node['name']))) return;
		if (node.type === 'Text') found.push(String(node['data']));
		if (node.type === 'ExpressionTag') found.push(...written(node['expression'] as Node));
		for (const [key, inner] of Object.entries(node)) {
			if (key !== 'loc' && key !== 'metadata') walk(inner);
		}
	};
	walk(parse(source, { modern: true }).fragment);
	return found.map((text) => text.trim().replace(/\s+/g, ' ')).filter((text) => WORD.test(text));
}

function pages(): string[] {
	return readdirSync(join(shellRoot, 'src'), { recursive: true, encoding: 'utf8' })
		.filter((name) => name.endsWith('.svelte'))
		.map((name) => join(shellRoot, 'src', name))
		.sort();
}

test('every_text_a_page_shows_comes_from_the_catalogs', () => {
	const files = pages();
	expect(files.length).toBeGreaterThan(60);
	const met = new Set<string>();
	const fixed: string[] = [];
	for (const file of files) {
		for (const text of fixedTexts(readFileSync(file, 'utf8'))) {
			if (text in THE_SAME_IN_EVERY_LANGUAGE) met.add(text);
			else fixed.push(`${relative(shellRoot, file)}: ${text}`);
		}
	}
	expect(fixed, 'put the text in the five catalogs of src/lib/i18n').toEqual([]);
	expect([...met].sort(), 'an exception no page needs').toEqual(
		Object.keys(THE_SAME_IN_EVERY_LANGUAGE).sort()
	);
});

test('the_check_sees_each_way_a_page_can_hold_a_fixed_text', () => {
	const planted = {
		'<p>Between tags</p>': ['Between tags'],
		'<button aria-label="Close it">×</button>': ['Close it'],
		'<Pane heading="A heading" closeLabel="Shut" />': ['A heading', 'Shut'],
		"<td>{row.held ? 'flagged' : '—'}</td>": ['flagged'],
		'<p title={`${count} rows`}></p>': ['rows'],
		"{#if open}{#each rows as row}<li>{row.name ?? 'none'}</li>{/each}{/if}": ['none'],
		'<Row>{#snippet cell()}<b>Bold words</b>{/snippet}</Row>': ['Bold words'],
		"<p>{'a ' + kind + ' of thing'}</p>": ['of thing']
	};
	for (const [source, texts] of Object.entries(planted)) expect(fixedTexts(source), source).toEqual(texts);
	for (const source of [
		"<p class=\"text-sm\" data-testid=\"a-row\">{m['a.key']()}</p>",
		"<p class={open ? 'wide open' : 'shut'} style:color=\"red\">{shown === 'all' ? 1 : 2}</p>",
		"<script>const kind = 'a sentence in a script';</script><input type=\"text\" value=\"fact\" />",
		'<!-- a comment is not shown --><p>·</p>'
	]) {
		expect(fixedTexts(source), source).toEqual([]);
	}
});

const passage = (valid_from: string | null, valid_to: string | null): Passage => ({
	id: 7,
	title: null,
	text: 'x',
	snippet: null,
	score: 1,
	domain: null,
	valid_from,
	valid_to,
	flagged: false,
	ingest_kind: null,
	memory_kind: null,
	authority: null,
	trust: null
});

afterEach(() => overwriteGetLocale(() => 'en'));

test('how_long_a_record_is_valid_is_said_in_the_language_of_the_page', () => {
	const now = Date.parse('2026-01-01T00:00:00Z');
	const windows: [string | null, string | null][] = [
		['2020', '2021'],
		[null, '2021'],
		['2020', '2030'],
		[null, '2030'],
		['2020', null],
		[null, null]
	];
	const said = () => windows.map(([from, to]) => validityOf(passage(from, to), now).summary);
	expect(said()).toEqual([
		'historical: was valid 2020 to 2021, not current',
		'historical: expired 2021, not current',
		'valid 2020 to 2030',
		'valid until 2030',
		'valid from 2020',
		'validity not stated by the kernel'
	]);
	overwriteGetLocale(() => 'nl');
	expect(said()).toEqual([
		'historisch: was geldig van 2020 tot 2021, nu niet meer',
		'historisch: verlopen op 2021, nu niet meer geldig',
		'geldig van 2020 tot 2030',
		'geldig tot 2030',
		'geldig vanaf 2020',
		'de kernel noemt geen geldigheid'
	]);
});

test('a_coding_run_that_ends_early_says_so_in_the_language_of_the_page', async () => {
	overwriteGetLocale(() => 'nl');
	vi.stubGlobal(
		'fetch',
		vi.fn(async () => new Response('', { status: 200, headers: { 'content-type': 'text/event-stream' } }))
	);
	render(CodingRun, {
		route: { path: 'coding', project: 'notes', objective: 'a title', message: '' },
		query: 'a title',
		approve: async () => ({ kind: 'malformed' }),
		reject: async () => ({ kind: 'rejected' }),
		answerFromMemory: () => {}
	});
	await waitFor(() =>
		expect(screen.getByTestId('chat-coding-failed').textContent?.trim()).toBe(
			'De run stopte: De antwoordstroom kon niet worden gelezen.'
		)
	);
	vi.unstubAllGlobals();
});
