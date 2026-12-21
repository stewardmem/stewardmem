<script lang="ts">
	import { m } from '$paraglide/messages.js';
	import type { Job } from '#lib/api/jobs.js';
	import { jobs } from '#lib/shell/jobs.svelte.js';

	let { kind }: { kind?: Job['kind'] } = $props();

	const job = $derived(jobs.newest(kind));

	function detail(job: Job): string {
		if (job.state !== 'running' || job.phase === '') return m[`jobs.state.${job.state}`]();
		if (job.total === 0) return job.phase;
		return m['jobs.progress']({ phase: job.phase, done: job.done, total: job.total });
	}
</script>

{#if job !== null}
	<p class="px-2 text-xs text-muted-foreground" role="status" data-testid="job-status">
		{m[`jobs.kind.${job.kind}`]()} · {detail(job)}
	</p>
{/if}
{#if jobs.ended !== null}
	<p class="px-2 text-xs text-muted-foreground" role="status" data-testid="job-ended">
		{m['jobs.ended']({ code: jobs.ended })}
	</p>
{/if}
