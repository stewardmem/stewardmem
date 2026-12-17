/**
 * Pinned answers: which answers of which chat the person pinned, by the
 * kernel's own numbers (session key, turn seq). Kept on this device; no text
 * of the conversation is stored here.
 */
const KEY = 'stewardmem.chat.pins';

type Pins = Readonly<Record<string, readonly number[]>>;

function load(): Pins {
	try {
		const raw: unknown = JSON.parse(window.localStorage.getItem(KEY) ?? '{}');
		if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) return {};
		return Object.fromEntries(
			Object.entries(raw).flatMap(([session, seqs]) =>
				Array.isArray(seqs) ? [[session, seqs.filter((seq) => Number.isSafeInteger(seq))]] : []
			)
		);
	} catch {
		return {};
	}
}

let pins = $state.raw<Pins>(load());

function save(next: Pins): void {
	pins = next;
	try {
		window.localStorage.setItem(KEY, JSON.stringify(next));
	} catch {
		// Storage is full or off: the pin holds until the app closes.
	}
}

export function isPinned(session: string | null, seq: number | null): boolean {
	return session !== null && seq !== null && (pins[session]?.includes(seq) ?? false);
}

export function togglePin(session: string, seq: number): void {
	const current = pins[session] ?? [];
	save({
		...pins,
		[session]: current.includes(seq) ? current.filter((s) => s !== seq) : [...current, seq]
	});
}

/** An erased chat takes its pins with it. */
export function forgetPins(session: string): void {
	if (!(session in pins)) return;
	save(Object.fromEntries(Object.entries(pins).filter(([key]) => key !== session)));
}
