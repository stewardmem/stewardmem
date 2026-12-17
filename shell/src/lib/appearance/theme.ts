/**
 * iTerm2 colour themes (`.itermcolors`). A file is read once, at import, into
 * the eighteen colours the app uses; choosing a theme then sets the
 * stylesheet's own tokens and nothing else.
 *
 * Colours are kept in sRGB. A P3 colour can fall outside it, so a channel may
 * go past 0..1 and is written as `color(srgb …)`, which keeps it as drawn.
 */

/** sRGB, gamma-encoded; P3 colours may go past 0..1. */
export type Rgb = readonly [number, number, number];

export interface Palette {
	readonly bg: Rgb;
	readonly fg: Rgb;
	/** ANSI 0–15: black, red, green, yellow, blue, magenta, cyan, white, then bright. */
	readonly ansi: readonly Rgb[];
}

/** One theme, with a palette for light, for dark, or (since iTerm2 3.5) both. */
export interface Theme {
	readonly name: string;
	readonly light?: Palette;
	readonly dark?: Palette;
}

type Matrix = readonly [Rgb, Rgb, Rgb];

// Linear Display P3 → linear sRGB.
const P3: Matrix = [
	[1.2249401, -0.2249404, 0],
	[-0.0420569, 1.0420571, 0],
	[-0.0196376, -0.0786361, 1.0982735]
];
// Linear Generic RGB (iTerm2's "Calibrated", gamma 1.8) → linear sRGB, as
// AppKit converts it on macOS 27 (measured 2026-12-17).
const GENERIC: Matrix = [
	[1.025242, -0.026545, 0.001304],
	[0.019401, 0.948009, 0.03259],
	[-0.001762, -0.001434, 1.003197]
];

const toLinear = (c: number): number =>
	Math.sign(c) * (Math.abs(c) <= 0.04045 ? Math.abs(c) / 12.92 : ((Math.abs(c) + 0.055) / 1.055) ** 2.4);
const toGamma = (c: number): number =>
	Math.sign(c) *
	(Math.abs(c) <= 0.0031308 ? Math.abs(c) * 12.92 : 1.055 * Math.abs(c) ** (1 / 2.4) - 0.055);

const each = (c: Rgb, f: (v: number) => number): Rgb => [f(c[0]), f(c[1]), f(c[2])];

function through(m: Matrix, linear: Rgb): Rgb {
	const [r, g, b] = linear;
	const row = (i: 0 | 1 | 2) => toGamma(m[i][0] * r + m[i][1] * g + m[i][2] * b);
	return [row(0), row(1), row(2)];
}

/** A colour as iTerm2 stores it, in its colour space, to sRGB. */
export function toSrgb(components: Rgb, space: string | undefined): Rgb {
	if (space === 'sRGB') return components;
	if (space === 'P3') return through(P3, each(components, toLinear));
	// "Calibrated", and files from before iTerm2 named a space.
	return through(GENERIC, each(components, (c) => Math.sign(c) * Math.abs(c) ** 1.8));
}

function children(node: Element): Element[] {
	return [...node.children];
}

/** The plist's top-level colour entries, by key. */
function colours(xml: string): Map<string, Rgb> | null {
	const doc = new DOMParser().parseFromString(xml, 'application/xml');
	const top = doc.querySelector('parsererror') ? null : doc.querySelector('plist > dict');
	if (!top) return null;
	const found = new Map<string, Rgb>();
	const entries = children(top);
	for (let i = 0; i + 1 < entries.length; i += 2) {
		const [key, value] = [entries[i], entries[i + 1]];
		if (key?.tagName !== 'key' || value?.tagName !== 'dict') continue;
		const fields = new Map<string, string>();
		const parts = children(value);
		for (let j = 0; j + 1 < parts.length; j += 2) {
			fields.set(parts[j]?.textContent ?? '', parts[j + 1]?.textContent ?? '');
		}
		const channel = (name: string) => Number(fields.get(`${name} Component`));
		const rgb: Rgb = [channel('Red'), channel('Green'), channel('Blue')];
		if (rgb.every(Number.isFinite)) {
			found.set(key.textContent ?? '', toSrgb(rgb, fields.get('Color Space')));
		}
	}
	return found;
}

function palette(from: Map<string, Rgb>, suffix: string): Palette | undefined {
	const get = (name: string) => from.get(`${name} Color${suffix}`);
	const ansi = Array.from({ length: 16 }, (_, i) => get(`Ansi ${i}`));
	const [bg, fg] = [get('Background'), get('Foreground')];
	if (!bg || !fg || ansi.some((c) => c === undefined)) return undefined;
	return { bg, fg, ansi: ansi as Rgb[] };
}

/** `null` for anything that is not an iTerm2 colour file. */
export function readTheme(xml: string, name: string): Theme | null {
	const found = colours(xml);
	if (!found) return null;
	const plain = palette(found, '');
	const light = palette(found, ' (Light)') ?? (plain && !isDark(plain) ? plain : undefined);
	const dark = palette(found, ' (Dark)') ?? (plain && isDark(plain) ? plain : undefined);
	if (!light && !dark) return null;
	return { name: name.trim().slice(0, 64) || 'Theme', ...(light && { light }), ...(dark && { dark }) };
}

const clamp01 = (c: number) => Math.min(1, Math.max(0, c));

/** WCAG 2.x relative luminance. */
function luminance(c: Rgb): number {
	const [r, g, b] = each(c, (v) => toLinear(clamp01(v)));
	return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

export function contrast(a: Rgb, b: Rgb): number {
	const [x, y] = [luminance(a), luminance(b)];
	return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05);
}

export function isDark(p: Palette): boolean {
	return luminance(p.bg) < 0.18;
}

const mix = (a: Rgb, b: Rgb, t: number): Rgb => [
	a[0] + (b[0] - a[0]) * t,
	a[1] + (b[1] - a[1]) * t,
	a[2] + (b[2] - a[2]) * t
];

/** The colour, moved toward the ink only as far as `min` contrast needs. */
function readable(c: Rgb, bg: Rgb, ink: Rgb, min: number): Rgb {
	for (let t = 0; t <= 1; t += 0.05) {
		const tried = mix(c, ink, t);
		if (contrast(tried, bg) >= min) return tried;
	}
	return ink;
}

const css = (c: Rgb): string => `color(srgb ${each(c, (v) => Math.round(v * 1e4) / 1e4).join(' ')})`;

/**
 * The stylesheet's tokens for one palette. Text holds 4.5:1 on the window and
 * controls 3:1, so a theme with soft contrast is nudged just enough to read.
 */
export function tokens(p: Palette): Record<string, string> {
	const dark = isDark(p);
	const ink: Rgb = dark ? [1, 1, 1] : [0, 0, 0];
	const text = readable(p.fg, p.bg, ink, 4.5);
	const step = (t: number) => css(mix(p.bg, text, t));
	const says = (c: Rgb | undefined) => css(readable(c ?? text, p.bg, ink, 4.5));
	const cue = readable(p.ansi[4] ?? text, p.bg, ink, 3);
	const muted = says(mix(p.bg, text, 0.62));
	return {
		'color-scheme': dark ? 'dark' : 'light',
		'--bg': css(p.bg),
		'--surface': step(0.03),
		'--surface-2': step(0.07),
		'--text': css(text),
		'--text-muted': muted,
		'--border': step(0.13),
		'--input-border': css(readable(mix(p.bg, text, 0.35), p.bg, ink, 3)),
		'--input-border-hover': css(readable(mix(p.bg, text, 0.45), p.bg, ink, 3)),
		'--sidebar': step(0.045),
		'--sidebar-active': step(0.12),
		'--sidebar-hover': step(0.08),
		'--sidebar-border': step(0.1),
		'--scrollbar-thumb-live': step(0.25),
		'--accent': css(cue),
		'--focus': css(cue),
		'--ring': css(cue),
		'--primary': css(cue),
		'--primary-foreground': contrast(cue, [1, 1, 1]) >= contrast(cue, [0, 0, 0]) ? '#ffffff' : '#000000',
		'--brand': says(p.ansi[4]),
		'--error': says(p.ansi[1]),
		'--ok': css(readable(p.ansi[2] ?? text, p.bg, ink, 3)),
		'--warn-border': css(readable(p.ansi[3] ?? text, p.bg, ink, 3)),
		'--warn-bg': css(mix(p.bg, p.ansi[3] ?? text, 0.12)),
		'--code-keyword': says(p.ansi[5]),
		'--code-string': says(p.ansi[2]),
		'--code-number': says(p.ansi[3]),
		'--code-title': says(p.ansi[4]),
		'--code-type': says(p.ansi[6]),
		'--code-comment': muted,
		'--code-deletion': says(p.ansi[1])
	};
}
