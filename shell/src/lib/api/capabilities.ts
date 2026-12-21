import { buildChannel, type BuildChannel } from '#lib/api/channel.js';
import { native } from '#lib/shell/native.js';

export type PlatformCapabilities = {
	os_version: string;
	build_channel: BuildChannel;
	live_activities: boolean;
	siri: boolean;
	resident_default: boolean;
};

let asked: Promise<PlatformCapabilities> | undefined;

export function platformCapabilities(): Promise<PlatformCapabilities> {
	return (asked ??= ask());
}

async function ask(): Promise<PlatformCapabilities> {
	const told = await native<PlatformCapabilities>('platform_capabilities');
	if (told) return told;
	const build_channel = await buildChannel();
	return { os_version: '', build_channel, live_activities: false, siri: false, resident_default: false };
}
