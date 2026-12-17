/** "17 hours ago", in the reader's language: `Intl.RelativeTimeFormat`, never
 * a hand-written sentence. */
export function relativeTime(unixSeconds: number, locale: string, nowMs = Date.now()): string {
	const rtf = new Intl.RelativeTimeFormat(locale, { numeric: 'auto' });
	const deltaSeconds = unixSeconds - Math.floor(nowMs / 1000);
	const minutes = Math.round(deltaSeconds / 60);
	if (Math.abs(minutes) < 60) return rtf.format(minutes, 'minute');
	const hours = Math.round(deltaSeconds / 3600);
	if (Math.abs(hours) < 24) return rtf.format(hours, 'hour');
	const days = Math.round(deltaSeconds / 86400);
	if (Math.abs(days) < 30) return rtf.format(days, 'day');
	return rtf.format(Math.round(deltaSeconds / (86400 * 30)), 'month');
}
