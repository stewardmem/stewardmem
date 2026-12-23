import { readJobs, type Job } from '#lib/api/jobs.js';
import { native } from '#lib/shell/native.js';

type JobEvent = { kind: 'open' } | { kind: 'job'; job: Job } | { kind: 'ended'; code: string };

const MAX_JOBS = 200;

class Jobs {
	list = $state<Job[]>([]);
	ended = $state<string | null>(null);

	keep(job: Job): void {
		this.list = [job, ...this.list.filter((kept) => kept.id !== job.id)].slice(0, MAX_JOBS);
	}

	newest(kind?: Job['kind']): Job | null {
		return this.list.find((job) => kind === undefined || job.kind === kind) ?? null;
	}

	async start(): Promise<() => void> {
		this.list = await readJobs();
		const kept = (await native<Job[]>('jobs_snapshot')) ?? [];
		for (const job of [...kept].reverse()) this.keep(job);
		if (typeof window === 'undefined' || !('__TAURI_INTERNALS__' in window)) return () => {};
		const { listen } = await import('@tauri-apps/api/event');
		return listen<JobEvent>('job', ({ payload }) => {
			if (payload.kind === 'open') {
				this.ended = null;
			} else if (payload.kind === 'job') {
				this.ended = null;
				this.keep(payload.job);
			} else {
				this.ended = payload.code;
			}
		});
	}
}

export const jobs = new Jobs();
