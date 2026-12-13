/**
 * THE DAY SHEET — the Today surface's typed wire (plan 04, DS-04 commit 1).
 *
 * ## THE LAW THIS MODULE IS BUILT FOR
 *
 * **The list is the kernel's fact.** Every read here is a typed call the
 * caller re-issues after any write; the module adds no local state, no
 * optimistic row, no merge. An entry appears when the kernel answers 201 and
 * the page re-reads — the review page's rule (`approve.ts`'s shape).
 *
 * **The person's day is the caller's own.** The caller names the day string
 * (`localMidnightUnix()`'s client, `#lib/shell/local-day.js`); the kernel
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

/** The folded day (WorkDaySheet): entries oldest seq first, totals with the
 * null-not-zero law, and the open targets due on or after the day. */
export interface WorkDaySheet {
	readonly day: string;
	readonly entries: readonly WorkEntry[];
	readonly totals: {
		readonly entries: number;
		readonly minutes: number | null;
		readonly by_kind: Record<string, number>;
	};
	readonly targets: readonly WorkTarget[];
}

/** What filing one entry may take: text, client label, reference, minutes,
 * and the day (the caller's local day string). */
export interface EntryInput {
	readonly day: string;
	readonly kind: EntryKind;
	readonly text: string;
	readonly client?: string;
	readonly ref?: string;
	readonly minutes?: number;
}

/** What correcting one entry may touch; a `null` clears minutes. */
export interface EntryPatchInput {
	readonly text?: string;
	readonly client?: string;
	readonly ref?: string;
	readonly minutes?: number | null;
	readonly kind?: EntryKind;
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

export type TargetsRead =
	| { readonly kind: 'ok'; readonly targets: readonly WorkTarget[] }
	| { readonly kind: 'refused'; readonly status: number | null; readonly fault: WireFault }
	| { readonly kind: 'offline'; readonly fault: WireFault }
	| { readonly kind: 'malformed' };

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

const isSheet = (value: unknown): value is WorkDaySheet => {
	if (!isRecord(value)) return false;
	const totals = value['totals'];
	if (!isRecord(totals)) return false;
	return (
		typeof value['day'] === 'string' &&
		Array.isArray(value['entries']) &&
		value['entries'].every(isEntry) &&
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
				...(input.minutes !== undefined ? { minutes: input.minutes } : {})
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
 * The caller's own page of entries (`GET /work/entries`). With `day`, the one
 * day's page (newest seq first); without it, the recent history. The page
 * reads ONE day: the day sheet read is the caller's fold.
 */
export async function listEntries(
	day: string
): Promise<
	| { readonly kind: 'ok'; readonly entries: readonly WorkEntry[] }
	| { readonly kind: 'refused'; readonly status: number | null; readonly fault: WireFault }
	| { readonly kind: 'offline'; readonly fault: WireFault }
	| { readonly kind: 'malformed' }
> {
	try {
		const result = await client.GET('/work/entries', { params: { query: { day } } });
		if (result.response.status !== 200) {
			return { kind: 'refused', status: result.response.status, fault: 'unknown' };
		}
		const data: unknown = result.data;
		if (
			!isRecord(data) ||
			typeof data['total'] !== 'number' ||
			!Array.isArray(data['entries']) ||
			!data['entries'].every(isEntry)
		) {
			return { kind: 'malformed' };
		}
		return { kind: 'ok', entries: data['entries'] };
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
				...(patch.kind !== undefined ? { kind: patch.kind } : {})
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
 * The caller's own targets with their computed progress (`GET /work/targets`).
 * The page reads them open; the kernel computes progress AT READ, so a
 * corrected entry moves it on the next read with no cache anywhere.
 */
export async function listTargets(): Promise<TargetsRead> {
	try {
		const result = await client.GET('/work/targets', {
			params: { query: { state: 'open' } }
		});
		if (result.response.status !== 200) {
			return { kind: 'refused', status: result.response.status, fault: 'unknown' };
		}
		const data: unknown = result.data;
		if (!isRecord(data) || !Array.isArray(data['targets']) || !data['targets'].every(isTarget)) {
			return { kind: 'malformed' };
		}
		return { kind: 'ok', targets: data['targets'] };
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
