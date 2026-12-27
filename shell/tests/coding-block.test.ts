import { fireEvent, render, screen } from '@testing-library/svelte';
import { expect, test } from 'vitest';
import { overwriteGetLocale } from '$paraglide/runtime.js';
import CodingRun from '../src/lib/components/chat/CodingRun.svelte';

test('an_interview_says_it_cannot_open_yet_and_offers_memory', async () => {
	overwriteGetLocale(() => 'nl');
	const objective = 'de ketel is kapot';
	const chosen: string[] = [];
	render(CodingRun, {
		route: { path: 'interview', objective, message: 'English' },
		query: objective,
		approve: async () => ({ kind: 'malformed' }),
		reject: async () => ({ kind: 'rejected' }),
		answerFromMemory: (message: string) => void chosen.push(message)
	});
	expect(screen.getByTestId('chat-coding-route').textContent?.trim()).toBe(
		'Dit is een probleem om met vragen uit te zoeken. Dat kan deze versie nog niet, dus er is niets gestart.'
	);
	await fireEvent.click(screen.getByTestId('chat-coding-memory'));
	expect(chosen).toEqual([objective]);
});
