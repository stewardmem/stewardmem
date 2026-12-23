import { afterEach, expect, test, vi } from 'vitest';

const core = vi.hoisted(() => ({ asked: [] as string[], answers: {} as Record<string, unknown> }));
vi.mock('@tauri-apps/api/core', () => ({
	invoke: vi.fn(async (command: string) => {
		core.asked.push(command);
		if (command in core.answers) return core.answers[command];
		throw new Error(`refused: ${command}`);
	})
}));

async function told(answers: Record<string, unknown> | null) {
	vi.resetModules();
	core.asked = [];
	core.answers = answers ?? {};
	if (answers) (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
	const { platformCapabilities } = await import('../src/lib/api/capabilities');
	return [await platformCapabilities(), await platformCapabilities()] as const;
}

afterEach(() => {
	delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
});

test('the_page_asks_the_core_once_and_repeats_its_answer', async () => {
	const answer = { os_version: '27.3', build_channel: 'mas', live_activities: true, siri: true };
	expect(await told({ platform_capabilities: answer })).toEqual([answer, answer]);
	expect(core.asked).toEqual(['platform_capabilities']);
});

test('a_browser_or_an_older_core_has_neither_capability', async () => {
	const none = {
		os_version: '',
		live_activities: false,
		siri: false,
		resident_default: false,
		spotlight: null
	};
	expect((await told(null))[0]).toEqual({ ...none, build_channel: 'pwa' });
	expect((await told({ build_channel: 'direct' }))[0]).toEqual({ ...none, build_channel: 'direct' });
});
