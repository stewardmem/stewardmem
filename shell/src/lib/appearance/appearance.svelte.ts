/**
 * Appearance: light or dark, a colour theme, the fonts and the text size.
 *
 * Read once at launch and applied as inline custom properties on <html>, so
 * the stylesheet stays the one place that draws anything. Defaults apply
 * nothing at all. Light or dark is the app's own (`set_appearance`), so the
 * window, menus and pop-ups follow it and the page sees it as
 * `prefers-color-scheme`; the core restores it before the window shows.
 */
import { native } from '#lib/shell/native.js';
import { readTheme, tokens, type Palette, type Rgb, type Theme } from './theme.js';

export type Mode = 'auto' | 'light' | 'dark';
export const SIZES = [11, 12, 13, 14, 15, 16, 17, 18] as const;
/** Claude's desktop text size (2026-12-18); it was AppKit's 13 before. */
export const DEFAULT_SIZE = 14;
/** The size every save wrote before version 2, chosen or not. */
const OLD_DEFAULT_SIZE = 13;
/** The stored shape's version: 2 since the default moved to 14. */
const VERSION = 2;
const KEY = 'stewardmem.appearance';
/** An .itermcolors file is a few kilobytes; anything near this is not one. */
const MAX_FILE = 512 * 1024;

interface Stored {
	mode: Mode;
	/** The chosen theme's name; `null` is macOS's own colours. */
	theme: string | null;
	font: string | null;
	codeFont: string | null;
	size: number;
	themes: Theme[];
}

const DEFAULTS: Stored = { mode: 'auto', theme: null, font: null, codeFont: null, size: DEFAULT_SIZE, themes: [] };

const isRgb = (v: unknown): v is Rgb =>
	Array.isArray(v) && v.length === 3 && v.every((c) => typeof c === 'number' && Number.isFinite(c));
const isPalette = (v: unknown): v is Palette => {
	if (typeof v !== 'object' || v === null) return false;
	const p = v as Record<string, unknown>;
	return isRgb(p.bg) && isRgb(p.fg) && Array.isArray(p.ansi) && p.ansi.length === 16 && p.ansi.every(isRgb);
};
const isTheme = (v: unknown): v is Theme => {
	if (typeof v !== 'object' || v === null) return false;
	const t = v as Record<string, unknown>;
	return (
		typeof t.name === 'string' &&
		(t.light === undefined || isPalette(t.light)) &&
		(t.dark === undefined || isPalette(t.dark)) &&
		(t.light !== undefined || t.dark !== undefined)
	);
};
const name = (v: unknown): string | null => (typeof v === 'string' && v.length > 0 && v.length <= 128 ? v : null);

function load(): Stored {
	try {
		const raw: unknown = JSON.parse(window.localStorage.getItem(KEY) ?? '{}');
		if (typeof raw !== 'object' || raw === null) return { ...DEFAULTS };
		const s = raw as Record<string, unknown>;
		const themes = Array.isArray(s.themes) ? s.themes.filter(isTheme) : [];
		const theme = name(s.theme);
		const size = SIZES.includes(s.size as (typeof SIZES)[number]) ? (s.size as number) : DEFAULT_SIZE;
		return {
			mode: s.mode === 'light' || s.mode === 'dark' ? s.mode : 'auto',
			theme: theme !== null && themes.some((t) => t.name === theme) ? theme : null,
			font: name(s.font),
			codeFont: name(s.codeFont),
			// Before version 2 any save (a mode, a font) also wrote the old
			// default size, so a stored 13 then is no choice: it reads as today's.
			size: s.v !== VERSION && size === OLD_DEFAULT_SIZE ? DEFAULT_SIZE : size,
			themes
		};
	} catch {
		return { ...DEFAULTS };
	}
}

const state = $state<Stored>(typeof window === 'undefined' ? { ...DEFAULTS } : load());

function save(): void {
	try {
		window.localStorage.setItem(KEY, JSON.stringify({ ...state, v: VERSION }));
	} catch {
		// Storage is full or off: the choice holds until the app closes.
	}
}

export const appearance = {
	get mode(): Mode {
		return state.mode;
	},
	get theme(): string | null {
		return state.theme;
	},
	get themes(): readonly Theme[] {
		return state.themes;
	},
	get font(): string | null {
		return state.font;
	},
	get codeFont(): string | null {
		return state.codeFont;
	},
	get size(): number {
		return state.size;
	}
};

const root = () => document.documentElement;
const darkScheme = () => window.matchMedia('(prefers-color-scheme: dark)');
let applied: string[] = [];
let following = false;

function applyTheme(): void {
	for (const key of applied) root().style.removeProperty(key);
	applied = [];
	const theme = state.themes.find((t) => t.name === state.theme);
	if (!theme) {
		if (following) darkScheme().removeEventListener('change', applyTheme);
		following = false;
		return;
	}
	// Light or dark changes with the system in Auto; the theme follows.
	if (!following) {
		darkScheme().addEventListener('change', applyTheme);
		following = true;
	}
	const palette = darkScheme().matches ? theme.dark : theme.light;
	if (!palette) return;
	for (const [key, value] of Object.entries(tokens(palette))) {
		root().style.setProperty(key, value);
		applied.push(key);
	}
}

/** A family name as a CSS string, then the fallback. */
const family = (font: string | null, fallback: string): string =>
	font === null ? '' : `"${font.replace(/["\\]/g, '\\$&')}", ${fallback}`;

/** Sets a custom property, or takes it away when there is nothing to set. */
function put(key: string, value: string): void {
	if (value) root().style.setProperty(key, value);
	else root().style.removeProperty(key);
}

function applyText(): void {
	// The root's own family, and the token that `font-sans` reads.
	const sans = family(state.font, 'system-ui');
	root().style.fontFamily = sans;
	put('--font-sans', sans);
	put('--font-mono', family(state.codeFont, 'ui-monospace, monospace'));
	if (state.size === DEFAULT_SIZE) root().style.removeProperty('--ui-size');
	else root().style.setProperty('--ui-size', `${state.size}px`);
}

export function setMode(mode: Mode): void {
	state.mode = mode;
	save();
	void native('set_appearance', { mode });
}

export function setTheme(theme: string | null): void {
	state.theme = theme;
	save();
	// A theme made for one side only brings the app to that side.
	const chosen = state.themes.find((t) => t.name === theme);
	const dark = darkScheme().matches;
	if (chosen && !(dark ? chosen.dark : chosen.light)) setMode(dark ? 'light' : 'dark');
	applyTheme();
}

/** Adds the file's theme and chooses it; `false` if it is not one. */
export async function importTheme(file: File): Promise<boolean> {
	if (file.size > MAX_FILE) return false;
	const theme = readTheme(await file.text(), file.name.replace(/\.itermcolors$/i, ''));
	if (!theme) return false;
	state.themes = [...state.themes.filter((t) => t.name !== theme.name), theme];
	setTheme(theme.name);
	return true;
}

export function removeTheme(theme: string): void {
	state.themes = state.themes.filter((t) => t.name !== theme);
	setTheme(state.theme === theme ? null : state.theme);
}

export function setFont(font: string | null): void {
	state.font = font;
	save();
	applyText();
}

export function setCodeFont(font: string | null): void {
	state.codeFont = font;
	save();
	applyText();
}

export function setSize(size: number): void {
	state.size = Math.min(Math.max(...SIZES), Math.max(Math.min(...SIZES), Math.round(size)));
	save();
	applyText();
}

/** The View menu's three items. */
export function stepSize(step: string): void {
	if (step === 'bigger') setSize(state.size + 1);
	else if (step === 'smaller') setSize(state.size - 1);
	else if (step === 'normal') setSize(DEFAULT_SIZE);
}

/** At launch: what was chosen, and the View menu's text size items. */
export function startAppearance(): void {
	if (typeof window === 'undefined') return;
	if (state.theme !== null) applyTheme();
	if (state.font !== null || state.codeFont !== null || state.size !== DEFAULT_SIZE) applyText();
	if (!('__TAURI_INTERNALS__' in window)) return;
	void import('@tauri-apps/api/event')
		.then(({ listen }) => listen<string>('appearance://text-size', (event) => stepSize(event.payload)))
		.catch(() => {
			// An older core has no such menu: nothing to listen for.
		});
}
