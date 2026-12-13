import { afterAll, expect, test, vi } from 'vitest';

/**
 * The Today page's day helpers (DS-04 commit 7, pin T5). ISOLATED from the
 * component pins on purpose: the zone flip needs `vi.resetModules()` to
 * re-read `today-day.js` with the new TZ, and resetting a shared file's
 * registry would strand the mounted pages on a second Svelte runtime (the
 * effect_orphan class). This file owns its own module graph and renders
 * nothing.
 *
 * THE LAW: the kernel has no timezone; the filer's LOCAL day is the shell's.
 * At a fixed clock near midnight, two zones across the Date line disagree —
 * and the string the page sends is exactly the string the kernel stores and
 * folds.
 */

const realTZ = process.env.TZ;

afterAll(() => {
	vi.resetModules();
	if (realTZ !== undefined) process.env.TZ = realTZ;
	else delete process.env.TZ;
});

test('the_day_string_is_the_local_day', async () => {
	const { todayDayString, minutesLabel, localMidnight } = await import(
		'../src/lib/shell/today-day.js'
	);
	// The same instant lands on different local days across the Date line.
	process.env.TZ = 'Pacific/Kiritimati'; // UTC+14
	const east = todayDayString(1_766_000_000);
	process.env.TZ = 'Pacific/Midway'; // UTC-11
	const west = todayDayString(1_766_000_000);
	expect(east, 'east of the line').not.toEqual(west);
	expect(east).toMatch(/^\d{4}-\d{2}-\d{2}$/);
	expect(west).toMatch(/^\d{4}-\d{2}-\d{2}$/);

	// The minutes label: "3 h 33 min" for 213; "33 min" under an hour; null
	// stays null (the page renders "No time recorded", never "0 min").
	expect(minutesLabel(213)).toBe('3 h 33 min');
	expect(minutesLabel(33)).toBe('33 min');
	expect(minutesLabel(null)).toBeNull();

	// The local-midnight re-export is the page's ONE clock import.
	expect(typeof localMidnight()).toBe('number');
});
