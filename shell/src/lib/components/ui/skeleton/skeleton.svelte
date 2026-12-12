<script lang="ts">
	import { cn } from '#lib/utils.js';

	let { class: className = '', ...rest } = $props();
</script>

<div
	data-slot="skeleton"
	class={cn('animate-pulse rounded-md bg-muted motion-reduce:animate-none', className)}
	{...rest}
></div>
