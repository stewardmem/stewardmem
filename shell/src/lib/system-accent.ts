/**
 * The user's macOS accent colour. WebKit answers a page's `AccentColor` with
 * the default blue whatever the user chose, so the core reads AppKit and this
 * module hands the answer to the stylesheet as three custom properties. With
 * no answer (a browser, another OS, an older core) the stylesheet's own
 * fallbacks stand.
 */
type Rgb = [number, number, number];

interface SystemAccent {
	accent: Rgb;
	selection: Rgb;
}

/** Black or white ink, whichever contrasts more with the fill (WCAG 2.x). */
export function inkFor(fill: Rgb): '#000000' | '#ffffff' {
	const [r, g, b] = fill.map((c) => {
		const s = c / 255;
		return s <= 0.04045 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
	}) as Rgb;
	const luminance = 0.2126 * r + 0.7152 * g + 0.0722 * b;
	return 1.05 / (luminance + 0.05) >= (luminance + 0.05) / 0.05 ? '#ffffff' : '#000000';
}

export async function applySystemAccent(): Promise<void> {
	if (typeof window === 'undefined' || !('__TAURI_INTERNALS__' in window)) return;
	try {
		const { invoke } = await import('@tauri-apps/api/core');
		const answer = await invoke<SystemAccent | null>('system_accent');
		if (!answer) return;
		const style = document.documentElement.style;
		style.setProperty('--system-accent', `rgb(${answer.accent.join(' ')})`);
		style.setProperty('--system-selection', `rgb(${answer.selection.join(' ')})`);
		style.setProperty('--system-selection-ink', inkFor(answer.selection));
	} catch {
		// An older core: the stylesheet's fallback accent stands.
	}
}
