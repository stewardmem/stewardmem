import { m } from '$paraglide/messages.js';
import { native } from '#lib/shell/native.js';
import { programRefusal, programs } from '#lib/shell/programs.svelte.js';

export type TermCommand = 'kernel_version' | 'speech_status';
export type TermEntry = { name: TermCommand; takes: 'nothing' | 'locale' };
type Field = { name: string; value: string };
type TermEvent =
	| { kind: 'started'; run: number; command: string }
	| { kind: 'text'; run: number; text: string }
	| { kind: 'fields'; run: number; fields: Field[] }
	| { kind: 'cut'; run: number; code: string }
	| { kind: 'exited'; run: number; status: number }
	| { kind: 'dead'; run: number; code: string; fault: string; next: 'run_again' | 'reinstall' }
	| { kind: 'stopped'; run: number }
	| { kind: 'refused'; code: string };

const MAX_LINES = 200;

class Terminal {
	entries = $state<TermEntry[]>([]);
	lines = $state<string[]>([]);
	live = $state<number | null>(null);

	private say(...lines: string[]): void {
		this.lines = [...this.lines, ...lines].slice(-MAX_LINES);
	}

	heard(event: TermEvent): void {
		switch (event.kind) {
			case 'started':
				this.live = event.run;
				this.lines = [];
				return;
			case 'text':
				this.say(event.text);
				return;
			case 'fields':
				this.say(...event.fields.map((field) => `${field.name}: ${field.value}`));
				return;
			case 'cut':
				this.say(m['term.cut']({ code: event.code }));
				return;
			case 'exited':
				this.live = null;
				this.say(m['term.exited']({ status: event.status }));
				return;
			case 'dead':
				this.live = null;
				this.say(m['term.dead']({ fault: event.fault }), m[`term.next.${event.next}`]());
				return;
			case 'stopped':
				if (this.live === event.run) this.live = null;
				this.say(m['term.stopped']());
				return;
			case 'refused':
				this.say(m['term.refused']({ code: event.code }));
				if (programRefusal(event.code) !== null) void programs.look();
		}
	}

	async start(): Promise<() => void> {
		const entries = await native<TermEntry[]>('term_commands');
		if (entries === null) return () => {};
		this.entries = entries;
		const { listen } = await import('@tauri-apps/api/event');
		return listen<TermEvent>('term', ({ payload }) => this.heard(payload));
	}

	run(command: TermCommand, param: string): void {
		void native('term_run', { command, param });
	}

	send(line: string): void {
		void native('term_send', { line });
	}

	stop(): void {
		void native('term_stop');
	}
}

export const terminal = new Terminal();
