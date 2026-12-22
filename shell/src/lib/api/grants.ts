import { client } from '#lib/api/client.js';
import type { components } from './schema';

export type Grant = components['schemas']['Grant'];

export async function listGrants(): Promise<Grant[] | null> {
	try {
		const { data, response } = await client.GET('/grants');
		return response.status === 200 && data ? data.grants : null;
	} catch {
		return null;
	}
}
