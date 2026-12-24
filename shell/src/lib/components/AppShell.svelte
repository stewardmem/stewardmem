<script lang="ts">
	// The app chrome — the frame every surface renders inside, shaped after
	// the harness it borrows from: a sidebar column (brand + kernel version,
	// "New chat", the surface list, the store's facts) beside a main column
	// (the surface, then a one-line status bar). The conversation is the home
	// surface and the first entry in the list; every other surface is one
	// click away and one ⌘K away. The settings panel stays a dialog — its
	// four sections are the registry's `settingsSections` — and the palette
	// stays in-page — no OS global shortcut.
	//
	// The frame carries NO surface literals: the sidebar's entries, the
	// palette's navigate group, the dialog's sections and the status bar's
	// context chain all render from the extension registry (Tier A, plan 26)
	// — ONE source. The frame's OWN chrome stays here: the review badge (the
	// exception control keyed on the review entry's id), the `/decisions`
	// palette item (an operator surface, deliberately not a nav entry), the
	// Settings entry (it opens frame state), the session region, and the
	// facts foot.
	//
	// Chrome states facts it has read and never guesses them: the review
	// count rides the Review entry only while the queue read returned rows,
	// the sidebar's integrity line says "not verified" until the chain read
	// answered, and the status bar's model is the one the kernel reported.
	import { m } from '$paraglide/messages.js';
	import { SIDEBAR_DEFAULT, SIDEBAR_MAX, SIDEBAR_MIN, sidebarLayout } from '#lib/shell/sidebar-layout.svelte.js';
	import { sidebarVisibility, type SurfaceVisibility } from '#lib/shell/sidebar-visibility.svelte.js';
	import { nativeMenusAvailable, popupNativeContextMenu, SURFACES, syncNativeSurfaceMenu } from '#lib/shell/sidebar-context-menu.js';
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { ListTreeIcon, MessageSquareIcon, PanelLeftIcon, PencilIcon, ComposeIcon, SettingsIcon, Trash2Icon } from '#lib/icons.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import { CommandPalette, type PaletteGroup } from '#lib/components/ui/command/index.js';
	import { Dialog } from '#lib/components/ui/dialog/index.js';
	import { fetchKernelFacts } from '#lib/api/kernel-facts.js';
	import { verifyAuditChain } from '#lib/api/audit.js';
	import { fetchPendingQueue } from '#lib/queue/client.js';
	import { wireFaultMessage } from '#lib/api/wire-fault.js';
	import { jobs } from '#lib/shell/jobs.svelte.js';
	import {
		classifyWireFault,
		clearWireFault,
		currentWireFault
	} from '#lib/chat/wire-status.svelte.js';
	import {
		activate as activateSession,
		currentActiveKey,
		currentSessions,
		fresh as freshSession,
		refresh as refreshSessions,
		remove as removeSession,
		rename as renameSession,
		sessionGroupOf,
		type SessionGroup,
		type SessionSummary
	} from '#lib/shell/sessions.svelte.js';
	import { relativeTime } from '#lib/shell/relative-time.js';
	import { sideChat, terminalShown } from '#lib/shell/side-chat.svelte.js';
	import SideChat from '#lib/components/chat/SideChat.svelte';
	import { terminal } from '#lib/shell/terminal.svelte.js';
	import TerminalPanel from '#lib/components/chat/terminal-panel.svelte';
	import { onMount } from 'svelte';
	import { currentLocaleCode } from '#lib/shell/locale.svelte.js';
	import {
		currentCredentialEpoch,
		currentKernelFacts,
		recordKernelFacts,
		startNewConversation
	} from '#lib/shell/frame.svelte.js';
	import { navEntries, resolveStatusContext } from '#lib/extensions/registry.js';
	import { pageHeld } from '#lib/shell/page-held.js';

	let paletteOpen = $state(false);
	// The settings is a PAGE (/settings — the ChatGPT-desktop shape); the
	// frame has no settings state at all: the foot, the native ⌘,/menu
	// event, and the palette all NAVIGATE.

	let { children } = $props();
	const held = pageHeld();
	const side = $derived(sideChat());
	const term = $derived(terminalShown() && terminal.entries.length > 0);

	onMount(() => {
		const listening = terminal.start();
		return () => void listening.then((stop) => stop());
	});

	function onKeydown(event: KeyboardEvent): void {
		if (held()) return;
		if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 'k') {
			event.preventDefault();
			paletteOpen = !paletteOpen;
		}
	}

	// ── the surface list ──────────────────────────────────────────────────
	//
	// The registry's navEntries (coreChat, coreMemory, coreReview, coreAudit,
	// coreGovernance) — the conversation first, then the surfaces a
	// conversation cites. `/decisions` is deliberately NOT a nav entry (the
	// census module-load guard and the registry's route union both refuse
	// one): the decision-run listing is an operator surface reached from the
	// palette and from Governance, not a daily destination.

	const activePath = $derived(page.url?.pathname ?? '/');

	/** The home entry matches exactly; every other entry owns its subtree. */
	function isActive(route: string): boolean {
		if (route === '/') return activePath === '/';
		return activePath === route || activePath.startsWith(`${route}/`);
	}

	const activeLabel = $derived.by(() => {
		const entry = navEntries.find((item) => isActive(item.route));
		return entry === undefined ? m['shell.brand']() : m[entry.labelKey]();
	});

	// The document title names the surface on screen, the way a browser tab
	// would; the home surface carries the brand.
	$effect(() => {
		document.title = activeLabel;
	});

	// ── the sidebar's width: open or rail ─────────────────────────────────
	//
	// Collapsed is a rail of icons with their names in the accessible tree;
	// the choice persists for the session only (sessionStorage, like the
	// locale), so a fresh launch opens the sidebar the way the design does.
	const SIDEBAR_KEY = 'shell.sidebar';

	// The sidebar's layout (the dsh AppFrame pattern): the width preference
	// persists, collapse keeps the preference, and the drag base freezes per
	// gesture. The collapsed flag remains session-scoped here (sessionStorage)
	// while the WIDTH is the persisted preference (localStorage) — collapse is
	// a session posture, the width is a preference.
	const layout = sidebarLayout;
	let collapsed = $state(false);
	// The browser fallback's context-menu position (Tauri uses the NATIVE
	// menu instead; this is only for the no-menu runtime).
	let browserMenu = $state<{ x: number; y: number } | null>(null);
	// The divider gesture's pointer anchor (clientX at drag start — see the
	// divider's handlers; movementX is 0 in WKWebView outside pointer lock).
	let dividerStartX = $state(0);

	$effect(() => {
		try {
			collapsed = sessionStorage.getItem(SIDEBAR_KEY) === 'collapsed';
		} catch {
			// private mode: the sidebar opens
		}
	});

	function toggleSidebar(): void {
		collapsed = !collapsed;
		layout.toggle();
		try {
			sessionStorage.setItem(SIDEBAR_KEY, collapsed ? 'collapsed' : 'open');
		} catch {
			// private mode: the choice stays live for this session only
		}
	}

	function newChat(): void {
		startNewConversation();
		// The session store follows: a fresh key becomes active with NO write
		// (the lazy law — the row appears when the turn is said, not before).
		freshSession();
		void goto(resolve('/'));
	}

	// ── quiet scrollbars (plan 24 D4) ─────────────────────────────────────
	//
	// A scroll column draws its bar only while the pointer is inside it and
	// keeps it ~2 s after the pointer leaves (dsh's linger): the bar is a
	// pointer affordance, not furniture. The whole state is ONE custom
	// property the stylesheet reads into `scrollbar-color`; nothing listens
	// to scroll — pointer presence is the affordance, not scroll position.
	const SCROLLBAR_LINGER_MS = 2000;

	function scrollColumn() {
		let live = $state(false);
		let linger: ReturnType<typeof setTimeout> | null = null;
		const cancel = (): void => {
			if (linger !== null) {
				clearTimeout(linger);
				linger = null;
			}
		};
		return {
			get thumb(): string {
				return live ? 'var(--scrollbar-thumb-live)' : 'transparent';
			},
			enter(): void {
				cancel();
				live = true;
			},
			leave(): void {
				cancel();
				linger = setTimeout(() => {
					live = false;
					linger = null;
				}, SCROLLBAR_LINGER_MS);
			},
			dispose: cancel
		};
	}

	const sessionScroll = scrollColumn();
	const mainScroll = scrollColumn();

	$effect(() => () => {
		sessionScroll.dispose();
		mainScroll.dispose();
	});

	// ── the session region (plan 23 §2 D5) ────────────────────────────
	//
	// The dsh-shaped list between the nav and the facts foot: one row per
	// stored session — label (or the kernel's own shape) plus a RELATIVE time
	// — click opens the transcript in the frame, rename is an inline input,
	// delete is a confirmed dialog. Chrome-by-exception: ZERO sessions render
	// NOTHING (an empty rail is noise), and a failed read is not an empty
	// list — the region renders nothing for a refusal too, while the status
	// bar carries the wire's own sentence (the fault is the one interrupt,
	// plan 21 §1's law).
	const sessionRows = $derived(currentSessions());
	const activeSessionKey = $derived(currentActiveKey());

	/** The row's name: the renamed label if the user gave one, else the
	 * kernel-agnostic "session" sentence — the SNIPPET-first design lives
	 * with the stored turns (open() maps them), not a guess on the row.
	 * UI2 S10: the kernel now names rows from the first prompt, so the
	 * fallback is the RARE shape (invisible-only first prompts), kept. */
	function rowName(label: string): string {
		const trimmed = label.trim();
		if (trimmed.length > 0) return trimmed;
		return m['chat.sessions.unlabelled']();
	}

	// ── UI2 S11: the rows group by DATE ──────────────────────────────────
	//
	// Today / Yesterday / Previous 7 days / Older, one header per contiguous
	// run — the wire's newest-first order makes the runs monotone. The group
	// math lives in the sessions module (pure, testable); zero rows render no
	// headers (chrome-by-exception holds for the groups).
	const groupedSessions = $derived.by(() => {
		const runs: Array<{ id: SessionGroup; rows: SessionSummary[] }> = [];
		for (const row of sessionRows) {
			const id = sessionGroupOf(row.last_turn_at);
			const current: { id: SessionGroup; rows: SessionSummary[] } | undefined =
				runs[runs.length - 1];
			if (current !== undefined && current.id === id) current.rows.push(row);
			else runs.push({ id, rows: [row] });
		}
		return runs;
	});

	let renamingKey = $state<string | null>(null);
	let renameDraft = $state('');

	function startRename(key: string, label: string): void {
		renamingKey = key;
		renameDraft = label;
	}

	async function commitRename(key: string): Promise<void> {
		const draft = renameDraft;
		renamingKey = null;
		if (draft.trim().length === 0) return;
		await renameSession(key, draft);
	}

	let deleteDialogOpen = $state(false);
	let deleteTarget = $state<string | null>(null);

	function askDelete(key: string): void {
		deleteTarget = key;
		deleteDialogOpen = true;
	}

	/** The name the confirmation dialog speaks about — the row's own name,
	 * read from the list the frame already holds. */
	const deleteTargetName = $derived.by(() => {
		const row = sessionRows.find((r) => r.session_key === deleteTarget);
		return row === undefined ? m['chat.sessions.unlabelled']() : rowName(row.label);
	});

	async function confirmDelete(): Promise<void> {
		const key = deleteTarget;
		deleteTarget = null;
		if (key === null) return;
		await removeSession(key);
		// The list just changed shape: the confirmed delete IS a glance.
		void refreshSessions();
	}

	const PALETTE_GROUPS = $derived.by(() => {
		const groups: PaletteGroup[] = [
			{
				heading: m['palette.navigate'](),
				items: [
					// The palette lists the surfaces the sidebar shows (the
					// chat is always there); a hidden proof surface is not
					// offered as a destination it would not render. The
					// operator entries below stay reachable either way.
					...navEntries
						.filter(
							(item) =>
								item.id === 'chat' ||
								sidebarVisibility[item.id as keyof SurfaceVisibility]
						)
						.map((item) => ({
							value: item.route,
							label: m[item.labelKey](),
							Icon: item.Icon,
							onSelect: () => runItem(() => goto(resolve(item.route)))
						})),
					{
						// The frame's own operator entry: `/decisions` is reachable
						// from the palette BY DESIGN while never being a nav entry.
						value: '/decisions',
						label: m['nav.decisions'](),
						Icon: ListTreeIcon,
						onSelect: () => runItem(() => goto(resolve('/decisions')))
					}
				]
			}
		];
		// UI2 S12 — the Chats group: the session list the frame already holds
		// (the glance refresh runs at palette open, so there is NO new read
		// cadence), filtered by the palette's own substring match over the
		// label, Enter activates. Zero sessions render no group header
		// (chrome-by-exception holds inside the palette too).
		if (sessionRows.length > 0) {
			groups.push({
				heading: m['palette.chats'](),
				items: sessionRows.map((row) => ({
					value: row.session_key,
					label: rowName(row.label),
					Icon: MessageSquareIcon,
					onSelect: () =>
						runItem(() => {
							activateSession(row.session_key);
							void goto(resolve('/'));
						})
				}))
			});
		}
		groups.push({
			heading: m['palette.more'](),
			items: [
				{
					// `more` keeps settings: the entry NAVIGATES (the settings
					// is a page — the ChatGPT-desktop shape).
					value: 'settings',
					label: m['nav.settings'](),
					Icon: SettingsIcon,
						onSelect: () => runItem(() => goto(resolve('/settings')))
				}
			]
		});
		return groups;
	});

	// Reached from the foot, the native ⌘,/menu event, and the palette —
	// all three NAVIGATE (the settings is a PAGE now, the ChatGPT-desktop
	// shape; the operator's call, 2026-10-30). The View menu's surface
	// toggles arrive on the same bridge: the store moves, then answers with
	// the whole map so the menu's checkmarks and the sidebar never disagree.
	$effect(() => {
		if (!(typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window)) return;
		let unlisten: (() => void) | undefined;
		void (async () => {
			const { listen } = await import('@tauri-apps/api/event');
			const unSettings = await listen('settings://open', () => {
				if (!held()) goto(resolve('/settings'));
			});
			const unSurfaces = await listen<{ surface: string; visible: boolean }>(
				'surfaces://toggle',
				(event) => {
					const key = event.payload?.surface;
					const known = SURFACES.some((surface) => surface.key === key);
					if (!known) return;
					sidebarVisibility.set(key as keyof SurfaceVisibility, Boolean(event.payload.visible));
					void syncNativeSurfaceMenu();
				}
			);
			unlisten = () => {
				unSettings();
				unSurfaces();
			};
		})();
		return () => {
			unlisten?.();
		};
	});

	function onFocus(): void {
		if (held()) return;
		void refreshQueue();
		void refreshSessions();
	}

	function runItem(run: () => void): void {
		paletteOpen = false;
		run();
	}

	// ── the review count on the Review entry ──────────────────────────────
	//
	// The count's wire is the queue read ITSELF (the proposal path publishes
	// NO event, so there is nothing to subscribe to). It refreshes at the
	// GLANCE moments — app mount, window focus, palette open — three
	// triggers, no loop: a polling interval would tax every idle second for
	// a fact that changes rarely. The read is bounded by `QUEUE_LIMITS`; the
	// entry needs EXISTENCE, and the count in its label is the count the
	// read happened to return.
	//
	// A failed read renders NO count (an unreadable queue is not a non-empty
	// queue), but an OFFLINE read is a wire-level fault — the one fact that
	// feeds the status bar and the home page's banner, exactly as a turn's
	// transport fault does.
	let queueCount = $state<number | null>(null);

	async function refreshQueue(): Promise<void> {
		const read = await fetchPendingQueue();
		if (read.kind === 'ok') {
			// The kernel answered — the wire is healthy, so a stale banner
			// over a live wire comes down (silence while green).
			clearWireFault();
			queueCount = read.rows.length;
			return;
		}
		// Unknown means absent: the count is chrome, not a fault surface.
		queueCount = null;
		if (read.kind === 'offline' || (read.kind === 'refused' && read.status === null)) {
			classifyWireFault(read.fault);
		}
		// A refusal with a status means the kernel SPOKE — never a fault (the
		// taxonomy's law), and never a count either: the queue stays unread,
		// not "empty".
	}

	let streamEnded = jobs.ended;
	$effect(() => {
		if (jobs.ended === streamEnded) return;
		streamEnded = jobs.ended;
		if (!held()) void refreshQueue();
	});

	// ── the store's facts: version, rows, integrity ───────────────────────
	//
	// Read once at mount, shared through the frame store so a surface that
	// shows the same fact shows the same reading. The chain verdict is the
	// kernel recomputing every domain's chain — an Admin read — so it runs
	// at mount and when the audit surface asks, never on every focus.
	type ChainState = 'unread' | 'verified' | 'broken' | 'unverified';
	let chain = $state<ChainState>('unread');

	async function refreshFacts(): Promise<void> {
		const read = await fetchKernelFacts();
		if (read.kind === 'ok') {
			recordKernelFacts(read.facts);
			return;
		}
		recordKernelFacts(null);
		classifyWireFault(read.fault);
	}

	async function refreshChain(): Promise<void> {
		const read = await verifyAuditChain();
		if (read.kind === 'ok') {
			chain = read.verified ? 'verified' : 'broken';
			return;
		}
		// A refusal or an unreadable answer is NOT a verdict: the line says
		// the chain was not verified, which is the honest reading of a read
		// that did not happen. It never says "verified" on a guess.
		chain = 'unverified';
	}

	$effect(() => {
		void refreshQueue();
		void refreshFacts();
		void refreshChain();
		// The session region's FIRST glance: the list is read at mount like
		// every other chrome fact (the queue's own law — mount, focus, palette
		// open; the after-final trigger is the page's `noteFinal()`).
		void refreshSessions();
	});

	$effect(() => {
		if (paletteOpen) {
			void refreshQueue();
			void refreshSessions();
		}
	});

	const facts = $derived(currentKernelFacts());
	// The status bar's middle slot: the registry's context chain — pure
	// members, facts in, `string | null` out, first non-null wins. The
	// testid does not change; the chain is what fills it now.
	const statusContext = $derived(resolveStatusContext(facts));
	const wireFault = $derived(currentWireFault());

	const rowsLabel = $derived(
		facts?.count === null || facts === null ? null : m['shell.facts.rows']({ count: facts.count })
	);
	const integrityLabel = $derived.by(() => {
		if (chain === 'verified') return m['shell.facts.integrity.verified']();
		if (chain === 'broken') return m['shell.facts.integrity.broken']();
		return m['shell.facts.integrity.unverified']();
	});

	/** UI1 S5 — the dot's tooltip is the old footer's one honest line: the
	 *  fault sentence alone while the wire is at fault, for what was read
	 *  before is no longer known. At rest it is the healthy WORD, then rows
	 *  (never over a refusal), then the integrity verdict, then
	 *  the registry's status context when a member has one. Nothing is
	 *  guessed; a refused read stays OUT. */
	function factsTitle(): string {
		if (wireFault !== null) return wireFaultMessage(wireFault);
		const parts: string[] = [m['shell.status.healthy']()];
		if (rowsLabel !== null) parts.push(rowsLabel);
		parts.push(integrityLabel);
		if (statusContext !== null) parts.push(statusContext);
		return parts.join(' · ');
	}

	// A credential change (the token section notes it on the frame's epoch)
	// is the one moment the frame's facts can go from refused to answered
	// (or back), so the glance reads re-run on it rather than waiting
	// for the next launch. Epoch 0 is the pre-mount state — the mount effect
	// above already runs the reads.
	const credentialEpoch = $derived(currentCredentialEpoch());
	$effect(() => {
		if (credentialEpoch > 0) {
			void refreshQueue();
			void refreshFacts();
			void refreshChain();
			void refreshSessions();
		}
	});
</script>

<svelte:window onkeydown={onKeydown} onfocus={onFocus} />

<div
	data-slot="app-shell"
	data-threads={collapsed ? 'hidden' : 'shown'}
	class="grid h-dvh w-full overflow-hidden"
	class:data-dragging={layout.dragging}
	// THE CODEX SHAPE (the operator's call, 2026-10-30, measured against the
	// Codex sidebar): a permanent ICON RAIL (fixed, zero chrome text), the
	// THREADS column (resizable + toggleable — session names are CONTENT,
	// not chrome), and the chat. The track count follows the child count:
	// threads hidden drops its track AND the divider (the S-4 sliver law).
	style="grid-template-columns: {collapsed
		? '60px minmax(0, 1fr)'
		: `60px ${layout.width}px 5px minmax(0, 1fr)`}{side || term ? ' 360px' : ''}"
>
	<!-- THE ICON RAIL (the Codex shape, the operator's call 2026-10-30):
	     permanent, fixed-width, ZERO chrome text — every control is an icon
	     with an accessible name (the sr-only spans stay; the visible labels
	     go). The proof surfaces' icons appear here only when revealed
			 (right-click). -->
	<aside
		data-slot="sidebar"
		class="relative flex min-h-0 flex-col items-center border-sidebar-border bg-sidebar pt-[calc(var(--titlebar-inset)+0.75rem)] pb-2"
		class:border-r={collapsed}
		aria-label={m['shell.sidebar']()}
	>
		<!-- The traffic lights sit over this rail at the window's top-left.
		     The padding below clears them; this strip is drag only. No brand
		     mark lives in the app (operator call, 2026-12-10). -->
		<div
			class="absolute inset-x-0 top-0"
			style="height: var(--titlebar-inset)"
			data-tauri-drag-region
			aria-hidden="true"
		></div>

		<div class="grid justify-items-center gap-1 py-2">
			<Button
				variant="outline"
				size="icon-sm"
				data-testid="shell-new-chat"
				aria-label={m['shell.new_chat']()}
				title={m['shell.new_chat']()}
				onclick={newChat}
			>
				<ComposeIcon aria-hidden="true" />
			</Button>
		</div>

		<nav
			aria-label={m['shell.nav']()}
			class="grid justify-items-center gap-0.5"
			oncontextmenu={(event) => {
				// THE PROOF SURFACES' REVEAL (the operator's ask): right-click
				// the rail → the NATIVE macOS context menu (Tauri
				// CheckMenuItems) toggles Memory/Review/Audit/Governance;
				// the first GUI shows only the conversation. The browser
				// build gets the same menu as a minimal custom popup.
				event.preventDefault();
				if (nativeMenusAvailable()) {
					void popupNativeContextMenu(event.clientX, event.clientY);
				} else {
					browserMenu = { x: event.clientX, y: event.clientY };
				}
			}}
		>
			<ul class="grid gap-0.5">
				{#each navEntries as item (item.id)}
					{@const active = isActive(item.route)}
					{@const surface = item.id as keyof SurfaceVisibility}
					{#if item.id === 'chat' || sidebarVisibility[surface]}
						<li>
							<a
								href={resolve(item.route)}
								data-testid="nav-{item.id}"
								aria-current={active ? 'page' : undefined}
								title={m[item.labelKey]()}
								class="relative grid size-(--row-h) place-items-center rounded-lg transition-colors
									{active
									? 'bg-sidebar-active text-foreground'
									: 'text-muted-foreground hover:bg-sidebar-hover hover:text-foreground'}"
							>
								<item.Icon class="size-4.5 shrink-0" aria-hidden="true" />
								<span class="sr-only">{m[item.labelKey]()}</span>
								{#if item.id === 'review' && queueCount !== null && queueCount > 0}
									<!-- The count badge rides the icon: the state token
									     is the stable hook; the count joins the
									       accessible name. UI2 S5: a 2px ring in the
									     sidebar's own colour separates the count from
									     the icon on glass (Tailwind v4: ring-2 is 2px,
									     ring-sidebar resolves through @theme inline's
									     --color-sidebar). -->
									<span
										data-testid="review-badge"
										data-queue="nonempty"
										class="absolute -right-0.5 -top-0.5 grid min-w-4 place-items-center rounded-full bg-primary px-1 text-[10px] font-medium text-primary-foreground tabular-nums ring-2 ring-sidebar"
										aria-label={m['review.badge']({ count: queueCount })}
									>
										<span aria-hidden="true">{queueCount}</span>
									</span>
								{/if}
							</a>
						</li>
					{/if}
				{/each}
			</ul>
		</nav>

		<div class="mt-auto grid justify-items-center gap-1">
			<!-- The integrity dot: visually THE FACT (the rail carries no
			     text); the rows/integrity sentence stays in the accessible
			     tree for the screen reader. UI1 S5 — THE FOOTER DIED and its
			     facts re-homed HERE: the WIRE state rides `data-wire`, its
			     fault takes the green away and gives the tooltip its
			     sentence, the healthy word
			     joins the tooltip at rest (the sentence stays consumed), and
			     the registry's status-context chain joins when non-null
			     (the old bar's middle slot, the surface's own sentence).
			     The never-"0 rows" law is unchanged: a refused read stays
			     OUT of the tooltip, never guessed over. -->
			<div
				class="grid h-6 w-6 place-items-center"
				data-testid="shell-facts"
				data-integrity={chain}
				data-wire={wireFault ?? 'healthy'}
				title={factsTitle()}
			>
				<span
					class="size-2 rounded-full {wireFault !== null || chain === 'broken'
						? 'bg-destructive'
						: chain === 'verified'
							? 'bg-ok'
							: 'bg-muted-foreground/50'}"
					aria-hidden="true"
				></span>
				<span class="sr-only">{factsTitle()}</span>
			</div>

			<Button
				variant="ghost"
				size="icon-sm"
				data-testid="nav-settings"
				aria-label={m['nav.settings']()}
				title={m['nav.settings']()}
				onclick={() => goto(resolve('/settings'))}
			>
				<SettingsIcon aria-hidden="true" />
			</Button>

			<!-- The ⌘K palette is KEYBOARD-ONLY (the operator's call: no visible
			     chrome — the ⌘K glyph read as text). The onKeydown handler keeps
						 the shortcut; there is no button. -->

			<Button
				variant="ghost"
				size="icon-sm"
				aria-label={collapsed ? m['shell.sidebar.expand']() : m['shell.sidebar.collapse']()}
				title={collapsed ? m['shell.sidebar.expand']() : m['shell.sidebar.collapse']()}
				aria-expanded={!collapsed}
				data-testid="shell-sidebar-toggle"
				onclick={toggleSidebar}
			>
				<PanelLeftIcon aria-hidden="true" />
			</Button>
		</div>
	</aside>

	<!-- THE THREADS COLUMN (the dsh session region, promoted to its own
	     Codex-style zone): toggleable (the rail's PanelLeft), resizable (the
			 divider), and hidden when empty-listed sessions would be noise — no,
			 hidden only BY THE TOGGLE; rows render here whenever the store has
			 them. Session names are CONTENT, not chrome text. -->
	{#if !collapsed}
		<div
			data-testid="threads-column"
			class="flex min-h-0 flex-col border-r border-sidebar-border bg-sidebar"
		>
			<!-- The window buttons are wider than the rail and reach over this
			     column: its first row starts below them. -->
			<div
				class="shrink-0"
				style="height: var(--titlebar-inset)"
				data-tauri-drag-region
				aria-hidden="true"
			></div>
			<!-- svelte-ignore a11y_no_static_element_interactions -->
			<div
				class="min-h-0 flex-1 overflow-y-auto"
				data-testid="session-region"
				data-slot="scroll-column"
				style:--scrollbar-thumb={sessionScroll.thumb}
				onpointerenter={sessionScroll.enter}
				onpointerleave={sessionScroll.leave}
			>
				{#if sessionRows.length > 0}
					<!-- UI2 S11 — the rows render under DATE headers (one per contiguous
					     run; the wire's newest-first order makes them monotone). The
					     visible row carries ONLY the name; the relative time stays in the
					     accessible tree (sr-only) and in the row's title — the repeated
					     "yesterday · 2 days ago" column is gone. -->
					{#each groupedSessions as group (group.id)}
						<!-- the group is a SECTION, not another div: the region is
						     already a scroll column of divs, and a date group is a
						     document section with a heading — the semantic element
						     is also what keeps the div nesting within the slop law -->
						<section data-testid="session-group" data-group={group.id}>
							<div class="px-2.5 pb-1 pt-3 text-(length:--sidebar-head-size) font-medium text-muted-foreground">
								{m[`chat.sessions.group.${group.id}`]()}
							</div>
							<ul class="grid grid-cols-1 gap-0.5">
								{#each group.rows as row (row.session_key)}
									{@const active = row.session_key === activeSessionKey}
									{@const name = rowName(row.label)}
									<li class="group relative" data-testid="session-item">
										{#if renamingKey === row.session_key}
											<input
												class="h-8 w-full rounded-md border border-brand bg-background px-2 text-sm outline-none"
												bind:value={renameDraft}
												maxlength={80}
												aria-label={m['chat.sessions.rename.label']({ name })}
												data-testid="session-rename-input"
												onkeydown={(event) => {
													if (event.key === 'Enter') {
														event.preventDefault();
														void commitRename(row.session_key);
													} else if (event.key === 'Escape') {
														event.preventDefault();
														renamingKey = null;
													}
												}}
												/>
										{:else}
											<button
												type="button"
												data-testid="session-row"
												data-active={active ? 'true' : 'false'}
												aria-current={active ? 'true' : undefined}
												title={relativeTime(row.last_turn_at, currentLocaleCode())}
												class="group flex h-(--row-h) w-full items-center gap-2 rounded-lg px-2.5 text-left text-sm text-foreground transition-colors hover:bg-sidebar-hover {active
												? 'bg-sidebar-active text-foreground'
												: ''}"
												onclick={() => activateSession(row.session_key)}
											>
												<span class="min-w-0 flex-1 truncate">{name}</span>
												<span
													class="sr-only"
													data-testid="session-relative-time"
												>
													{relativeTime(row.last_turn_at, currentLocaleCode())}
												</span>
											</button>
											<span
													class="absolute right-1 top-1 flex opacity-0 transition-opacity group-hover:opacity-100 group-focus-within:opacity-100"
											>
												<button
														type="button"
														data-testid="session-rename"
														aria-label={m['chat.sessions.rename']({ name })}
														class="grid size-6 place-items-center rounded-md text-muted-foreground transition-colors hover:text-foreground"
														onclick={() => startRename(row.session_key, row.label)}
													>
														<PencilIcon class="size-3.5" aria-hidden="true" />
													</button>
													<button
														type="button"
														data-testid="session-delete"
														aria-label={m['chat.sessions.delete']({ name })}
														class="grid size-6 place-items-center rounded-md text-muted-foreground transition-colors hover:text-destructive"
														onclick={() => askDelete(row.session_key)}
													>
														<Trash2Icon class="size-3.5" aria-hidden="true" />
													</button>
												</span>
										{/if}
									</li>
								{/each}
							</ul>
						</section>
					{/each}
				{/if}
			</div>

			<!-- The rows/integrity sentence rode here and is GONE (the
			     operator's call: NO text in the GUI). The fact lives on the
						 rail's integrity-dot TOOLTIP (hover) + the wire — the dot
						 IS the fact, the hover is the sentence. -->
		</div>
	{/if}

	<!-- The resize divider (the dsh AppFrame gesture): 5px hit strip, with
	     a wider invisible hit area via ::before (the CSS keeps the visible
	     edge hairline-thin). The drag base freezes at gesture start; the
	     pointer is captured so leaving the strip mid-drag keeps the gesture
	     alive; text selection is suppressed while dragging. Collapsed hides
	     the divider (a 60px rail has nothing to resize). -->
	{#if !collapsed}
		<!-- A focusable separator that reports a value is the ARIA
		     window-splitter pattern (APG); Svelte's rule does not model it,
		     and the tabindex + key handling are the point. -->
		<!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
		<div
			role="separator"
			tabindex="0"
			aria-orientation="vertical"
			aria-label={m['shell.sidebar.resize']()}
			aria-valuenow={layout.width}
			aria-valuemin={SIDEBAR_MIN}
			aria-valuemax={SIDEBAR_MAX}
			aria-valuetext={m['shell.sidebar.resize.value']({ width: layout.width })}
			data-testid="sidebar-resizer"
			class="sidebar-resizer relative z-10 cursor-col-resize"
			onpointerdown={(event) => {
				(event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
				// The delta is computed from clientX (NOT movementX — WKWebView
				// reports 0 outside pointer lock; the dsh harness tracks the
				// same base), frozen at gesture start.
				dividerStartX = event.clientX;
				layout.startDrag();
			}}
			onpointermove={(event) => {
				if (layout.dragging) layout.dragBy(dividerStartX - event.clientX);
			}}
			onpointerup={(event) => {
				(event.currentTarget as HTMLElement).releasePointerCapture(event.pointerId);
				layout.endDrag();
			}}
			onlostpointercapture={() => layout.endDrag()}
			onkeydown={(event) => {
				// The keyboard path (WCAG 2.1.1): arrows move the divider in
				// the same 16px steps a fine drag lands on; Home restores the
				// default. The dblclick reset stays the pointer's shortcut.
				if (event.key === 'ArrowLeft' || event.key === 'ArrowRight') {
					event.preventDefault();
					const step = event.key === 'ArrowLeft' ? 16 : -16;
					layout.resizeTo(layout.width + step);
				} else if (event.key === 'Home') {
					event.preventDefault();
					layout.reset();
				}
			}}
			ondblclick={() => {
				layout.startDrag();
				layout.dragBy(layout.width - SIDEBAR_DEFAULT);
				layout.endDrag();
			}}
		></div>
	{/if}

	<div class="flex min-h-0 min-w-0 flex-col bg-background">
		<!-- The main column's own top strip: a drag region under the overlay
		     titlebar, empty otherwise. -->
		<div
			class="shrink-0"
			style="min-height: var(--titlebar-inset)"
			data-tauri-drag-region
		></div>
		<main
			class="min-h-0 flex-1 overflow-y-auto"
			data-slot="scroll-column"
			style:--scrollbar-thumb={mainScroll.thumb}
			onpointerenter={mainScroll.enter}
			onpointerleave={mainScroll.leave}
		>
			{#key page.url.pathname}
				<div class="page-enter mx-auto flex min-h-full w-full max-w-3xl flex-col px-6 pt-2 pb-6">
					{@render children()}
				</div>
			{/key}
		</main>
		<!-- UI1 S5 — THE NAMED ACT: the footer DIED. Every fact re-homed with
		     its law: the wire state → the rail dot's `data-wire` (the fault
		     SENTENCE stays in the chat page's banner, its one home);
		     rows/integrity/status-context → the dot's tooltip and sr-only
		     line; the model fact RETIRED with UI2 S2 (the badge states
		     posture only — /stats's model names the embedder, not the
		     writing tier). `refreshFacts`/`refreshChain` still run — the
		     facts still feed the dot and the about pane. -->
	</div>
	<!-- The side chat: a trailing column, there only while one is open. -->
	{#if side}
		{#key side.key}
			<SideChat session={side.key} context={side.context} />
		{/key}
	{:else if term}
		<TerminalPanel />
	{/if}
</div>

<CommandPalette
	bind:open={paletteOpen}
	title={m["palette.title"]()}
	placeholder={m["palette.placeholder"]()}
		emptyText={m["palette.empty"]()}
		groups={PALETTE_GROUPS}
	/>

	<!-- The delete confirmation: erasure is DESTRUCTIVE (the kernel hard-deletes
	 the turns and the row in one transaction), so the act is named twice —
	 the dialog says what will be lost and the buttons carry their verbs. -->
<Dialog
	bind:open={deleteDialogOpen}
	title={m['chat.sessions.delete.title']()}
	description={m['chat.sessions.delete.description']({ name: deleteTargetName })}
	closeLabel={m['common.cancel']()}
>
	<div class="flex justify-end gap-2 py-2">
		<Button
			variant="outline"
			size="sm"
			data-testid="session-delete-cancel"
			onclick={() => (deleteDialogOpen = false)}
		>
			{m['common.cancel']()}
		</Button>
		<Button
			variant="destructive"
			size="sm"
			data-testid="session-delete-confirm"
			onclick={() => {
				deleteDialogOpen = false;
				void confirmDelete();
			}}
		>
			{m['chat.sessions.delete.confirm']()}
		</Button>
	</div>
</Dialog>

<!-- The browser fallback for the sidebar's right-click (Tauri uses the
     NATIVE macOS context menu instead). Same items, same store; dismissed
     by any click or Escape. Rendered through a fixed mask so the dismissal
     needs no per-item wiring. -->
{#if browserMenu !== null}
	<div
		class="fixed inset-0 z-50"
		role="presentation"
		onclick={() => (browserMenu = null)}
		onkeydown={(e) => {
			if (e.key === 'Escape') browserMenu = null;
		}}
	>
		<div
			class="absolute rounded-lg border border-border bg-popover p-1 text-popover-foreground shadow-md"
			style="left: {browserMenu.x}px; top: {browserMenu.y}px"
		>
			{#each SURFACES as surface (surface.key)}
				<button
					type="button"
					class="flex w-full items-center justify-between gap-6 rounded-md px-2 py-1.5 text-left text-sm hover:bg-sidebar-hover"
					onclick={() => {
						sidebarVisibility.toggle(surface.key);
						void syncNativeSurfaceMenu();
						browserMenu = null;
					}}
				>
					{m[surface.labelKey as 'nav.memory']()}
					{#if sidebarVisibility[surface.key]}<span aria-hidden="true">✓</span>{/if}
				</button>
			{/each}
		</div>
	</div>
{/if}
