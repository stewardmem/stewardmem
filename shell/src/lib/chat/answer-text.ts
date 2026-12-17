/**
 * A rendered answer, as text for other places: rich text for the clipboard
 * and plain sentences for the voice. Read from the page rather than from the
 * Markdown, so both carry what the reader sees.
 */

/** The answer without the app's own controls: a link's host label and its
 * confirm sheet, and drawings that mean nothing as text. */
function copyOf(root: HTMLElement): HTMLElement {
	const copy = root.cloneNode(true) as HTMLElement;
	for (const el of copy.querySelectorAll('.chat-link-host, .chat-link-confirm, svg')) el.remove();
	return copy;
}

/** HTML another app can paste: the structure and the links, none of the app's
 * classes or styles. The font is named because a paste without one lands in
 * Times. */
export function richText(root: HTMLElement): string {
	const copy = copyOf(root);
	for (const link of copy.querySelectorAll('button.chat-link')) {
		const anchor = document.createElement('a');
		anchor.setAttribute('href', link.getAttribute('title') ?? '');
		anchor.append(...link.childNodes);
		link.replaceWith(anchor);
	}
	for (const el of copy.querySelectorAll('*')) {
		for (const { name } of [...el.attributes]) if (name !== 'href') el.removeAttribute(name);
	}
	const body = copy.innerHTML.replace(/<!--[\s\S]*?-->/g, '').trim();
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
