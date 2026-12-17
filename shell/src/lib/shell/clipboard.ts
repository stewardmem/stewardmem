import { native } from './native.js';

/** Copy through the system clipboard, rich and plain; in a browser, through
 * the web clipboard. `false` when neither took it. */
export async function copyText(text: string, html: string | null): Promise<boolean> {
	if (await native<boolean>('copy_text', { text, html })) return true;
	try {
		if (html === null) {
			await navigator.clipboard.writeText(text);
		} else {
			await navigator.clipboard.write([
				new ClipboardItem({
					'text/plain': new Blob([text], { type: 'text/plain' }),
					'text/html': new Blob([html], { type: 'text/html' })
				})
			]);
		}
		return true;
	} catch {
		return false;
	}
}
