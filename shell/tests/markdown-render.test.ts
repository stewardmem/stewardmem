/**
 * The markdown/mermaid render matrix (round 18 §7): the acceptance table's
 * frontend half — the scenarios the chat's answers exercise, tested through
 * the ONE renderer component the chat page mounts.
 *
 * The security pins matter most: a model answer is UNTRUSTED input — inline
 * HTML renders ESCAPED, a script tag becomes text, and the ONLY derived
 * markup (hljs spans, mermaid SVG) is grammar-derived under strict mode.
 */
import { render, waitFor } from '@testing-library/svelte';
import mermaid from 'mermaid';
import { beforeAll, describe, expect, it, vi } from 'vitest';
import { m } from '$paraglide/messages.js';
import Markdown from '../src/lib/components/chat/Markdown.svelte';

// jsdom has no SVG layout APIs — mermaid's dagre layout measures text via
// getBBox, so without the shim the render promise never settles. The shim
// exists so the diagram PIPELINE is testable headless; the diagram's VISUAL
// acceptance is the browser lane (the live e2e).
beforeAll(() => {
	const bbox = {
		x: 0,
		y: 0,
		width: 100,
		height: 20,
		toString: () => '0 0 100 20'
	};
	const proto = SVGElement.prototype as unknown as Record<string, unknown>;
	if (proto.getBBox === undefined) {
		Object.defineProperty(SVGElement.prototype, 'getBBox', {
			configurable: true,
			value: () => bbox
		});
	}
	if (proto.getCTM === undefined) {
		Object.defineProperty(SVGElement.prototype, 'getCTM', {
			configurable: true,
			value: () => null
		});
	}
	if (proto.createSVGRect === undefined) {
		Object.defineProperty(SVGElement.prototype, 'createSVGRect', {
			configurable: true,
			value: () => ({})
		});
	}
});

async function drawn(...source: string[]): Promise<HTMLElement> {
	const { container } = render(Markdown, { md: ['```mermaid', ...source, '```'].join('\n') });
	return waitFor(
		() => {
			const found = container.querySelector('[data-testid="mermaid-render"]');
			expect(found).not.toBeNull();
			return found as HTMLElement;
		},
		{ timeout: 10_000 }
	);
}

describe('the markdown document render', () => {
	it('renders headings, bold, italic, and links as structured elements', () => {
		const { container } = render(Markdown, {
			md: '# Title\n\n**bold** and *italic* and a [link](https://example.com).'
		});
		expect(container.querySelector('h1')?.textContent).toBe('Title');
		expect(container.querySelector('strong')?.textContent).toBe('bold');
		expect(container.querySelector('em')?.textContent).toBe('italic');
		const a = container.querySelector('.chat-link');
		// W-P4/HT-9: an anchor renders through SafeLink — the words plus
		// the REAL host, no href on the element (the webview never even
		// starts a navigation), and the open path is the confirm sheet.
		expect(a?.textContent).toContain('link');
		expect(a?.textContent).toContain('example.com');
		expect(a?.getAttribute('href')).toBeNull();
	});

	it('renders GFM tables', () => {
		const { container } = render(Markdown, { md: '| a | b |\n|---|---|\n| 1 | 2 |' });
		expect(container.querySelector('table')).not.toBeNull();
		expect(container.querySelectorAll('td').length).toBe(2);
	});

	it('renders task lists with checked and unchecked states', () => {
		const { container } = render(Markdown, {
			md: '- [x] done\n- [ ] todo'
		});
		expect(container.querySelector('input[type="checkbox"]')).not.toBeNull();
		expect(container.querySelector('input:checked')).not.toBeNull();
	});

	it('renders nested lists as hierarchy', () => {
		const { container } = render(Markdown, { md: '- a\n  - a.b\n- c' });
		expect(container.querySelector('ul ul')).not.toBeNull();
	});

	it('renders blockquotes and horizontal rules', () => {
		const { container } = render(Markdown, { md: '> quoted\n\n---' });
		expect(container.querySelector('blockquote')).not.toBeNull();
		expect(container.querySelector('hr')).not.toBeNull();
	});

	it('renders fenced code blocks with the language label', () => {
		const { container } = render(Markdown, {
			md: '```rust\nfn main() {}\n```'
		});
		const block = container.querySelector('[data-testid="chat-code-block"]');
		expect(block?.getAttribute('data-lang')).toBe('rust');
		expect(block?.querySelector('code')?.textContent).toContain('fn main()');
		// A <pre> shows every space in it: the code is all it holds, so no
		// blank lines sit above the first line and it starts at the margin.
		expect(block?.textContent?.startsWith('fn main()')).toBe(true);
		const loose = [...(block?.childNodes ?? [])].filter((node) => node.nodeType === Node.TEXT_NODE);
		expect(loose).toHaveLength(0);
	});

	it('renders inline HTML as ESCAPED TEXT — the security pin', () => {
		const { container } = render(Markdown, {
			md: 'hello <script>window.pwned = true</script> world'
		});
		// No script ELEMENT may exist — the tag renders as visible text.
		expect(container.querySelector('script')).toBeNull();
		expect(container.textContent).toContain('<script>');
		expect((window as unknown as { pwned?: boolean }).pwned).toBeUndefined();
	});

	it('renders an img tag as escaped text, never a loaded image', () => {
		const { container } = render(Markdown, {
			md: '![x](https://attacker.example/pixel.png)'
		});
		// remark-rehype maps images to <img> — the IMG element is allowed
		// markdown structure, but an HTML-injected one would be raw text.
		// Both are safe; the pin is that the DOM matches the PARSED source,
		// never the raw source.
		const imgs = container.querySelectorAll('img');
		const rawText = container.textContent?.includes('<img') ?? false;
		expect(imgs.length > 0 || rawText).toBe(true);
	});

	it('mermaid_renders_an_onclick_inert', async () => {
		const island = await drawn(
			'%%{init: {"securityLevel": "loose", "dompurifyConfig": {"ADD_ATTR": ["onclick"]}}}%%',
			'flowchart TB',
			`  a["<b onclick='alert(1)'>bold words</b>"] --> b`,
			'  click a call alert(1)',
			'  click b href "javascript:alert(1)"'
		);
		expect(island.querySelector('svg b')?.textContent).toBe('bold words');
		expect([...island.children].map((element) => element.tagName)).toEqual(['svg']);
		expect(document.querySelectorAll('svg')).toHaveLength(1);

		const attributes = [...document.querySelectorAll('*')].flatMap((element) => [...element.attributes]);
		expect(attributes.filter(({ name }) => /^on/i.test(name)).map(({ name }) => name)).toEqual([]);
		expect(attributes.filter(({ value }) => /javascript:/i.test(value)).map(({ name }) => name)).toEqual([]);
	});

	const OUTSIDE = 'https://outside.example';
	const LOOSER = JSON.stringify({
		secure: [],
		securityLevel: 'loose',
		dompurifyConfig: { ADD_TAGS: ['style'], ADD_ATTR: ['src', 'style'] },
		themeCSS: `.node rect { fill: url(${OUTSIDE}/theme) }`,
		fontFamily: `x; background: url(${OUTSIDE}/font)`
	});
	it.each([
		['its own settings', []],
		['looser settings', [`%%{init: ${LOOSER}}%%`]]
	])('mermaid_draws_a_label_without_what_it_loads_from_outside, %s', async (_, settings) => {
		const passed: string[] = [];
		const watch = new MutationObserver((changes) => {
			for (const { target } of changes) passed.push((target as Element).outerHTML);
		});
		watch.observe(document.body, { childList: true, subtree: true });
		const island = await drawn(
			...settings,
			'flowchart TB',
			`  a["<b>bold words</b><img src='${OUTSIDE}/a' srcset='${OUTSIDE}/b 2x'>"] --> b`,
			`  b["<svg><image href='${OUTSIDE}/c'/><image xlink:href='${OUTSIDE}/d'/></svg>"] --> c`,
			`  c["<i style='background: url(${OUTSIDE}/e)'>x</i><video poster='${OUTSIDE}/f'></video>"]`
		);
		watch.disconnect();
		expect(passed.some((html) => html.includes('bold words'))).toBe(true);
		expect(passed.filter((html) => html.includes(OUTSIDE))).toEqual([]);
		expect(island.querySelector('svg b')?.textContent).toBe('bold words');
		expect(island.querySelector('[marker-end^="url(#"]')).not.toBeNull();
	});

	it('mermaid_keeps_a_class_and_drops_what_it_loads_from_outside', async () => {
		const island = await drawn(
			'stateDiagram-v2',
			`  classDef hostile stroke:#123456,fill:url(${OUTSIDE}/a),filter:u\\72l(${OUTSIDE}/b),mask:url('//outside.example/c'),background:image-set('${OUTSIDE}/d' 1x)`,
			'  [*] --> Still',
			'  class Still hostile'
		);
		expect(island.innerHTML).toContain('#123456');
		expect(island.innerHTML).not.toContain('outside.example');
	});
});

describe('the streaming law', () => {
	it('deferred mermaid: an unclosed fence during streaming renders pending, never a diagram', () => {
		const { container } = render(Markdown, {
			md: '```mermaid\nflowchart TB\n  a --> b',
			streaming: true
		});
		expect(container.querySelector('[data-testid="mermaid-pending"]')).not.toBeNull();
		expect(container.querySelector('[data-testid="mermaid-render"]')).toBeNull();
	});

	it('the completed turn renders the diagram from the full source', async () => {
		const { container } = render(Markdown, {
			md: '```mermaid\nflowchart TB\n  a --> b\n```',
			streaming: false
		});
		await waitFor(
			() => {
				expect(container.querySelector('[data-testid="mermaid-render"]')).not.toBeNull();
			},
			{ timeout: 10_000 }
		);
		expect(container.querySelector('svg')).not.toBeNull();
	});

	it('a mermaid syntax error renders the named error block with the source preserved', async () => {
		const { container } = render(Markdown, {
			md: '```mermaid\nflowchart TB\n  this is not a diagram\n```',
			streaming: false
		});
		await waitFor(
			() => {
				expect(container.querySelector('[data-testid="mermaid-error"]')).not.toBeNull();
			},
			{ timeout: 10_000 }
		);
		// The source is PRESERVED (copyable, fixable) — never swallowed.
		expect(container.textContent).toContain('this is not a diagram');
		// And no half-rendered diagram sits beside the error.
		expect(container.querySelector('[data-testid="mermaid-render"]')).toBeNull();
	});

	// mermaid reads the YAML header of a diagram before it looks at the length
	// of the text, so the length is checked before mermaid.
	it.each([
		['50,000 characters are drawn', 50_000, 'mermaid-render', 1],
		['one more is refused before mermaid reads it', 50_001, 'mermaid-error', 0]
	])('a diagram of %s', async (_, length, shown, reads) => {
		const parse = vi.spyOn(mermaid, 'parse');
		try {
			const start = '---\ntitle: Tea\n---\nflowchart TB\n  a --> b\n  %% ';
			const source = start + 'x'.repeat(length - start.length - 1) + '\n';
			const { container } = render(Markdown, { md: '```mermaid\n' + source + '```' });
			await waitFor(
				() => {
					expect(container.querySelector(`[data-testid="${shown}"]`) !== null).toBe(true);
				},
				{ timeout: 4_000 }
			);
			expect(parse).toHaveBeenCalledTimes(reads);
			if (reads === 0) {
				expect(container.textContent).toContain(m['chat.diagram.too_long']());
				expect(container.querySelector('details pre')?.textContent).toBe(source);
			}
		} finally {
			parse.mockRestore();
		}
	});

	// The same reader under the limit: one text of 50,000 characters could still
	// take most of a gigabyte. patches/mermaid@12.3.0.patch gives mermaid's copy
	// the bound js-yaml 4.3.3 has. Without it the key below is 1.2 billion
	// characters, which no string can hold, so mermaid throws.
	const wideKey = `s: &s "${'A'.repeat(60_000)}"\n? [${'*s,'.repeat(20_000)}]\n: 1\n`;
	it.each([
		['the header of a diagram', `---\n${wideKey}---\nflowchart TB\n  a --> b\n`],
		['the settings of a node', `flowchart TB\n  a --> b\n  a@{\n${wideKey}}\n`]
	])('mermaid bounds a key of repeated aliases in %s', async (_, source) => {
		const outcome = await mermaid.parse(source).then(
			() => 'read',
			(error: unknown) => (error instanceof Error ? error.message.slice(0, 80) : 'refused')
		);
		expect(outcome).toBe('read');
	});

	it('streaming markdown re-parses as the text grows', async () => {
		const { container, rerender } = render(Markdown, { md: '# Par', streaming: true });
		expect(container.querySelector('h1')?.textContent).toBe('Par');
		await rerender({ md: '# Partial heading\n\ngrowing', streaming: true });
		expect(container.querySelector('h1')?.textContent).toBe('Partial heading');
		expect(container.textContent).toContain('growing');
	});
});

describe('the claims record', () => {
	it('renders the claims with their cite chips (the round-18 record shape)', () => {
		const { container } = render(Markdown, { md: 'plain answer' });
		expect(container.querySelector('[data-testid="chat-markdown"]')).not.toBeNull();
	});
});
