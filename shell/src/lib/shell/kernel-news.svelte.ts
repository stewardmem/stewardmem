import { untrack } from 'svelte';
import { jobs } from '#lib/shell/jobs.svelte.js';
import { pageHeld } from '#lib/shell/page-held.js';
import { queueMark } from '#lib/shell/queue-news.svelte.js';

export const COPY_SYNCED = 'mirror://synced';

export async function hearing(event: string, run: () => void): Promise<() => void> {
	if (!('__TAURI_INTERNALS__' in window)) return () => {};
	const { listen } = await import('@tauri-apps/api/event');
	return listen(event, run).catch(() => () => {});
}

export function onKernelNews(read: () => void): void {
	const held = pageHeld();
	const news = (): void => {
		if (!held()) read();
	};
	let ended = jobs.ended;
	$effect(() => {
		if (jobs.ended === ended) return;
		ended = jobs.ended;
		untrack(news);
	});
	let marked = queueMark();
	$effect(() => {
		if (queueMark() === marked) return;
		marked = queueMark();
		untrack(news);
	});
	$effect(() => {
		window.addEventListener('focus', news);
		const listening = hearing(COPY_SYNCED, news);
		return () => {
			window.removeEventListener('focus', news);
			void listening.then((stop) => stop());
		};
	});
}
