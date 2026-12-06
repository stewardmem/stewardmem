/**
 * THE CODING RUN'S DECISION — approve or reject the change set a coding
 * run filed, from the conversation that started it.
 *
 * ## THE LAW THIS MODULE IS BUILT FOR
 *
 * **Nothing is written to the user's files without a yes, and the yes is
 * for the bytes that were shown.** The approve carries the digest the run's
 * `proposal_ready` frame named; the kernel re-derives it from the stored
 * row, re-checks the run's copy and the user's own files, and refuses by
 * name when anything moved. This module only reports what the kernel said:
 * `applied` with the paths it wrote, or the named refusal, never a guess.
 *
 * Reject is the other answer to the same question: the proposal is
 * declined, the run's copy is removed, and nothing in the user's files
 * changes. Both verbs keep the kernel's own role gates.
 */

import { client } from '#lib/api/client.js';
import { faultOf } from '#lib/api/wire-fault.js';
import type { WireFault } from '#lib/api/client.js';

export type ChangeSetOutcome =
	| { readonly kind: 'applied'; readonly project: string; readonly paths: readonly string[] }
	| { readonly kind: 'refused'; readonly status: number | null; readonly code: string; readonly message: string | null }
	| { readonly kind: 'offline'; readonly fault: WireFault }
	| { readonly kind: 'malformed' };

export type RejectOutcome =
	| { readonly kind: 'rejected' }
	| { readonly kind: 'refused'; readonly status: number | null }
	| { readonly kind: 'offline'; readonly fault: WireFault };

function namedError(body: unknown): { code: string; message: string | null } {
	if (typeof body === 'object' && body !== null && 'error' in body) {
		const error = (body as { error: unknown }).error;
		if (typeof error === 'object' && error !== null) {
			const code = (error as { code?: unknown }).code;
			const message = (error as { message?: unknown }).message;
			return {
				code: typeof code === 'string' ? code : '',
				message: typeof message === 'string' ? message : null
			};
		}
	}
	return { code: '', message: null };
}

/** Approve a coding run's change set with the digest its proposal frame
 * carried. The kernel applies it to the project, or refuses by name. */
export async function approveChangeSet(id: number, digest: string): Promise<ChangeSetOutcome> {
	try {
		const result = await client.POST('/proposals/{id}/approve', {
			params: { path: { id }, query: { digest } }
		});
		if (result.response.status !== 200) {
			const { code, message } = namedError(result.error);
			return { kind: 'refused', status: result.response.status, code, message };
		}
		const data = result.data as Record<string, unknown> | undefined;
		const project = data?.['project'];
		const applied = data?.['applied'];
		if (
			data?.['kind'] !== 'coding_change_set' ||
			typeof project !== 'string' ||
			!Array.isArray(applied) ||
			!applied.every((p) => typeof p === 'string')
		) {
			return { kind: 'malformed' };
		}
		return { kind: 'applied', project, paths: applied as string[] };
	} catch (error) {
		const fault = faultOf(error);
		if (fault === 'unreachable') return { kind: 'offline', fault };
		return { kind: 'refused', status: null, code: '', message: null };
	}
}

/** Decline a coding run's change set: nothing is written, and the kernel
 * removes the run's copy. */
export async function rejectChangeSet(id: number): Promise<RejectOutcome> {
	try {
		const result = await client.POST('/proposals/{id}/reject', {
			params: { path: { id } }
		});
		if (result.response.status !== 200) {
			return { kind: 'refused', status: result.response.status };
		}
		return { kind: 'rejected' };
	} catch (error) {
		const fault = faultOf(error);
		if (fault === 'unreachable') return { kind: 'offline', fault };
		return { kind: 'refused', status: null };
	}
}
