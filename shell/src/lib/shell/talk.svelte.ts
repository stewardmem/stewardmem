/**
 * Talk: a spoken conversation with the chat. The Mac listens through the
 * core's `shell-talk` helper (Apple's on-device speech recognition), the
 * words go to the chat as an ordinary question, the answer is read aloud
 * with the System Voice, and then it listens again, until the person ends
 * it or says nothing.
 *
 * Only the Mac app can do this; everywhere else `talkAvailable` is false
 * and the page shows no Talk button.
 */
import { native } from './native.js';
import { programs } from './programs.svelte.js';
import { isReading, readAloud, stopReading } from './speech.svelte.js';

type Phase = 'off' | 'starting' | 'listening' | 'answering' | 'speaking';

/** One line from the helper, as the core forwards it. */
type TalkEvent =
	| { event: 'status'; status: string }
	| { event: 'installing'; percent: number }
	| { event: 'listening' }
	| { event: 'partial'; text: string }
	| { event: 'final'; text: string }
	| { event: 'error'; code: string };

/** Why Talk stopped on its own, when the person should know. */
export type TalkFailure = 'microphone' | 'language' | 'failed';

let phase = $state<Phase>('off');
let heard = $state('');
let percent = $state<number | null>(null);
let failure = $state<TalkFailure | null>(null);
const voice = Symbol('talk');
let endListening: ((text: string | null) => void) | null = null;

export const talk = {
	get phase(): Phase {
		return phase;
	},
	/** The words heard so far in this question. */
	get heard(): string {
		return heard;
	},
	/** How far the language download is, while one runs. */
	get percent(): number | null {
		return percent;
	},
	get failure(): TalkFailure | null {
		return failure;
	}
};

/** Whether Talk works here in `locale`. Asks once; downloads nothing. */
export async function talkAvailable(locale: string): Promise<boolean> {
	return (await native<boolean>('talk_available', { locale })) === true;
}

function failureOf(code: string): TalkFailure | null {
	if (code === 'no_speech') return null;
	if (code === 'microphone_denied' || code === 'no_microphone') return 'microphone';
	if (code === 'locale_unsupported' || code === 'model_unavailable') return 'language';
	return 'failed';
}

/** One question: resolves with its words, or `null` when there were none. */
async function listenOnce(locale: string): Promise<string | null> {
	heard = '';
	const { listen } = await import('@tauri-apps/api/event');
	return new Promise((resolve) => {
		let unlisten: (() => void) | null = null;
		const done = (text: string | null) => {
			if (endListening !== done) return;
			endListening = null;
			unlisten?.();
			resolve(text);
		};
		endListening = done;
		void listen<TalkEvent>('talk://event', ({ payload }) => {
			switch (payload.event) {
				case 'installing':
					percent = payload.percent;
					break;
				case 'listening':
					percent = null;
					phase = 'listening';
					break;
				case 'partial':
					heard = payload.text;
					break;
				case 'final':
					heard = payload.text;
					done(payload.text);
					break;
				case 'error':
					failure = failureOf(payload.code);
					done(null);
					break;
			}
		}).then(async (stop) => {
			unlisten = stop;
			if (endListening !== done) return stop();
			// Subscribed before the helper starts, so no event is missed.
			if ((await native<boolean>('talk_listen', { locale })) !== true) fail();
		}, fail);
		/** The core could not listen or could not be heard: Talk ends, named. */
		function fail(): void {
			if (endListening !== done) return;
			failure = 'failed';
			done(null);
			void programs.look();
		}
	});
}

/** Whether Talk was ended; read fresh after every wait, since `stopTalk` can run meanwhile. */
const ended = (): boolean => phase === 'off';

async function speak(text: string, locale: string): Promise<void> {
	if (!(await readAloud(voice, text, locale))) return;
	while (phase === 'speaking' && isReading(voice)) {
		await new Promise((resolve) => setTimeout(resolve, 200));
	}
}

/**
 * Start Talk. `ask` sends a question to the chat and resolves with the
 * answer to read aloud, or `null` when there is nothing to read (a refusal,
 * an error); Talk then stops and the chat shows why.
 */
export async function startTalk(ask: (question: string) => Promise<string | null>, locale: string): Promise<void> {
	if (phase !== 'off') return;
	phase = 'starting';
	failure = null;
	while (!ended()) {
		const question = await listenOnce(locale);
		if (ended()) return;
		if (question === null) return stopTalk();
		phase = 'answering';
		const answer = await ask(question);
		heard = '';
		if (ended()) return;
		if (answer === null) return stopTalk();
		phase = 'speaking';
		await speak(answer, locale);
		if (ended()) return;
		phase = 'starting';
	}
}

/** End Talk: stop listening and reading. The chat keeps what was said. */
export function stopTalk(): void {
	phase = 'off';
	heard = '';
	percent = null;
	endListening?.(null);
	stopReading(voice);
	void native('talk_stop');
}
