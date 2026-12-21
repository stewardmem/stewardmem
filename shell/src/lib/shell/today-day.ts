/**
 * The Today page's day helpers (DS-04 commit 4). A PLAIN module on purpose:
 * the day string is a pure function of the clock, and the Svelte eslint
 * preset forbids mutable Date instances inside components and runes modules
 * (`svelte/prefer-svelte-reactivity` — the local-day module's law, reused).
 *
 * The kernel stores the day it is given; the filer's LOCAL day is the
 * shell's. These helpers are the page's only clock, and the title renders
 * the same day string the page sends.
 */

import { localMidnightUnix } from '#lib/shell/local-day.js';

/** The local calendar day, `YYYY-MM-DD`, from a Unix-seconds moment. Pure
 * arithmetic over the local offset — no locale formatting, so the string the
 * page sends is exactly the string the kernel stores and folds. */
export function dayString(unixSeconds: number): string {
	const offsetMs = new Date(unixSeconds * 1000).getTimezoneOffset() * 60_000;
	const localMs = unixSeconds * 1000 - offsetMs;
	const d = new Date(localMs);
	const y = d.getUTCFullYear();
	const m = String(d.getUTCMonth() + 1).padStart(2, '0');
	const day = String(d.getUTCDate()).padStart(2, '0');
	return `${y}-${m}-${day}`;
}

/** Today's day string, for the page's reads and writes. */
export function todayDayString(): string {
	return dayString(Math.floor(Date.now() / 1000));
}

/** The page's human title: "Monday 14 December" in the catalog's shape —
 * the weekday and date, never a locale-formatted sentence the page cannot
 * pin. The month and weekday names come from Intl with the page's own
 * locale; the ORDERS stay fixed. */
export function todayTitle(day: string, locale: string): string {
	const midnight = new Date(`${day}T00:00:00Z`);
	const weekday = new Intl.DateTimeFormat(locale, { weekday: 'long', timeZone: 'UTC' }).format(
		midnight
	);
	const date = new Intl.DateTimeFormat(locale, { day: 'numeric', month: 'long', timeZone: 'UTC' })
		.format(midnight);
	return `${weekday} ${date}`;
}

/** The minutes total as the page renders it: "3 h 33 min" — or `null` when
 * nothing was recorded (the kernel's totals.minutes is null, never 0; the
 * page renders "No time recorded" there, never "0 min"). */
export function minutesLabel(minutes: number | null): string | null {
	if (minutes === null) return null;
	const h = Math.floor(minutes / 60);
	const rem = minutes % 60;
	return h > 0 ? `${h} h ${rem} min` : `${rem} min`;
}

/** The local-midnight boundary, re-exported for the pins (one import site
 * for the clock — the pins drive THIS module, never a second clock). */
export function localMidnight(): number {
	return localMidnightUnix();
}
