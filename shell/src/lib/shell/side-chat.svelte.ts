/**
 * The side chat: one chat open beside the main one, at the window's trailing
 * edge. It starts as a copy of the main chat up to one answer (the kernel's
 * branch route), so a question asked there has that answer's context and the
 * main chat is left as it was. The copy is an ordinary chat in the list.
 */
interface SideChat {
	/** The copy's session key. */
	readonly key: string;
	/** The answer it started from, shown at its top. */
	readonly context: string;
}

let open = $state<SideChat | 'terminal' | null>(null);

/** The open side chat, or `null` while it is closed. */
export function sideChat(): SideChat | null {
	return open === 'terminal' ? null : open;
}

export function openSideChat(key: string, context: string): void {
	open = { key, context };
}

export function closeSideChat(): void {
	if (open !== 'terminal') open = null;
}

export function terminalShown(): boolean {
	return open === 'terminal';
}

export function showTerminal(shown: boolean): void {
	if (shown) open = 'terminal';
	else if (open === 'terminal') open = null;
}
