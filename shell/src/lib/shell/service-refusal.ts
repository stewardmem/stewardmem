import { m } from '$paraglide/messages.js';
import { programRefusal } from '#lib/shell/programs.svelte.js';

export interface ServiceRefused {
	kind?: string | null;
	holder?: string | null;
	holderKind?: string | null;
}

const HOLDERS: Record<string, () => string> = {
	kernel: m['posture.holder.kernel'],
	foreign: m['posture.holder.foreign'],
	unanswered: m['posture.holder.unanswered']
};

const REASONS: Record<string, () => string> = {
	consentRefused: m['gate.refused.consentRefused'],
	versionMismatch: m['gate.refused.mismatch'],
	missingSidecar: m['gate.refused.missingSidecar'],
	provenanceMissing: m['gate.refused.missingProvenance'],
	tokenUnavailable: m['posture.refused.keychain'],
	serviceDidNotAnswer: m['posture.refused.noAnswer'],
	launchctl: m['posture.refused.launchctl'],
	filesystem: m['posture.refused.filesystem'],
	agentStillRunning: m['posture.refused.stillRunning'],
	foreignProgram: m['posture.refused.foreignProgram']
};

export function serviceRefusal(
	{ kind, holder, holderKind }: ServiceRefused,
	frame: (told: { error: string }) => string
): string {
	if (kind === 'unproven') return m['gate.refused.unproven']();
	if (kind === 'portHeld') {
		return m['posture.outcome.portHeld']({ holder: HOLDERS[holderKind ?? '']?.() ?? holder ?? '' });
	}
	return programRefusal(kind) ?? frame({ error: (REASONS[kind ?? ''] ?? m['posture.refused.other'])() });
}
