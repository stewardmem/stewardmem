/**
 * Apple's own icons. SF Symbols have no CSS or font a page can name, so the
 * core draws each one once with AppKit and hands it over as an alpha mask;
 * `SystemIcon.svelte` paints the mask in the text colour. With no answer (a
 * browser, another OS, an older core) every icon keeps its drawn fallback.
 */
import { native } from '#lib/shell/native.js';

export interface SystemSymbol {
	/** The symbol's size in ems of the font it sits beside. */
	width: number;
	height: number;
	/** A base64 TIFF; only its alpha channel is used. */
	data: string;
}

let symbols = $state.raw<Readonly<Record<string, SystemSymbol>>>({});

export function systemSymbol(name: string): SystemSymbol | undefined {
	return symbols[name];
}

export async function loadSystemSymbols(names: readonly string[]): Promise<void> {
	symbols = (await native<Record<string, SystemSymbol>>('system_symbols', { names })) ?? {};
}
