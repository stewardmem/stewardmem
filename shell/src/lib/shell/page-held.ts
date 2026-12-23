import { getContext, setContext } from 'svelte';

const HELD = Symbol('page-held');

export function holdPageWhile(held: () => boolean): void {
	setContext(HELD, held);
}

export function pageHeld(): () => boolean {
	return getContext<(() => boolean) | undefined>(HELD) ?? (() => false);
}
