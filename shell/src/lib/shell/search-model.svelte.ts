import { m } from '$paraglide/messages.js';
import { startAppKernel } from '#lib/shell/app-kernel.js';
import { noteCredentialChange } from '#lib/shell/frame.svelte.js';
import { ask as command, native } from '#lib/shell/native.js';

interface Status {
	asks: boolean;
	owned: boolean;
	bytes: number;
	host: string;
}

interface Outcome {
	outcome: string;
	posture?: string | null;
}

export const NOT_READY = 'model_not_ready';

export function notReady(): string {
	return m['save.refused.model']({ place: m['settings.model.heading']() });
}

class SearchModel {
	open = $state(false);
	busy = $state(false);
	failed = $state(false);
	starts = $state(0);
	status = $state<Status | null>(null);
	asked = false;

	get terms(): string {
		if (this.status === null) return '';
		const { bytes, host } = this.status;
		return m['search.ask.body']({ host, size: Math.round(bytes / 1_000_000) });
	}

	async look(): Promise<void> {
		this.status = await native<Status>('search_model_status');
	}

	async ask(): Promise<void> {
		if (this.asked) return;
		this.asked = true;
		await this.look();
		this.open = this.status?.asks === true;
	}

	async download(): Promise<void> {
		if (this.busy) return;
		this.busy = true;
		this.failed = false;
		try {
			const { outcome, posture } = await command<Outcome>('search_model_download');
			this.failed = !['restarted', 'starting', 'saved'].includes(outcome);
			if (!this.failed && posture === 'app') {
				const { kind } = await startAppKernel(command, false);
				this.failed = kind !== 'started' && kind !== 'stillStarting';
			}
			noteCredentialChange();
		} catch {
			this.failed = true;
		}
		await this.look();
		this.busy = false;
		this.open = this.open && this.failed;
		this.starts += 1;
	}
}

export const searchModel = new SearchModel();
