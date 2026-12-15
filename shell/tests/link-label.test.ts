import { describe, expect, test } from 'vitest';
import { displayHost, linkLabel, punycodeLabel } from '../src/lib/chat/link-label.js';

/**
 * The link-label pins (W-P4 review closure): the visible host decodes from
 * punycode to Unicode, a mailto affordance shows the address rather than
 * the scheme URL, and every failure keeps the RAW form — decode-or-keep,
 * never guess. The confirm sheet still shows the raw href (chat-link-guard
 * holds that pin); these pins hold only the label.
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
		).toBe('bücher.example');
	});
	test('mailto_shows_the_address_not_the_scheme_url', () => {
		expect(linkLabel(new URL('mailto:a@b.example'), 'mailto:a@b.example')).toBe('a@b.example');
	});
	test('an_empty_decode_falls_back_to_the_raw_href', () => {
		expect(linkLabel(new URL('https://xn--/p'), 'https://xn--/p')).toBe('https://xn--/p');
	});
});
