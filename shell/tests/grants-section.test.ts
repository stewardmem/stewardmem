import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { beforeEach, describe, expect, test, vi } from 'vitest';
import { render, screen } from '@testing-library/svelte';
import userEvent from '@testing-library/user-event';
import { shellRoot } from './fixtures';

const wire = vi.hoisted(() => ({
	reads: [] as string[],
	grants: [] as unknown[]
}));

vi.hoisted(() => {
	vi.stubGlobal(
		'fetch',
		vi.fn(async (input: RequestInfo | URL) => {
			const request = input instanceof Request ? input : new Request(String(input));
			const url = new URL(request.url);
			wire.reads.push(`${request.method} ${url.pathname}${url.search}`);
			if (request.method === 'GET' && url.pathname === '/grants') {
				return new Response(JSON.stringify({ grants: wire.grants }), {
					status: 200,
					headers: { 'content-type': 'application/json' }
				});
			}
			return new Response('{}', { status: 404 });
		})
	);
});

const core = vi.hoisted(() => ({
	channel: 'direct' as string | Promise<string>,
	os: '27.3',
	calls: [] as string[],
	refuse: '',
	receipt: null as unknown
}));

vi.mock('@tauri-apps/api/core', () => ({
	invoke: vi.fn(async (command: string, args?: Record<string, unknown>) => {
		const given = args ?? {};
		const tail = Object.values(given).join(',');
		core.calls.push(tail ? `${command}:${tail}` : command);
		if (command === 'kernel_proven') return true;
		if (command === 'kernel_token') return 'grants-section-test-token';
		if (command === 'kernel_wire_status') return { kind: 'unknown' };
		if (command === 'build_channel') return core.channel;
		if (command === 'permission_receipt') return core.receipt;
		if (command === 'revoke_folder') {
			wire.grants = (wire.grants as { id: string }[]).filter((grant) => grant.id !== given['id']);
			return null;
		}
		if (command === 'pick_folder') return null;
		if (command === 'open_external_url') {
			if (core.refuse) throw core.refuse;
			return null;
		}
		throw new Error(`unexpected command ${command}`);
	})
}));

vi.mock('$paraglide/messages.js', () => {
	const table = new Proxy(
		{},
		{
			get: (_t, key: string) => (params?: Record<string, unknown>) => {
				const suffix = params ? ` ${Object.values(params).join(' ')}` : '';
				return `${key}${suffix}`;
			}
		}
	);
	return { m: table };
});

vi.mock('#lib/api/capabilities.js', async (importOriginal) => ({
	...(await importOriginal<typeof import('../src/lib/api/capabilities.js')>()),
	platformCapabilities: async () => ({
		os_version: core.os,
		build_channel: core.channel,
		live_activities: false,
		siri: false,
		resident_default: false,
		spotlight: null
	})
}));

import { privacyStep } from '../src/lib/api/capabilities.js';
import PrivacySection from '../src/lib/components/settings/privacy-section.svelte';
import ProjectsSection from '../src/lib/components/settings/projects-section.svelte';
import { noteCredentialChange } from '../src/lib/shell/frame.svelte.js';

const grant = (id: string, root: string, kind: string, light: string | null = null) => ({
	id,
	root,
	kind,
	via: 'panel',
	light,
	light_errno: null,
	light_at: null,
	created_at: 1,
	last_used_at: null,
	revoked_at: null
});

const LISTED = [
	grant('a1', '/Users/u/Notes', 'workspace', 'reading'),
	grant('e1', '/Users/u/Exports', 'export'),
	grant('c1', '/Users/u/Code/garden', 'coding', 'blocked')
];

const receipt = JSON.parse(
	readFileSync(join(shellRoot, 'src-tauri', 'privacy', 'permission-receipt.json'), 'utf8')
) as { rows: { process: string; posture: string }[] };

const codeOf = (file: string): string =>
	readFileSync(join(shellRoot, 'src/lib/components/settings', file), 'utf8')
		.split('\n')
		.filter((line) => !line.trim().startsWith('//'))
		.join('\n');

beforeEach(() => {
	vi.stubGlobal('__TAURI_INTERNALS__', {});
	wire.reads.length = 0;
	wire.grants = [...LISTED];
	core.calls.length = 0;
	core.channel = 'direct';
	core.os = '27.3';
	core.refuse = '';
	core.receipt = receipt;
});

describe('what StewardMem can read, and what it may change', () => {
	test('both_lists_render_from_one_stubbed_grant_list', async () => {
		const privacy = render(PrivacySection);
		await screen.findByText('/Users/u/Notes');
		expect(screen.getByText('/Users/u/Exports')).toBeTruthy();
		expect(screen.queryByText('/Users/u/Code/garden')).toBeNull();
		privacy.unmount();

		render(ProjectsSection);
		const project = await screen.findByText('/Users/u/Code/garden');
		expect(project.closest('li')?.textContent).toContain('settings.import.folders.light.blocked');
		expect(screen.queryByText('/Users/u/Notes')).toBeNull();
		expect(wire.reads.every((read) => read === 'GET /grants')).toBe(true);
		expect(wire.reads.length).toBe(2);
	});

	test('remove_revokes_that_grant_by_id', async () => {
		render(PrivacySection);
		const user = userEvent.setup();
		const row = (await screen.findByText('/Users/u/Notes')).closest('li');
		const remove = row?.querySelector('button');
		expect(remove).toBeTruthy();
		await user.click(remove as HTMLButtonElement);
		await vi.waitFor(() => expect(screen.queryByText('/Users/u/Notes')).toBeNull());
		expect(core.calls.filter((call) => call.startsWith('revoke_folder'))).toEqual([
			'revoke_folder:a1'
		]);
		expect(wire.reads).toEqual(['GET /grants', 'GET /grants']);
		expect(screen.getByText('/Users/u/Exports')).toBeTruthy();
	});

	test('both_lists_read_the_other_store_after_a_run_mode_switch', async () => {
		render(PrivacySection);
		render(ProjectsSection);
		await screen.findByText('/Users/u/Notes');
		await screen.findByText('/Users/u/Code/garden');
		expect(wire.reads).toHaveLength(2);
		wire.grants = [
			grant('a2', '/Users/u/Notes', 'workspace'),
			grant('c2', '/Users/u/Code/kitchen', 'coding')
		];
		noteCredentialChange();
		await screen.findByText('/Users/u/Code/kitchen');
		expect(screen.queryByText('/Users/u/Code/garden')).toBeNull();
		await vi.waitFor(() => expect(screen.queryByText('/Users/u/Exports')).toBeNull());
		expect(wire.reads).toHaveLength(4);
		const remove = screen.getByRole('button', { name: 'settings.grants.removeNamed /Users/u/Notes' });
		await userEvent.setup().click(remove);
		await vi.waitFor(() => expect(core.calls).toContain('revoke_folder:a2'));
	});

	test('add_a_folder_and_add_a_project_pick_through_the_core', async () => {
		const user = userEvent.setup();
		const privacy = render(PrivacySection);
		await screen.findByText('/Users/u/Notes');
		await user.click(await screen.findByTestId('settings-privacy-add'));
		privacy.unmount();
		render(ProjectsSection);
		await screen.findByText('/Users/u/Code/garden');
		await user.click(await screen.findByTestId('settings-projects-add'));
		expect(core.calls.filter((call) => call.startsWith('pick_folder'))).toEqual([
			'pick_folder:workspace',
			'pick_folder:coding'
		]);
	});

	test('the_store_edition_offers_no_project', async () => {
		core.channel = 'mas';
		wire.grants = LISTED.filter((held) => held.kind !== 'coding');
		render(ProjectsSection);
		await vi.waitFor(() => expect(wire.reads).toEqual(['GET /grants']));
		await new Promise((settled) => setTimeout(settled, 20));
		expect(screen.queryByRole('heading', { name: 'settings.projects.heading' })).toBeNull();
		expect(screen.queryByRole('button')).toBeNull();
	});

	test('a_project_an_earlier_store_build_kept_is_listed_until_it_is_removed', async () => {
		core.channel = 'mas';
		render(ProjectsSection);
		const remove = await screen.findByRole('button', {
			name: 'settings.grants.removeNamed /Users/u/Code/garden'
		});
		expect(screen.getByRole('heading', { name: 'settings.projects.heading' })).toBeTruthy();
		expect(screen.queryByTestId('settings-projects-add')).toBeNull();
		await userEvent.setup().click(remove);
		await vi.waitFor(() => expect(core.calls).toContain('revoke_folder:c1'));
		await vi.waitFor(() =>
			expect(screen.queryByRole('heading', { name: 'settings.projects.heading' })).toBeNull()
		);
	});

	test('no_project_is_shown_while_the_edition_is_not_known', async () => {
		let answer: (channel: string) => void = () => {};
		core.channel = new Promise<string>((told) => (answer = told));
		render(ProjectsSection);
		await vi.waitFor(() => expect(core.calls).toContain('build_channel'));
		expect(screen.queryByRole('heading')).toBeNull();
		expect(screen.queryByRole('button')).toBeNull();
		answer('direct');
		await screen.findByTestId('settings-projects-add');
		expect(screen.getByRole('heading', { name: 'settings.projects.heading' })).toBeTruthy();
	});

	test('the_store_edition_names_folder_import_direct_only', async () => {
		core.channel = 'mas';
		render(PrivacySection);
		await screen.findByText('/Users/u/Notes');
		await screen.findByTestId('settings-privacy-store-only');
		expect(screen.queryByTestId('settings-privacy-add')).toBeNull();
	});

	test('the_direct_download_says_macos_does_not_hold_a_folder_to_reading', async () => {
		const direct = render(PrivacySection);
		const said = await screen.findByTestId('settings-privacy-not-enforced');
		expect(said.textContent?.trim()).toBe('settings.privacy.notEnforced');
		direct.unmount();
		core.channel = 'mas';
		render(PrivacySection);
		await screen.findByTestId('settings-privacy-store-only');
		expect(screen.queryByTestId('settings-privacy-not-enforced')).toBeNull();
	});

	test('the_receipt_renders_as_it_stands', async () => {
		render(PrivacySection);
		const shown = await screen.findByTestId('settings-privacy-receipt');
		for (const row of receipt.rows) {
			expect(shown.textContent).toContain(row.process);
			expect(shown.textContent).toContain(row.posture);
		}
	});

	test('the_steps_follow_the_macos_version', async () => {
		for (const [os, branch, text] of [
			['26.4', 'before-27', 'settings.privacy.steps.chosen'],
			['27.2', '27.0', 'settings.privacy.steps.chosen'],
			['27.3', '27.3', 'settings.privacy.steps.limit']
		] as const) {
			core.os = os;
			const shown = render(PrivacySection);
			const steps = await screen.findByTestId('settings-privacy-steps');
			expect(steps.dataset['branch'], os).toBe(branch);
			expect(steps.textContent?.trim(), os).toBe(text);
			shown.unmount();
		}
	});

	test('the_live_activities_switch_is_named_where_macos_has_it', async () => {
		for (const channel of ['direct', 'mas'] as const) {
			core.channel = channel;
			for (const [os, named] of [['26.4', false], ['27.2', false], ['27.3', true], ['28.0', true]] as const) {
				core.os = os;
				const shown = render(PrivacySection);
				await screen.findByTestId('settings-privacy-steps');
				const line = screen.queryByTestId('settings-privacy-live-activities');
				expect(line?.textContent?.trim(), `${channel} ${os}`).toBe(
					named ? 'settings.privacy.liveActivities' : undefined
				);
				shown.unmount();
			}
		}
		for (const [locale, path] of [
			['en', 'System Settings › Menu Bar › Live Activities'],
			['de', 'Systemeinstellungen › Menüleiste › Live-Aktivitäten'],
			['es', 'Ajustes del Sistema › Barra de menús › Actividades en directo'],
			['fr', 'Réglages Système › Barre des menus › Activités en direct'],
			['nl', 'Systeeminstellingen › Menubalk › Live activiteiten']
		]) {
			const catalog = JSON.parse(
				readFileSync(join(shellRoot, `src/lib/i18n/${locale}.json`), 'utf8')
			) as Record<string, string>;
			expect(catalog['settings.privacy.liveActivities'], locale).toContain(path);
		}
	});

	test('the_branch_is_read_from_the_version_alone', () => {
		const table: [string, string][] = [
			['15.7', 'before-27'],
			['26.0', 'before-27'],
			['26.4.1', 'before-27'],
			['27.0', '27.0'],
			['27.2.9', '27.0'],
			['27.3', '27.3'],
			['27.3.1', '27.3'],
			['27.10', '27.3'],
			['28.0', '27.3'],
			['', 'before-27'],
			['27', 'before-27'],
			['27.3 ', 'before-27'],
			['27.3.1.4', 'before-27'],
			['x.y', 'before-27'],
			['99999.1', 'before-27']
		];
		for (const [os, branch] of table) expect(privacyStep(os), os).toBe(branch);
	});

	test('one_button_opens_privacy_and_security_through_the_core', async () => {
		const user = userEvent.setup();
		render(PrivacySection);
		await user.click(await screen.findByTestId('settings-privacy-open'));
		expect(core.calls.filter((call) => call.startsWith('open_external_url'))).toEqual([
			'open_external_url:x-apple.systempreferences:com.apple.preference.security?Privacy'
		]);
	});

	test('the_privacy_policy_is_one_link_on_every_edition', async () => {
		const policy = 'https://stewardmem.com/privacy';
		const user = userEvent.setup();
		for (const channel of ['direct', 'mas'] as const) {
			core.channel = channel;
			core.calls.length = 0;
			const app = render(PrivacySection);
			const link = await screen.findByRole('link', { name: 'settings.privacy.policy' });
			expect(link.getAttribute('href')).toBe(policy);
			const clicked = vi.fn((event: Event) => event.defaultPrevented);
			document.addEventListener('click', clicked, { once: true });
			await user.click(link);
			expect(clicked).toHaveReturnedWith(true);
			expect(core.calls.filter((call) => call.startsWith('open_external_url'))).toEqual([
				`open_external_url:${policy}`
			]);
			app.unmount();
		}
		delete (globalThis as Record<string, unknown>)['__TAURI_INTERNALS__'];
		core.calls.length = 0;
		render(PrivacySection);
		const link = await screen.findByRole('link', { name: 'settings.privacy.policy' });
		expect(link.getAttribute('target')).toBe('_blank');
		expect(link.getAttribute('rel')).toContain('noreferrer');
		link.addEventListener('click', (event) => {
			expect(event.defaultPrevented).toBe(false);
			event.preventDefault();
		});
		await user.click(link);
		expect(core.calls).toEqual([]);
		expect(codeOf('privacy-section.svelte').split(policy)).toHaveLength(2);
	});

	test('a_link_that_did_not_open_says_why', async () => {
		core.refuse = 'chat_link_open_failed: no browser';
		const user = userEvent.setup();
		render(PrivacySection);
		await user.click(await screen.findByRole('link', { name: 'settings.privacy.policy' }));
		await screen.findByText('settings.grants.refused chat_link_open_failed: no browser');
	});

	test('a_browser_shows_no_steps_and_no_screen_names_the_dead_anchor', async () => {
		const app = render(PrivacySection);
		await screen.findByTestId('settings-privacy-steps');
		app.unmount();
		delete (globalThis as Record<string, unknown>)['__TAURI_INTERNALS__'];
		render(PrivacySection);
		await screen.findByText('/Users/u/Notes');
		expect(screen.queryByTestId('settings-privacy-steps')).toBeNull();
		expect(screen.queryByTestId('settings-privacy-open')).toBeNull();
		const catalog = readFileSync(join(shellRoot, 'src/lib/i18n/en.json'), 'utf8');
		for (const text of [catalog, codeOf('privacy-section.svelte'), codeOf('grant-list.svelte')]) {
			expect(text.includes('Privacy_AllFiles')).toBe(false);
		}
	});

	test('the_sections_ask_the_core_only_for_their_commands', () => {
		const commands = (file: string) =>
			[...codeOf(file).matchAll(/(?:native|ask)(?:<[^>]*>)?\(\s*'([^']+)'/g)].map(
				(found) => found[1]
			);
		expect(new Set(commands('grant-list.svelte'))).toEqual(new Set(['pick_folder', 'revoke_folder']));
		expect(new Set(commands('privacy-section.svelte'))).toEqual(
			new Set(['permission_receipt', 'open_external_url'])
		);
		for (const file of ['grant-list.svelte', 'privacy-section.svelte', 'projects-section.svelte']) {
			expect(codeOf(file).includes('invoke('), file).toBe(false);
			expect(codeOf(file).includes('fetch('), file).toBe(false);
		}
	});
});
