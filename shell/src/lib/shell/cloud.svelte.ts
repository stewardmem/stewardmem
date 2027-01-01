/**
 * May a chat that is too long for this Mac go to Apple's Private Cloud
 * Compute? The person decides: nobody asked yet, yes, or no. Only the App
 * Store edition can use that cloud, so in every other edition, and until the
 * edition is known, the answer is no and nothing is asked.
 */
import { readEdition } from '#lib/api/channel.js';

const KEY = 'stewardmem.cloud';

export type CloudChoice = 'unasked' | 'on' | 'off';

function restore(): CloudChoice {
	try {
		const kept = window.localStorage.getItem(KEY);
		return kept === 'on' || kept === 'off' ? kept : 'unasked';
	} catch {
		return 'unasked';
	}
}

class Cloud {
	choice = $state<CloudChoice>(restore());
	available = $state(false);

	/** The next turn may leave this Mac. */
	get allowed(): boolean {
		return this.available && this.choice === 'on';
	}

	/** The question is still open. */
	get asks(): boolean {
		return this.available && this.choice === 'unasked';
	}

	async load(): Promise<void> {
		this.available = (await readEdition()) === 'mas';
	}

	choose(on: boolean): void {
		this.choice = on ? 'on' : 'off';
		try {
			window.localStorage.setItem(KEY, this.choice);
		} catch {
			// A page that may not store keeps the choice until it closes.
		}
	}

	/** Back to what is stored, for a test that changes it. */
	reset(): void {
		this.available = false;
		this.choice = restore();
	}
}

export const cloud = new Cloud();
