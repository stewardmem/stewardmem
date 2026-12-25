import { buildChannel, type BuildChannel } from '#lib/api/channel.js';
import { native } from '#lib/shell/native.js';

export type PlatformCapabilities = {
	os_version: string;
	build_channel: BuildChannel;
	live_activities: boolean;
	siri: boolean;
	resident_default: boolean;
	spotlight: string | null;
};

let asked: Promise<PlatformCapabilities> | undefined;

export function platformCapabilities(): Promise<PlatformCapabilities> {
	return (asked ??= ask());
}

async function ask(): Promise<PlatformCapabilities> {
	const told = await native<PlatformCapabilities>('platform_capabilities');
	if (told) return told;
	const build_channel = await buildChannel();
	return { os_version: '', build_channel, live_activities: false, siri: false, resident_default: false, spotlight: null };
}

export type PrivacyStep = 'before-27' | '27.0' | '27.3';

export function privacyStep(osVersion: string): PrivacyStep {
	const parts = /^(\d{1,4})\.(\d{1,4})(?:\.\d{1,4})?$/.exec(osVersion);
	if (!parts) return 'before-27';
	const major = Number(parts[1]);
	const minor = Number(parts[2]);
	if (major > 27 || (major === 27 && minor >= 3)) return '27.3';
	return major === 27 ? '27.0' : 'before-27';
}
