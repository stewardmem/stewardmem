/**
 * coreSettings — the settings dialog's sections, contributed IN ORDER: the
 * kernel-origin override, the locale, the kernel token (Tauri only)
 * and the software update (Tauri only). The four were the dialog's inline
 * markup; the dialog now renders `{#each settingsSections}` and the frame
 * carries none of their state — the sections own it (the locale through the
 * shared `#lib/shell/locale` module, whose reader is the frame's clock).
 */

import LocaleSection from '#lib/components/settings/locale-section.svelte';
import UpdateSection from '#lib/components/settings/update-section.svelte';
import AdvancedSection from '#lib/components/settings/advanced-section.svelte';
import ModelSection from '#lib/components/settings/model-section.svelte';
import RerankSection from '#lib/components/settings/rerank-section.svelte';
import SignalSection from '#lib/components/settings/signal-section.svelte';
import RunModeSection from '#lib/components/settings/run-mode-section.svelte';
import ImportSection from '#lib/components/settings/import-section.svelte';
import IngestSection from '#lib/components/settings/ingest-section.svelte';
import AppearanceSection from '#lib/components/settings/appearance-section.svelte';
import MenuBarSection from '#lib/components/settings/menu-bar-section.svelte';
import CloudSection from '#lib/components/settings/cloud-section.svelte';
import PrivacySection from '#lib/components/settings/privacy-section.svelte';
import ProjectsSection from '#lib/components/settings/projects-section.svelte';
import MirrorSection from '#lib/components/settings/mirror-section.svelte';
import SystemSurfacesSection from '#lib/components/settings/system-surfaces-section.svelte';
import type { ExtensionManifest } from './types.js';

export const coreSettings: ExtensionManifest = {
	id: 'coreSettings',
	version: '0.1.2',
	contributes: {
		settingsSections: [
			// UI2 S13 — the model and rerank STATUS surfaces fold into ADVANCED
			// (five categories became three: general, about, advanced). They are
			// read-only fact surfaces; their failure sentences keep a visible
			// home there. The registry's ORDER is unchanged.
			{ id: 'model', component: ModelSection, category: 'advanced' },
			// CG-12: the rerank tier's fact surface sits with the retrieval
			// model's own facts (same category) — the kernel's state echo,
			// hidden in the store edition, which has no reranker; writes never
			// ride here for a kernel the app does not own (P-9).
			{ id: 'rerank', component: RerankSection, category: 'advanced' },
			{ id: 'locale', component: LocaleSection, category: 'general' },
			{ id: 'menu-bar', component: MenuBarSection, category: 'general' },
			// Light or dark, a colour theme, fonts and text size (2026-12-17):
			// its own pane, as in System Settings.
			{ id: 'appearance', component: AppearanceSection, category: 'appearance' },
			// W-2 (the wizard round): "How StewardMem runs" joins General — the
			// gate's one-time decision, re-runnable as a SECTION, not a dialog.
			// Direct channel only: the component renders nothing in the mas
			// build (its commands are compiled out there). UI2 S13: it STAYS in
			// general by default — the move to advanced is the operator's
			// sub-decision (Tier C), not taken.
			{ id: 'runmode', component: RunModeSection, category: 'general' },
			// The workspace import (the D3 card's promise): the store's
			// content crosses only through the tool's report + one named,
			// reversible act. Direct channel only (the mas build compiles
			// the commands out; the section renders inert there).
			{ id: 'import', component: ImportSection, category: 'general' },
			// The knowledge ingest doors (2026-12-12): pasted text, markdown,
			// and PDF through the kernel's own `/ingest/*` routes. The write
			// posture is enforced SERVER-SIDE (the kernel answers 202 with
			// proposals under review), so this section bypasses no human gate
			// and is HTTP-honest in both channels. It sits with the import
			// section's family: the store's content, arriving by name.
			{ id: 'ingest', component: IngestSection, category: 'general' },
			{ id: 'privacy', component: PrivacySection, category: 'general' },
			{ id: 'cloud', component: CloudSection, category: 'general' },
			{ id: 'mirror', component: MirrorSection, category: 'general' },
			{ id: 'system-surfaces', component: SystemSurfacesSection, category: 'general' },
			// UI2 S13: the update surface folds into ABOUT (the version facts'
			// own pane; the 'updates' category retired). The verdict copy —
			// refusals naming both versions — is unchanged.
			{ id: 'update', component: UpdateSection, category: 'about' },
			// The optional Signal gateway module (PLAN_MAS_FORK §1): an optional
			// connect-your-own-gateway surface — describe + detect, nothing more —
			// so it lives with the operator acts, not the onboarding steps.
			{ id: 'signal', component: SignalSection, category: 'advanced' },
			{ id: 'projects', component: ProjectsSection, category: 'advanced' },
			// The operator affordances FOLDED (the operator's UX call,
			// 2026-10-30): origin + token are rotation/override acts — the
			// credential bootstraps automatically, so they are not onboarding
			// steps. One collapsed disclosure instead of two top sections.
			{ id: 'advanced', component: AdvancedSection, category: 'advanced' }
		]
	}
};
