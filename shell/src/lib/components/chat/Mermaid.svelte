<script lang="ts">
	/**
	 * The Mermaid island (round 18): one fence, one diagram.
	 *
	 * ## SECURITY
	 * mermaid is initialized ONCE with `securityLevel: 'strict'` (the
	 * library's default and the shell's requirement: scripts and event
	 * handlers are stripped). HTML labels stay ON under strict: a label's
	 * markup reaches the DOM after DOMPurify, which keeps bold text and
	 * would also keep an outside image. So nothing that loads may stay, in
	 * two steps. While mermaid draws, `dompurifyConfig` takes what loads
	 * out of every label; `secure` lists the settings a diagram's own
	 * `%%{init}%%` cannot change (mermaid adds them to its own list). Then
	 * the finished SVG is parsed inert and loses every address and CSS url
	 * that is not a `#fragment` or `data:`, and that tree is mounted
	 * through a `use:` action — the ONE documented exception to the shell's
	 * no-raw-HTML posture, because mermaid's output is an SVG string by
	 * contract. An image shape and a class's CSS url are still asked for
	 * while mermaid draws; there the page policy is what refuses them.
	 *
	 * ## ERRORS
	 * A syntax error renders a named error block with the message AND the
	 * original source in a collapsed details element — the source is
	 * preserved (copyable, fixable), never swallowed, and never a silent
	 * empty box.
	 *
	 * ## LENGTH
	 * A text over `MAX_SOURCE` characters is refused before mermaid sees it.
	 * mermaid has the same limit, but reads the YAML header first, whatever
	 * its length. What that reader may take for one key is bounded by
	 * `patches/mermaid@12.3.0.patch` (GHSA-2xrw-5p2q-h55j).
	 *
	 * ## STREAMING
	 * The parent passes `streaming: true` while the turn is still growing;
	 * this component renders the "diagram pending" placeholder then, never
	 * a premature (half-source) render.
	 */
	import { m } from '$paraglide/messages.js';
	import { reasonOf } from '#lib/reason.js';

	type MermaidApi = typeof import('mermaid').default;

	let { source, streaming = false }: { source: string; streaming?: boolean } = $props();

	let svgHtml = $state<string | null>(null);
	let errorText = $state<string | null>(null);
	let renderSeq = 0;
	const MAX_SOURCE = 50_000;

	// One initialization for the module: strict is mermaid's DEFAULT and the
	// shell's requirement; startOnLoad:false because the shell renders
	// explicitly (SPA — no onload scan).
	let mermaidApi: MermaidApi | null = null;
	async function ensureInit(): Promise<MermaidApi> {
		if (mermaidApi === null) {
			// The dynamic import: mermaid is ~1.2 MB gzipped of diagram
			// grammars — the whale stays OUT of the initial bundle and loads
			// only when a fence actually declares itself a diagram.
			mermaidApi = (await import('mermaid')).default;
			mermaidApi.initialize({
				startOnLoad: false,
				securityLevel: 'strict',
				secure: ['dompurifyConfig', 'themeCSS', 'fontFamily', 'altFontFamily'],
				dompurifyConfig: {
					FORBID_TAGS: ['style', 'img', 'image', 'feimage'],
					FORBID_ATTR: ['style', 'src', 'srcset', 'poster', 'background']
				}
			});
		}
		return mermaidApi;
	}

	async function renderDiagram(src: string, seq: number): Promise<void> {
		const mermaid = await ensureInit();
		try {
			// parse() validates WITHOUT rendering — a syntax error becomes a
			// named error block before any DOM mutation.
			await mermaid.parse(src);
			const { svg } = await mermaid.render(`mmd-${seq}`, src);
			if (seq !== renderSeq) return; // a newer source superseded this render
			svgHtml = svg;
			errorText = null;
		} catch (err) {
			if (seq !== renderSeq) return;
			svgHtml = null;
			errorText = reasonOf(err);
		}
	}

	$effect(() => {
		const src = source;
		renderSeq += 1;
		const seq = renderSeq;
		if (streaming) {
			svgHtml = null;
			errorText = null;
			return;
		}
		if (src.length > MAX_SOURCE) {
			svgHtml = null;
			errorText = m['chat.diagram.too_long']();
			return;
		}
		void renderDiagram(src, seq);
	});
</script>

{#if streaming}
	<div
		class="rounded-lg border border-border/60 bg-surface-2/50 p-3 text-xs text-muted-foreground"
		data-testid="mermaid-pending"
	>
		{m['chat.diagram.pending']()}
	</div>
{:else if svgHtml !== null}
	<div
		class="mermaid-island overflow-x-auto rounded-lg border border-border/60 bg-white p-2 dark:bg-surface-2/40"
		data-testid="mermaid-render"
		use:mountDiagram={svgHtml}
	>
	</div>
{:else if errorText !== null}
	<div
		class="grid gap-2 rounded-lg border border-destructive/50 bg-destructive/5 p-3 text-sm"
		data-testid="mermaid-error"
	>
		<p class="font-semibold text-destructive">{m['chat.diagram.failed']()}</p>
		<p class="text-xs text-muted-foreground">{errorText}</p>
		<details>
			<summary class="cursor-pointer text-xs text-muted-foreground">{m['chat.diagram.source']()}</summary>
			<pre class="overflow-x-auto whitespace-pre-wrap text-xs">{source}</pre>
		</details>
	</div>
{/if}

<script module lang="ts">
	const LOADING_ATTRIBUTES = new Set(['href', 'src', 'srcset', 'poster', 'background']);
	const INSIDE_ADDRESS = /^\s*(?:#|data:)\S*\s*$/i;
	const OUTSIDE_CSS = /^(?=.*\\).*\(|(?:url|src)\((?!\s*(?:["']\s*)?(?:#|data:))|image-set\(|@import/is;

	function insideCss(css: string): string {
		return css.replace(/[^;{}]+/g, (part) => (OUTSIDE_CSS.test(part) ? '' : part));
	}

	function withoutOutside(svg: string): DocumentFragment {
		const template = document.createElement('template');
		template.innerHTML = svg;
		for (const element of template.content.querySelectorAll('*')) {
			if (element.localName === 'style') element.textContent = insideCss(element.textContent ?? '');
			for (const attribute of [...element.attributes]) {
				if (!LOADING_ATTRIBUTES.has(attribute.localName)) {
					attribute.value = insideCss(attribute.value);
				} else if (element.localName !== 'a' && !INSIDE_ADDRESS.test(attribute.value)) {
					element.removeAttributeNode(attribute);
				}
			}
		}
		return template.content;
	}

	function mountDiagram(node: HTMLElement, svg: string) {
		const update = (next: string) => node.replaceChildren(withoutOutside(next));
		update(svg);
		return { update };
	}
</script>
