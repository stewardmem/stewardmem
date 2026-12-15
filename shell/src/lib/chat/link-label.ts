/**
 * The link LABEL — the host a reader sees before the confirm sheet.
 *
 * W-P4 review closure: the web platform exposes IDN hosts only as punycode
 * (`URL.host` is ASCII), so the affordance used to read `xn--bcher-kva`
 * where the destination is `bücher`, and a mailto affordance showed the
 * whole scheme URL. Decoding is fail-safe by construction: an RFC 3492
 * decoder turns each `xn--` label back to Unicode, and a label that does
 * not decode keeps its punycode form.
 *
 * THE LOOKALIKE LAW (operator finding, 2026-12-15): a decoded host ALONE
 * is a spoofing aid, not a courtesy. `xn--pple-43d.com` (Cyrillic а)
 * decodes to something that reads as apple.com, and a link authored in
 * Unicode makes the raw href read the same way. So whenever a host has an
 * IDN form, the WIRE form rides beside the readable name, in the label
 * and in the confirm sheet — the reader sees what the browser will
 * actually connect to.
 */

/** RFC 3492 §4.1 digit values: `a`-`z`/`A`-`Z` → 0-25, `0`-`9` → 26-35. */
function decodeDigit(char: string): number {
	const c = char.charCodeAt(0);
	if (c >= 97 && c <= 122) return c - 97; // a-z
	if (c >= 65 && c <= 90) return c - 65; // A-Z
	if (c >= 48 && c <= 57) return c - 22; // 0-9 → 26-35
	return 36; // not a digit
}

/**
 * One RFC 3492 decode. Null when the label is not punycode at all or the
 * payload does not decode — the caller keeps the raw form, it never
 * guesses.
 */
export function punycodeLabel(label: string): string | null {
	const m = /^xn--(.*)$/i.exec(label);
	if (!m) return null;
	const input = m[1] ?? '';
	const output: number[] = [];
	// Basic code points ride before the last delimiter; they are ASCII.
	const delim = input.lastIndexOf('-');
	if (delim > 0) {
		for (const ch of input.slice(0, delim)) {
			const c = ch.charCodeAt(0);
			if (c >= 128) return null;
			output.push(c);
		}
	}
	let pos = delim > 0 ? delim + 1 : 0;
	let n = 128;
	let i = 0;
	let bias = 72;
	// RFC 3492 §6.1 adaptation step.
	const adapt = (delta: number, points: number, first: boolean): number => {
		delta = first ? Math.floor(delta / 700) : delta >> 1;
		delta += Math.floor(delta / points);
		let k = 0;
		while (delta > ((36 - 1) * 26) >> 1) {
			delta = Math.floor(delta / (36 - 1));
			k += 36;
		}
		return k + Math.floor((36 * delta) / (delta + 38));
	};
	while (pos < input.length) {
		const oldi = i;
		let w = 1;
		for (let k = 36; ; k += 36) {
			const ch = input[pos++];
			// The undefined check IS the bounds check.
			if (ch === undefined) return null;
			const digit = decodeDigit(ch);
			if (digit >= 36) return null;
			i += digit * w;
			const t = k <= bias ? 1 : k >= bias + 26 ? 26 : k - bias;
			if (digit < t) break;
			w *= 36 - t;
			if (w > Number.MAX_SAFE_INTEGER) return null;
		}
		const out = output.length + 1;
		bias = adapt(i - oldi, out, oldi === 0);
		// RFC 3492: n = n + i div out; i = i mod out — plain arithmetic.
		// The only rejections are range guards: a code point outside
		// Unicode, or a surrogate.
		n += Math.floor(i / out);
		if (n > 0x10ffff || (n >= 0xd800 && n <= 0xdfff)) {
			return null;
		}
		i %= out;
		output.splice(i, 0, n);
		i += 1;
	}
	return String.fromCodePoint(...output);
}

/** Decode every `xn--` label; a label that fails to decode keeps its form. */
export function displayHost(host: string): string {
	if (!host.includes('xn--')) return host;
	return host
		.split('.')
		.map((label) => (/^xn--/i.test(label) ? (punycodeLabel(label) ?? label) : label))
		.join('.');
}

/**
 * An IDN host's two forms, or null when the host has no IDN form (plain
 * ASCII, or a `xn--` label that does not decode). The URL parser is the
 * ENCODER: an http URL serializes a Unicode host as punycode, so either
 * authored form comes back as the wire form, and `displayHost` is the
 * decoder.
 */
function idnPair(host: string): { readable: string; wire: string } | null {
	if (!host) return null;
	let wire: string;
	try {
		wire = new URL(`http://${host}/`).host;
	} catch {
		return null;
	}
	const readable = displayHost(wire);
	return readable === wire || !readable ? null : { readable, wire };
}

/** A mailto link's parts, as authored: `local@`, the domain, and `?query…`. */
function mailtoParts(href: string): { local: string; domain: string; rest: string } | null {
	const address = href.replace(/^mailto:/i, '');
	const at = address.lastIndexOf('@');
	if (at < 0) return null;
	const rest = address.indexOf('?', at);
	return {
		local: address.slice(0, at + 1),
		domain: rest < 0 ? address.slice(at + 1) : address.slice(at + 1, rest),
		rest: rest < 0 ? '' : address.slice(rest)
	};
}

/**
 * The affordance's label: the decoded host for web schemes, the bare
 * address for mailto. An IDN host renders both forms: readable first, the
 * wire form beside it.
 */
export function linkLabel(parsed: URL, href: string): string {
	if (parsed.protocol === 'mailto:') {
		const parts = mailtoParts(href);
		const pair = parts && idnPair(parts.domain);
		if (!parts || !pair) return href.replace(/^mailto:/i, '');
		return `${parts.local}${pair.readable} = ${parts.local}${pair.wire}`;
	}
	const pair = idnPair(parsed.host);
	// A host that decodes to nothing (`xn--` alone) falls back to the raw
	// href: a two-character label tells the reader nothing.
	return pair ? `${pair.readable} = ${pair.wire}` : displayHost(parsed.host) || href;
}

/**
 * The wire-form URL for the confirm sheet when the host has an IDN form
 * (the raw href may itself be the Unicode lookalike); null otherwise, so
 * an ASCII link adds no line.
 */
export function idnHref(parsed: URL, href: string): string | null {
	if (parsed.protocol === 'mailto:') {
		const parts = mailtoParts(href);
		const pair = parts && idnPair(parts.domain);
		return pair && parts ? `mailto:${parts.local}${pair.wire}${parts.rest}` : null;
	}
	return idnPair(parsed.host) ? parsed.href : null;
}
