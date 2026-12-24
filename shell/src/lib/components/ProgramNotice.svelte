<script lang="ts">
	import { m } from '$paraglide/messages.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import { Dialog } from '#lib/components/ui/dialog/index.js';
	import { programRefusal, programs } from '#lib/shell/programs.svelte.js';
</script>

<Dialog
	bind:open={programs.open}
	title={m['program.refused.again']()}
	closeLabel={m['resident.notice.ok']()}
	description={programs.refused
		.map(({ program, code }) => programRefusal(code, program) ?? `${program}: ${code}`)
		.join(' ')}
>
	<div class="flex justify-end">
		<Button data-testid="program-notice-ok" onclick={() => (programs.open = false)}>
			{m['resident.notice.ok']()}
		</Button>
	</div>
</Dialog>
