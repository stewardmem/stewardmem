/**
 * A rendered answer, as text for other places: rich text for the clipboard
 * and plain sentences for the voice. Read from the page rather than from the
 * Markdown, so both carry what the reader sees.
 */

/** The answer without the app's own controls: a link's host label and its
 * confirm sheet, drawings that mean nothing as text, and the framework's
 * comment markers. */
function copyOf(root: HTMLElement): HTMLElement {
	const copy = root.cloneNode(true) as HTMLElement;
	for (const el of copy.querySelectorAll('.chat-link-host, .chat-link-confirm, svg')) el.remove();
	const comments = document.createTreeWalker(copy, NodeFilter.SHOW_COMMENT);
	const found: Node[] = [];
	while (comments.nextNode()) found.push(comments.currentNode);
	for (const comment of found) comment.parentNode?.removeChild(comment);
	return copy;
}

/** The schemes a pasted link may keep; anything else pastes as its words. */
const PASTE_SCHEMES = new Set(['http:', 'https:', 'mailto:']);

/** `address` as a link another app may open, or `null`. */
function pasteable(address: string | null): string | null {
	if (address === null) return null;
	try {
		const url = new URL(address);
		return PASTE_SCHEMES.has(url.protocol) ? url.href : null;
	} catch {
		return null;
	}
}

/** A partly grounded answer is drawn sentence by sentence, each in a block of
 * its own. Pasted as such, every sentence would start a new line, so the
 * sentences become one paragraph again. */
function joinSentences(copy: HTMLElement): void {
	const sentences = [...copy.querySelectorAll('[data-testid="chat-sentence"]')];
	const first = sentences[0];
	if (first === undefined || sentences.some((one) => one.querySelector('ul, ol, table, pre, h1, h2, h3, h4, h5, h6, blockquote'))) return;
	const joined = document.createElement('p');
	first.before(joined);
	for (const sentence of sentences) {
		for (const part of sentence.querySelectorAll('p')) {
			if (joined.hasChildNodes()) joined.append(' ');
			joined.append(...part.childNodes);
		}
		sentence.remove();
	}
}

/** HTML another app can paste: the structure and the links, none of the app's
 * classes or styles. The font is named because a paste without one lands in
 * Times. */
export function richText(root: HTMLElement): string {
	const copy = copyOf(root);
	joinSentences(copy);
	for (const link of copy.querySelectorAll('button.chat-link')) {
		const href = pasteable(link.getAttribute('title'));
		if (href === null) {
			link.replaceWith(...link.childNodes);
			continue;
		}
		const anchor = document.createElement('a');
		anchor.href = href;
		anchor.append(...link.childNodes);
		link.replaceWith(anchor);
	}
	for (const el of copy.querySelectorAll('*')) {
		for (const { name } of [...el.attributes]) if (name !== 'href') el.removeAttribute(name);
	}
	const body = copy.innerHTML.trim();
	return `<meta charset="utf-8"><div style="font-family:-apple-system,Helvetica,sans-serif">${body}</div>`;
}

/** What the voice reads: one line per block, so it pauses between them, and
 * no code listings. */
export function spokenText(root: HTMLElement): string {
	const copy = copyOf(root);
	for (const code of copy.querySelectorAll('pre')) code.remove();
	for (const cell of copy.querySelectorAll('td, th')) cell.append(', ');
	for (const block of copy.querySelectorAll('p, li, h1, h2, h3, h4, h5, h6, tr, blockquote')) {
		block.append('\n');
	}
	return (copy.textContent ?? '').replace(/\s*\n\s*/g, '\n').trim();
}
