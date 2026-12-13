/**
 * THE DAY SHEET — the Today surface's typed wire (plan 04, DS-04 commit 1).
 *
 * ## THE LAW THIS MODULE IS BUILT FOR
 *
 * **The sheet read is the day's ONE read.** `GET /work/day-sheet` returns the
 * entries, the totals and the open targets with their progress — plan 03's
 * fold — so the page reads the whole day through it. The module carries no
 * second day-shaped read: `/work/entries` GET and `/work/targets` GET are
 * shared paths the shell census cannot state one scope for, and a duplicate
 * read would be a second source with the same fold to drift.
 *
 * **The list is the kernel's fact.** Every write here is followed by the
 * caller's re-read of the sheet; the module adds no local state, no
 * optimistic row, no merge. An entry appears when the kernel answers 201 and
 * the page re-reads — the review page's rule (`approve.ts`'s shape).
 *
 * **The person's day is the caller's own.** The caller names the day string
 * (`localMidnightUnix()`'s client, `#lib/shell/today-day.js`); the kernel
 * stores and folds exactly that day. The module never derives a date.
 *
 * **A copy leaves only through the share.** `shareDaySheet` is the one act
 * that produces text for someone else; it is redacted kernel-side and audited
 * there. Nothing else in this module produces shareable output.
 *
 * ## THE FOUR FAULTS THAT MATTER HERE (the ApproveOutcome shape, named per act)
 *
 * - `ok` — the kernel answered with the act's own shape.
 * - `refused` — the kernel said no (a status, or a thrown named fault that is
 *   not `unreachable`); named, never swallowed.
 * - `offline` — the kernel could not be reached; nothing happened.
 * - anything else — an answer this module cannot prove. `malformed`, and
 *   nothing happened.
 */

import { client } from '#lib/api/client.js';
import { faultOf } from '#lib/api/wire-fault.js';
import type { WireFault } from '#lib/api/client.js';

/** The closed kinds the kernel's CHECK enforces (the decisions record). */
export const ENTRY_KINDS = [
	'ticket',
	'call',
	'chat',
	'email',
	'meeting',
	'admin',
	'task',
	'other'
] as const;
export type EntryKind = (typeof ENTRY_KINDS)[number];

/** A capture link to SET on an entry (plan 05): one of the filer's own
 * chat sessions, or a knowledge article. The kernel verifies the target AT
 * FILING (exists, the filer's own, not flagged) and refuses by name
 * otherwise; case links land with the connector work and refuse there. */
export type EntryLink =
	| { readonly type: 'chat'; readonly session_key: string }
	| { readonly type: 'article'; readonly knowledge_id: number };

/** The resolved capture link as the reads return it (plan 05 §5): the
 * title when the target still exists; an erased target reads resolved
 * false with no title — the page renders "removed", never failing the
 * sheet (the entry is still the person's true statement). */
export interface ResolvedLink {
	readonly type: 'chat' | 'article';
	readonly session_key?: string;
	readonly knowledge_id?: number;
	readonly title: string | null;
	readonly resolved: boolean;
}

/** One entry AS THE SHEET FOLDS IT (plan 03's read model): the seven
 * fields the sheet's to_json emits — NOT the full WorkEntry row (the
 * entries listing route's shape, which the day sheet deliberately does not
 * re-serve) — plus the resolved capture link (plan 05). */
export interface SheetEntry {
	readonly id: number;
	readonly kind: string;
	readonly text: string;
	readonly client: string;
	readonly ref: string;
	readonly minutes: number | null;
	readonly source: string;
	readonly link: ResolvedLink | null;
}

/** One entry, exactly as the kernel rendered it (WorkEntry; the read seam
 * already passed at emission). `unknown` leaves it `null` — never guessed. */
export interface WorkEntry {
	readonly id: number;
	readonly day: string;
	readonly kind: string;
	readonly text: string;
	readonly client: string;
	readonly ref: string;
	readonly minutes: number | null;
	readonly source: string;
	readonly link: ResolvedLink | null;
	readonly seq: number;
	readonly created_at: number;
	readonly updated_at: number;
}

/** One target with its computed progress (WorkTarget). */
export interface WorkTarget {
	readonly id: number;
	readonly kind: 'count' | 'flag';
	readonly label: string;
	readonly due_day: string;
	readonly state: 'open' | 'done' | 'abandoned';
	readonly entry_kind: string;
	readonly entry_client: string;
	readonly progress: {
		readonly current: number;
		readonly target: number;
		readonly reached: boolean;
		readonly measured_from: 'entries' | 'checkin';
	};
	readonly created_at: number;
	readonly updated_at: number;
}

/** The folded day (WorkDaySheet): the sheet's own entry shape (the seven
 * fields the fold emits), totals with the null-not-zero law, and the open
 * targets due on or after the day. */
export interface WorkDaySheet {
	readonly day: string;
	readonly entries: readonly SheetEntry[];
	readonly totals: {
		readonly entries: number;
		readonly minutes: number | null;
		readonly by_kind: Record<string, number>;
	};
	readonly targets: readonly WorkTarget[];
}

/** What filing one entry may take: text, client label, reference, minutes,
 * the day (the caller's local day string), and the capture link (plan 05). */
export interface EntryInput {
	readonly day: string;
	readonly kind: EntryKind;
	readonly text: string;
	readonly client?: string;
	readonly ref?: string;
	readonly minutes?: number;
	readonly link?: EntryLink;
}

/** What correcting one entry may touch; a `null` clears minutes, and the
 * link's three states are leave (absent) / clear (null) / set (object). */
export interface EntryPatchInput {
	readonly text?: string;
	readonly client?: string;
	readonly ref?: string;
	readonly minutes?: number | null;
	readonly kind?: EntryKind;
	readonly link?: EntryLink | null;
}

/** The outcome unions, one per act (the ApproveOutcome discipline: the
 * caller switches on `kind` and every arm is named). */
export type EntryWrite =
	| { readonly kind: 'ok'; readonly entry: WorkEntry }
	| { readonly kind: 'refused'; readonly status: number | null; readonly fault: WireFault }
	| { readonly kind: 'offline'; readonly fault: WireFault }
	| { readonly kind: 'malformed' };

export type DeleteOutcome =
	| { readonly kind: 'ok' }
	| { readonly kind: 'refused'; readonly status: number | null; readonly fault: WireFault }
	| { readonly kind: 'offline'; readonly fault: WireFault };

export type CheckinOutcome =
	| { readonly kind: 'ok' }
	| { readonly kind: 'refused'; readonly status: number | null; readonly fault: WireFault }
	| { readonly kind: 'offline'; readonly fault: WireFault };

export type SheetRead =
	| { readonly kind: 'ok'; readonly sheet: WorkDaySheet }
	| { readonly kind: 'refused'; readonly status: number | null; readonly fault: WireFault }
	| { readonly kind: 'offline'; readonly fault: WireFault }
	| { readonly kind: 'malformed' };

export type ShareOutcome =
	| { readonly kind: 'ok'; readonly text: string }
	| { readonly kind: 'refused'; readonly status: number | null; readonly fault: WireFault }
	| { readonly kind: 'offline'; readonly fault: WireFault }
	| { readonly kind: 'malformed' };

const isRecord = (value: unknown): value is Record<string, unknown> =>
	typeof value === 'object' && value !== null;

const isResolvedLink = (value: unknown): value is ResolvedLink => {
	if (!isRecord(value)) return false;
	return (
		(value['type'] === 'chat' || value['type'] === 'article') &&
		(value['title'] === null || typeof value['title'] === 'string') &&
		typeof value['resolved'] === 'boolean'
	);
};

const isEntry = (value: unknown): value is WorkEntry => {
	if (!isRecord(value)) return false;
	return (
		typeof value['id'] === 'number' &&
		typeof value['day'] === 'string' &&
		typeof value['kind'] === 'string' &&
		typeof value['text'] === 'string' &&
		typeof value['client'] === 'string' &&
		typeof value['ref'] === 'string' &&
		(value['minutes'] === null || typeof value['minutes'] === 'number') &&
		typeof value['source'] === 'string' &&
		(value['link'] === null || value['link'] === undefined || isResolvedLink(value['link'])) &&
		typeof value['seq'] === 'number' &&
		typeof value['created_at'] === 'number' &&
		typeof value['updated_at'] === 'number'
	);
};

const isProgress = (value: unknown): value is WorkTarget['progress'] => {
	if (!isRecord(value)) return false;
	return (
		typeof value['current'] === 'number' &&
		typeof value['target'] === 'number' &&
		typeof value['reached'] === 'boolean' &&
		(value['measured_from'] === 'entries' || value['measured_from'] === 'checkin')
	);
};

const isTarget = (value: unknown): value is WorkTarget => {
	if (!isRecord(value)) return false;
	return (
		typeof value['id'] === 'number' &&
		(value['kind'] === 'count' || value['kind'] === 'flag') &&
		typeof value['label'] === 'string' &&
		typeof value['due_day'] === 'string' &&
		(value['state'] === 'open' || value['state'] === 'done' || value['state'] === 'abandoned') &&
		typeof value['entry_kind'] === 'string' &&
		typeof value['entry_client'] === 'string' &&
		isProgress(value['progress']) &&
		typeof value['created_at'] === 'number' &&
		typeof value['updated_at'] === 'number'
	);
};

const isByKind = (value: unknown): value is Record<string, number> => {
	if (!isRecord(value)) return false;
	return Object.values(value).every((count) => typeof count === 'number');
};

const isSheetEntry = (value: unknown): value is SheetEntry => {
	if (!isRecord(value)) return false;
	return (
		typeof value['id'] === 'number' &&
		typeof value['kind'] === 'string' &&
		typeof value['text'] === 'string' &&
		typeof value['client'] === 'string' &&
		typeof value['ref'] === 'string' &&
		(value['minutes'] === null || typeof value['minutes'] === 'number') &&
		typeof value['source'] === 'string' &&
		(value['link'] === null || value['link'] === undefined || isResolvedLink(value['link']))
	);
};

const isSheet = (value: unknown): value is WorkDaySheet => {
	if (!isRecord(value)) return false;
	const totals = value['totals'];
	if (!isRecord(totals)) return false;
	return (
		typeof value['day'] === 'string' &&
		Array.isArray(value['entries']) &&
		value['entries'].every(isSheetEntry) &&
		typeof totals['entries'] === 'number' &&
		(totals['minutes'] === null || typeof totals['minutes'] === 'number') &&
		isByKind(totals['by_kind']) &&
		Array.isArray(value['targets']) &&
		value['targets'].every(isTarget)
	);
};

/** A thrown wire failure, named (the journey module's machine): only
 * `unreachable` is offline; every other named fault is a refusal with no
 * status. */
function thrownRefusal(error: unknown): { status: number | null; fault: WireFault } {
	const fault = faultOf(error);
	if (fault !== 'unreachable') return { status: null, fault };
	return { status: null, fault };
}

/**
 * File one entry (`POST /work/entries`). The day string is the CALLER's local
 * day (`dayString()` in the page's helper); the kernel validates it as a real
 * calendar day and refuses by name otherwise.
 */
export async function createEntry(input: EntryInput): Promise<EntryWrite> {
	try {
		const result = await client.POST('/work/entries', {
			body: {
				day: input.day,
				kind: input.kind,
				text: input.text,
				...(input.client !== undefined ? { client: input.client } : {}),
				...(input.ref !== undefined ? { ref: input.ref } : {}),
				...(input.minutes !== undefined ? { minutes: input.minutes } : {}),
				...(input.link !== undefined ? { link: input.link } : {})
			}
		});
		if (result.response.status === 201) {
			if (!isEntry(result.data)) return { kind: 'malformed' };
			return { kind: 'ok', entry: result.data };
		}
		return { kind: 'refused', status: result.response.status, fault: 'unknown' };
	} catch (error) {
		const thrown = thrownRefusal(error);
		if (thrown.fault === 'unreachable') return { kind: 'offline', fault: thrown.fault };
		return { kind: 'refused', ...thrown };
	}
}

/**
 * Correct one entry (`PATCH /work/entries/{id}`). An unknown id and another
 * person's id are the same 404 — the kernel's probe-blind law, surfaced as a
 * refused outcome with the status.
 */
export async function updateEntry(id: number, patch: EntryPatchInput): Promise<EntryWrite> {
	try {
		const result = await client.PATCH('/work/entries/{id}', {
			params: { path: { id } },
			body: {
				...(patch.text !== undefined ? { text: patch.text } : {}),
				...(patch.client !== undefined ? { client: patch.client } : {}),
				...(patch.ref !== undefined ? { ref: patch.ref } : {}),
				...(patch.minutes !== undefined ? { minutes: patch.minutes } : {}),
				...(patch.kind !== undefined ? { kind: patch.kind } : {}),
				...(patch.link !== undefined ? { link: patch.link } : {})
			}
		});
		if (result.response.status === 200) {
			if (!isEntry(result.data)) return { kind: 'malformed' };
			return { kind: 'ok', entry: result.data };
		}
		return { kind: 'refused', status: result.response.status, fault: 'unknown' };
	} catch (error) {
		const thrown = thrownRefusal(error);
		if (thrown.fault === 'unreachable') return { kind: 'offline', fault: thrown.fault };
		return { kind: 'refused', ...thrown };
	}
}

/**
 * Remove one entry (`DELETE /work/entries/{id}`). Hard delete kernel-side,
 * audited there; the wire answers the removal receipt.
 */
export async function deleteEntry(id: number): Promise<DeleteOutcome> {
	try {
		const result = await client.DELETE('/work/entries/{id}', { params: { path: { id } } });
		if (result.response.status === 200) return { kind: 'ok' };
		return { kind: 'refused', status: result.response.status, fault: 'unknown' };
	} catch (error) {
		const thrown = thrownRefusal(error);
		if (thrown.fault === 'unreachable') return { kind: 'offline', fault: thrown.fault };
		return { kind: 'refused', ...thrown };
	}
}

/**
 * Check in on a flag target (`POST /work/targets/{id}/check-in`): done or not,
 * with an optional note. The LATEST check-in decides the flag.
 */
export async function checkIn(id: number, done: boolean, note?: string): Promise<CheckinOutcome> {
	try {
		const result = await client.POST('/work/targets/{id}/check-in', {
			params: { path: { id } },
			body: { done, ...(note !== undefined && note.length > 0 ? { note } : {}) }
		});
		if (result.response.status === 201) return { kind: 'ok' };
		return { kind: 'refused', status: result.response.status, fault: 'unknown' };
	} catch (error) {
		const thrown = thrownRefusal(error);
		if (thrown.fault === 'unreachable') return { kind: 'offline', fault: thrown.fault };
		return { kind: 'refused', ...thrown };
	}
}

/**
 * The folded day (`GET /work/day-sheet`): entries, totals (minutes null when
 * nothing was recorded — never 0), by-kind counts, and the open targets due
 * on or after the day, each with progress.
 */
export async function readDaySheet(day: string): Promise<SheetRead> {
	try {
		const result = await client.GET('/work/day-sheet', { params: { query: { day } } });
		if (result.response.status !== 200) {
			return { kind: 'refused', status: result.response.status, fault: 'unknown' };
		}
		const data: unknown = result.data;
		if (!isSheet(data)) return { kind: 'malformed' };
		return { kind: 'ok', sheet: data };
	} catch (error) {
		const thrown = thrownRefusal(error);
		if (thrown.fault === 'unreachable') return { kind: 'offline', fault: thrown.fault };
		return { kind: 'refused', ...thrown };
	}
}

/**
 * The share (`POST /work/day-sheet/share`): the explicit act that produces a
 * redacted copy for someone else. References are left out unless asked; the
 * text is the caller's to copy. The kernel audits the act there.
 */
export async function shareDaySheet(day: string, includeRefs = false): Promise<ShareOutcome> {
	try {
		const result = await client.POST('/work/day-sheet/share', {
			body: { day, format: 'markdown', include_refs: includeRefs }
		});
		if (result.response.status !== 200) {
			return { kind: 'refused', status: result.response.status, fault: 'unknown' };
		}
		const data: unknown = result.data;
		if (!isRecord(data) || typeof data['text'] !== 'string') return { kind: 'malformed' };
		return { kind: 'ok', text: data['text'] };
	} catch (error) {
		const thrown = thrownRefusal(error);
		if (thrown.fault === 'unreachable') return { kind: 'offline', fault: thrown.fault };
		return { kind: 'refused', ...thrown };
	}
}
