import { goto } from '$app/navigation';
import { resolve } from '$app/paths';
import { settingsSections } from '#lib/extensions/registry.js';
import { native } from '#lib/shell/native.js';
import { stripInvisible } from '#lib/sanitize.js';

export type DeepLink =
	| { kind: 'record'; id: string }
	| { kind: 'recall'; q: string }
	| { kind: 'job'; id: string }
	| { kind: 'settings'; section: string }
	| { kind: 'capture'; text: string };

export const MAX_TEXT_BYTES = 480;

function query(key: string, value: string): string {
	return new URLSearchParams({ [key]: value }).toString();
}

export function openLink(link: DeepLink): Promise<void> {
	switch (link.kind) {
		case 'record':
			return goto(resolve('/record/[id]', { id: link.id }));
		case 'recall':
			return goto(resolve(`/recall?${query('q', link.q)}`));
		case 'job':
			return goto(resolve(`/?${query('job', link.id)}`));
		case 'settings':
			return settingsSections.some((section) => section.id === link.section)
				? goto(resolve(`/settings?${query('section', link.section)}`))
				: goto(resolve('/settings'));
		case 'capture':
			return goto(resolve(`/?${query('capture', link.text)}`));
	}
}

export function captureFrom(search: Pick<URLSearchParams, 'get'>): string | null {
	const text = search.get('capture');
	if (text === null || new TextEncoder().encode(text).length > MAX_TEXT_BYTES) return null;
	const clean = stripInvisible(text);
	return clean.trim().length > 0 ? clean : null;
}

async function takeLink(): Promise<void> {
	const link = await native<DeepLink | null>('take_deep_link');
	if (link) await openLink(link);
}

export function startDeepLinks(): () => void {
	if (typeof window === 'undefined' || !('__TAURI_INTERNALS__' in window)) return () => {};
	let stopped = false;
	let unlisten: (() => void) | undefined;
	void (async () => {
		const { listen } = await import('@tauri-apps/api/event');
		const stop = await listen('deep-link', () => void takeLink());
		if (stopped) {
			stop();
			return;
		}
		unlisten = stop;
		await takeLink();
	})();
	return () => {
		stopped = true;
		unlisten?.();
	};
}
