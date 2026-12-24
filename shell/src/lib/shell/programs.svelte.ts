import { m } from '$paraglide/messages.js';
import { native } from '#lib/shell/native.js';

type Refused = { program: string; code: string };

export function programRefusal(code: string | null | undefined, program = 'brain-server'): string | null {
	if (code === 'sidecar_signature_mismatch') return m['program.refused.mismatch']({ program });
	if (code === 'sidecar_signature_unreadable') return m['program.refused.unreadable']({ program });
	return null;
}

class Programs {
	open = $state(false);
	refused = $state<Refused[]>([]);

	async look(): Promise<void> {
		const refused = await native<Refused[]>('programs_refused');
		if (refused === null || refused.length === 0) return;
		this.refused = refused;
		this.open = true;
	}
}

export const programs = new Programs();
