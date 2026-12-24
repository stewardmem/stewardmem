import { m } from '$paraglide/messages.js';
import { armBearer, refreshBearer } from '#lib/api/bootstrap.js';
import { followKernel } from '#lib/api/client.js';
import { programRefusal } from '#lib/shell/programs.svelte.js';

export const START_POLL_MS = 2_000;
export const START_LIMIT_MS = 120_000;

type Invoker = (command: string, args?: Record<string, unknown>) => Promise<unknown>;

export interface StartDto {
	state: string;
	kind?: string | null;
	lastError?: string | null;
	dataRoot?: string | null;
	base?: string | null;
	proven?: boolean | null;
}

export type AppStart<T extends StartDto> =
	| { kind: 'started'; status: T }
	| { kind: 'stillStarting'; status: T }
	| { kind: 'tokenUnavailable'; status: T }
	| { kind: 'other'; status: T };

/** The app posture's start: `kernel_start` again every 2 s while the core
 * says `starting`, for at most 2 minutes; a started kernel is followed and
 * its bearer read before the app talks to it. */
export async function startAppKernel<T extends StartDto>(
	invoke: Invoker,
	consent: boolean
): Promise<AppStart<T>> {
	const deadline = Date.now() + START_LIMIT_MS;
	let status = (await invoke('kernel_start', { consent })) as T;
	while (status.state === 'starting' && Date.now() < deadline) {
		await new Promise((res) => setTimeout(res, START_POLL_MS));
		status = (await invoke('kernel_start', { consent })) as T;
	}
	if (status.state === 'starting') return { kind: 'stillStarting', status };
	if (status.proven === false) {
		return { kind: 'other', status: { ...status, state: 'refused', kind: 'unproven' } };
	}
	if (status.state === 'started' || status.state === 'alreadyRunning') {
		followKernel(status);
		armBearer();
		return (await refreshBearer()) ? { kind: 'started', status } : { kind: 'tokenUnavailable', status };
	}
	return { kind: 'other', status };
}

export function kernelRefusal(kind: string): string {
	switch (kind) {
		case 'mismatch':
			return m['gate.refused.mismatch']();
		case 'foreign':
			return m['gate.refused.foreign']();
		case 'unproven':
			return m['gate.refused.unproven']();
		case 'noFreePort':
			return m['gate.refused.noFreePort']();
		case 'inconsistent':
			return m['gate.refused.inconsistent']();
		case 'missingSidecar':
			return m['gate.refused.missingSidecar']();
		case 'missingProvenance':
			return m['gate.refused.missingProvenance']();
		case 'tokenUnavailable':
			return m['gate.refused.tokenUnavailable']();
		case 'consentRefused':
			return m['gate.refused.consentRefused']();
		case 'insecureAuthFile':
			return m['gate.refused.insecureAuthFile']();
		case 'startTimeout':
			return m['gate.refused.startTimeout']();
		case 'kernelExited':
			return m['gate.refused.kernelExited']();
		case 'kernelLost':
			return m['gate.refused.kernelLost']();
		case 'stillStarting':
			return m['gate.refused.stillStarting']();
		case 'serviceTimeout':
			return m['gate.refused.serviceTimeout']();
		case 'unanswered':
			return m['gate.refused.unanswered']();
		case 'filesystem':
			return m['gate.refused.filesystem']();
		case 'spawnFailed':
			return m['gate.refused.spawnFailed']();
		case 'statusFailed':
			return m['gate.refused.statusFailed']();
		case 'startFailed':
			return m['gate.refused.startFailed']();
		default:
			return programRefusal(kind) ?? m['gate.refused.unknown']();
	}
}
