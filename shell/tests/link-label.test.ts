import { describe, expect, test } from 'vitest';
import { displayHost, idnHref, linkLabel, punycodeLabel } from '../src/lib/chat/link-label.js';

/**
 * The link-label pins (W-P4 review closure): the visible host decodes from
 * punycode to Unicode, a mailto affordance shows the address rather than
 * the scheme URL, and every failure keeps the RAW form — decode-or-keep,
 * never guess. The lookalike pins hold the operator's finding: an IDN
 * host always shows its wire form beside the readable name, in the label
 * and on the confirm sheet (chat-link-guard holds the sheet's raw-href
 * pin; these hold the label and the added wire-form line).
 */

describe('punycodeLabel', () => {
	test('decodes_the_classic_idn_vectors', () => {
		expect(punycodeLabel('xn--bcher-kva')).toBe('bücher');
		expect(punycodeLabel('xn--mnchen-3ya')).toBe('münchen');
	});
	test('non_punycode_labels_are_not_its_business', () => {
		expect(punycodeLabel('example')).toBeNull();
		expect(punycodeLabel(' EXAMPLE ')).toBeNull();
	});
	test('an_undecodable_payload_stays_null_fail_safe', () => {
		expect(punycodeLabel('xn--b!cher')).toBeNull();
		expect(punycodeLabel('xn--bcher-kv!')).toBeNull();
	});
});

describe('displayHost', () => {
	test('decodes_idn_hosts_label_by_label', () => {
		expect(displayHost('xn--bcher-kva.example')).toBe('bücher.example');
		expect(displayHost('a.xn--mnchen-3ya.com')).toBe('a.münchen.com');
	});
	test('ascii_hosts_ride_verbatim', () => {
		expect(displayHost('evil.example')).toBe('evil.example');
		expect(displayHost('example.com')).toBe('example.com');
	});
	test('a_failed_label_keeps_the_punycode_form', () => {
		expect(displayHost('xn--b!cher.example')).toBe('xn--b!cher.example');
	});
});

describe('linkLabel', () => {
	test('web_links_label_the_decoded_host', () => {
		expect(
			linkLabel(new URL('https://xn--bcher-kva.example/p'), 'https://xn--bcher-kva.example/p')
		).toBe('bücher.example = xn--bcher-kva.example');
	});
	test('mailto_shows_the_address_not_the_scheme_url', () => {
		expect(linkLabel(new URL('mailto:a@b.example'), 'mailto:a@b.example')).toBe('a@b.example');
	});
	test('an_empty_decode_falls_back_to_the_raw_href', () => {
		expect(linkLabel(new URL('https://xn--/p'), 'https://xn--/p')).toBe('https://xn--/p');
	});
	test('ascii_hosts_stay_single_form', () => {
		expect(linkLabel(new URL('https://example.com/p'), 'https://example.com/p')).toBe('example.com');
	});
	test('a_lookalike_host_names_the_wire_form_beside_the_readable_name', () => {
		// The operator's finding: a Cyrillic-а apple.com decodes to something
		// that reads as real. The URL parser holds the wire form; the label
		// shows both, readable first, wire form second.
		const u = new URL('https://\u0430pple.com/p');
		expect(u.host).toBe('xn--pple-43d.com');
		expect(linkLabel(u, 'https://\u0430pple.com/p')).toBe('\u0430pple.com = xn--pple-43d.com');
	});
});

describe('idnHref', () => {
	test('an_idn_link_adds_the_wire_form_url_for_the_sheet', () => {
		const u = new URL('https://\u0430pple.com/p');
		expect(idnHref(u, u.href)).toBe('https://xn--pple-43d.com/p');
	});
	test('an_ascii_link_adds_nothing', () => {
		const u = new URL('https://example.com/p');
		expect(idnHref(u, u.href)).toBeNull();
	});
	test('a_lookalike_mailto_domain_shows_both_forms', () => {
		// A mailto address never passes through host normalization, so an
		// address authored in Unicode stays Unicode: the URL parser is the
		// encoder that recovers the wire form.
		const unicode = 'mailto:help@\u0430pple.com?subject=hi';
		const wire = 'mailto:help@xn--pple-43d.com?subject=hi';
		for (const href of [unicode, wire]) {
			const u = new URL(href);
			expect(linkLabel(u, href)).toBe('help@\u0430pple.com = help@xn--pple-43d.com');
			expect(idnHref(u, href)).toBe(wire);
		}
		expect(linkLabel(new URL('mailto:a@b.example'), 'mailto:a@b.example')).toBe('a@b.example');
		expect(idnHref(new URL('mailto:a@b.example'), 'mailto:a@b.example')).toBeNull();
	});
});
