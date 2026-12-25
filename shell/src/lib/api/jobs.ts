import { client } from '#lib/api/client.js';
import type { components } from './schema';

export type Job = components['schemas']['Job'];

export async function readJobs(): Promise<Job[]> {
	try {
		const { data } = await client.GET('/jobs', { params: { query: { limit: 20 } } });
		return data?.jobs ?? [];
	} catch {
		return [];
	}
}
