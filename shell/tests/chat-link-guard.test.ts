import { describe, expect, test, vi, beforeEach } from 'vitest';
import { render, screen } from '@testing-library/svelte';
import userEvent from '@testing-library/user-event';
import { createRawSnippet } from 'svelte';
import SafeLink from '../src/lib/components/chat/SafeLink.svelte';
import { chatMarkdownPlugins } from '../src/lib/chat/markdown.js';
import { invoke } from '@tauri-apps/api/core';

/**
 * W-P4/HT-9 — the link pins. A chat answer is untrusted input: the model
 * can repeat a link it read from recalled memory, and GFM autolinks mean a
 * bare URL becomes an anchor. The renderer's ONLY door out is SafeLink,
 * which (1) shows the real host beside the words, (2) renders a scheme the
 * allowlist lacks as inert text, and (3) opens only through the Rust
 * `open_external_url` seam after the confirm sheet names the full URL.
 * Behind it sits the navigation guard (the plugin-level `on_navigation` in
 * lib.rs), which cancels any webview navigation that leaves the app's own
 * origins — these pins hold the component layer; the structural Rust pin
 * (link_pins) holds the guard.
 */

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async () => undefined) }));

const mockedInvoke = vi.mocked(invoke);

/** A snippet carrying the link text a hostile answer would show. */
const words = createRawSnippet(() => ({
	render: () => 'your bank'
}));

beforeEach(() => {
	mockedInvoke.mockClear();
});

describe('the chat link guard', () => {
	test('a_link_renders_its_real_host', async () => {
		render(SafeLink, { href: 'https://evil.example/phish', children: words });
		const button = screen.getByRole('button');
		// The visible words AND the real destination are both on the
		// affordance: the link text cannot be the only thing the reader
		// sees.
		expect(button.textContent).toContain('your bank');
		expect(button.textContent).toContain('evil.example');
	});

	test('a_javascript_link_renders_as_text', async () => {
		const { container } = render(SafeLink, {
			href: 'javascript:alert(1)',
			children: words
		});
		// No affordance at all: the words survive, the click does not.
		expect(screen.queryByRole('button')).toBeNull();
		expect(container.querySelector('.chat-link-inert')).not.toBeNull();
		expect(container.textContent).toContain('your bank');
	});

	test('an_unparseable_href_renders_as_text', async () => {
		const { container } = render(SafeLink, { href: 'not a url', children: words });
		expect(screen.queryByRole('button')).toBeNull();
		expect(container.querySelector('.chat-link-inert')).not.toBeNull();
	});

	test('a_confirmed_link_opens_through_the_rust_seam', async () => {
		const user = userEvent.setup();
		render(SafeLink, { href: 'https://example.test/doc', children: words });
		await user.click(screen.getByRole('button'));
		// The sheet names the FULL URL before anything opens.
		expect(screen.getByRole('alertdialog').textContent).toContain('https://example.test/doc');
		await user.click(screen.getByRole('button', { name: 'Open' }));
		expect(mockedInvoke).toHaveBeenCalledWith('open_external_url', {
			url: 'https://example.test/doc'
		});
	});

	test('a_dismissed_link_never_reaches_the_seam', async () => {
		const user = userEvent.setup();
		render(SafeLink, { href: 'https://example.test/doc', children: words });
		await user.click(screen.getByRole('button'));
		await user.click(screen.getByRole('button', { name: 'Cancel' }));
		expect(mockedInvoke).not.toHaveBeenCalled();
	});

	test('a_lookalike_host_shows_its_wire_form_on_the_label_and_the_sheet', async () => {
		const user = userEvent.setup();
		// A Cyrillic-а apple.com: the readable form is the spoof, the `xn--`
		// form is what the browser connects to. Both are shown, in both
		// places (the operator's finding on the decoded label).
		render(SafeLink, { href: 'https://\u0430pple.com/signin', children: words });
		const button = screen.getByRole('button');
		expect(button.textContent).toContain('\u0430pple.com = xn--pple-43d.com');
		await user.click(button);
		const sheet = screen.getByRole('alertdialog').textContent ?? '';
		expect(sheet).toContain('https://\u0430pple.com/signin');
		expect(sheet).toContain('https://xn--pple-43d.com/signin');
	});

	test('the_plugins_wire_the_anchor_override', () => {
		const [, , rendererPlugin] = chatMarkdownPlugins({ pre: () => null });
		// SafeLink wins the `a` key by construction — the renderer map is
		// built here, so a caller cannot pass a plain anchor past the
		// guard.
		expect(rendererPlugin?.renderer?.a).toBe(SafeLink);
	});
});
