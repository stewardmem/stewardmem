<script lang="ts">
	import { m } from '$paraglide/messages.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import { Dialog } from '#lib/components/ui/dialog/index.js';
	import { menuBar } from '#lib/shell/menu-bar.svelte.js';
</script>

<Dialog
	bind:open={menuBar.open}
	title={m['resident.notice.title']()}
	description={m['resident.notice.body']()}
	closeLabel={m['resident.notice.ok']()}
>
	<div class="flex justify-end">
		<Button data-testid="resident-notice-ok" onclick={() => (menuBar.open = false)}>
			{m['resident.notice.ok']()}
		</Button>
	</div>
</Dialog>
