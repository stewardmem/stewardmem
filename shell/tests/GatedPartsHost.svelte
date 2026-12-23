<script lang="ts">
	import KernelGate from '../src/lib/components/KernelGate.svelte';
	import AnswerActions from '../src/lib/components/chat/AnswerActions.svelte';
	import { Dialog } from '../src/lib/components/ui/dialog/index.js';

	let { asking = false }: { asking?: boolean } = $props();
</script>

<KernelGate>
	<AnswerActions answer="Two cups a day." at={0} now={0} />
	<Dialog open={asking} title="Forget this chat?" />
</KernelGate>
