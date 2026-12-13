/**
 * coreWork — the Today surface (the day sheet round, plan 04): the person's
 * own record of what they handled, one entry at a time, with their targets
 * as progress and the one act that copies the sheet for someone else.
 *
 * The nav entry is a NAMED surface contribution with the hidden default:
 * the route exists, the registry lists it, and the sidebar's visibility
 * store decides whether the rail shows it (decision 7, 2026-12-13: Today is
 * HIDDEN by default — enabling it is the person's act through the context
 * menu or the View menu, never a decree).
 */

import CalendarCheckIcon from '@lucide/svelte/icons/calendar-check';
import type { ExtensionManifest } from './types.js';

export const coreWork: ExtensionManifest = {
	id: 'coreWork',
	version: '0.1.0',
	contributes: {
		navEntries: [
			{ id: 'today', route: '/today', labelKey: 'nav.today', Icon: CalendarCheckIcon, order: 1 }
		]
	}
};
