/**
 * The link LABEL — the host a reader sees before the confirm sheet.
 *
 * W-P4 review closure: the web platform exposes IDN hosts only as punycode
 * (`URL.host` is ASCII), so the affordance used to read `xn--bcher-kva`
 * where the destination is `bücher`, and a mailto affordance showed the
 * whole scheme URL. Decoding is fail-safe by construction: an RFC 3492
 * decoder turns each `xn--` label back to Unicode, and a label that does
 * not decode keeps its punycode form. The RAW href always rides the
 * confirm sheet verbatim — the decision is never made on a prettier
 * string than the wire carries.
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

/** The affordance's label: the decoded host for web schemes, the bare address for mailto. */
export function linkLabel(parsed: URL, href: string): string {
	if (parsed.protocol === 'mailto:') {
		return href.replace(/^mailto:/i, '');
	}
	return displayHost(parsed.host) || href;
}
