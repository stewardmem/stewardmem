<script lang="ts">
	import KernelGate from '../src/lib/components/KernelGate.svelte';
	import ResidentNotice from '../src/lib/components/ResidentNotice.svelte';
	import ChatInFrame from './ChatInFrameHost.svelte';
</script>

<KernelGate>
	<ChatInFrame />
</KernelGate>
<ResidentNotice />
