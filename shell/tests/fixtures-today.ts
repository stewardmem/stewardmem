import { expect } from 'vitest';

/**
 * The comparison, extracted so the planted-miss control in
 * `today-page.test.ts` (T8) can run the SAME checker over synthetic catalogs
 * — a check that cannot fail is the one defect a structural pin must never
 * have. Mirrors `i18n-parity.test.ts`'s own extractor (the message names the
 * locale and the law: paraglide's fallback map serves the BASE LOCALE for a
 * missing key, so absence is silent at runtime and only the test sees it).
 */
export function expectSameKeySet(enKeys: string[], locale: string, keys: string[]): void {
	expect(
		keys,
		`locale ${locale} diverges from en — paraglide would silently serve English`
	).toEqual(enKeys);
}
