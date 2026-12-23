import { stripInvisible } from '#lib/sanitize.js';

export function reasonOf(error: unknown): string {
	if (error instanceof Error) return stripInvisible(error.message);
	if (typeof error !== 'object' || error === null) return stripInvisible(String(error));
	const { refusal, ...facts } = error as Record<string, unknown>;
	const named = Object.entries(facts).map(
		([name, value]) => `${name} ${typeof value === 'string' ? value : JSON.stringify(value)}`
	);
	const parts = [refusal === undefined ? '' : String(refusal), named.join(', ')];
	return stripInvisible(parts.filter((part) => part !== '').join(': '));
}
