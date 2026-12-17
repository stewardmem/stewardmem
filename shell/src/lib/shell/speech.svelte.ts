/**
 * Read aloud. In the Mac app the core speaks with the System Voice, the one
 * chosen in System Settings; elsewhere the web engine's speech does. One
 * reader at a time: `owner` is whoever asked, so its button can show Stop.
 */
import { native } from './native.js';

let reading = $state<symbol | null>(null);
let poll: ReturnType<typeof setInterval> | undefined;

export function isReading(owner: symbol): boolean {
	return reading === owner;
}

function finish(owner: symbol): void {
	if (reading !== owner) return;
	clearInterval(poll);
	reading = null;
}

export async function readAloud(owner: symbol, text: string, lang: string): Promise<boolean> {
	if (reading !== null) stopReading(reading);
	if (await native<boolean>('speak', { text, lang })) {
		reading = owner;
		// The core has no event for "finished"; ask while it speaks.
		clearInterval(poll);
		poll = setInterval(() => {
			void native<boolean>('is_speaking').then((speaking) => {
				if (!speaking) finish(owner);
			});
		}, 400);
		return true;
	}
	if (!('speechSynthesis' in window)) return false;
	const utterance = new SpeechSynthesisUtterance(text);
	utterance.lang = lang;
	utterance.onend = utterance.onerror = () => finish(owner);
	reading = owner;
	window.speechSynthesis.speak(utterance);
	return true;
}

export function stopReading(owner: symbol): void {
	if (reading !== owner) return;
	finish(owner);
	void native('stop_speaking');
	if ('speechSynthesis' in window) window.speechSynthesis.cancel();
}
