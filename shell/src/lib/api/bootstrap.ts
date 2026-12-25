/**
 * The D7 / III-2 runtime bootstrap: when running inside Tauri, ask the Rust
 * core for the bearer (the login keychain first, then the shell's own
 * BRAIN_SHELL_TOKEN — system integration, not business logic) and hand it to
 * the token module. In the PWA build (no Tauri runtime) this is a no-op: the
 * operator's serving origin calls setBearer itself (documented in the README).
 * The token NEVER transits import.meta.env (D7).
 */
import { hasBearer, setBearer } from './token';

const UNPROVEN = 'kernel_unproven';

let withheld = false;
let lost = false;

function inShell(): boolean {
	// withGlobalTauri is FALSE (D6) — detect the runtime via the injected
	// internals object instead of a global API handle.
	return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
}

export function bearerWithheld(): boolean {
	return withheld;
}

export function dropBearer(): void {
	lost = true;
	setBearer(null);
}

export function armBearer(): void {
	if (!lost) return;
	lost = false;
	pending = null;
}

export async function kernelProven(base: string): Promise<boolean> {
	if (!inShell()) return true;
	if (withheld || lost) return false;
	try {
		const { invoke } = await import('@tauri-apps/api/core');
		return (await invoke('kernel_proven', { base })) === true;
	} catch {
		return false;
	}
}

export async function refreshBearer(): Promise<boolean> {
	if (!inShell()) {
		// PWA: the serving origin owns the bearer; do not clear what it set.
		return hasBearer();
	}
	if (lost) return false;
	try {
		const { invoke } = await import('@tauri-apps/api/core');
		const token = await invoke<string | null>('kernel_token');
		setBearer(lost ? null : token);
		withheld = false;
	} catch (error) {
		withheld = error === UNPROVEN;
		// No runtime, no token: the loopback posture needs none. Never an
		// error surface — and never a log of ANY token material.
		setBearer(null);
	}
	return hasBearer();
}

/**
 * Drop the memoized credential and re-read it NOW. The self-heal's other
 * half: after `kernel_heal_credential` has adopted the kernel's token into
 * the keychain, the renderer's in-memory bearer is still the stale one —
 * the memoization that fixed the startup race would otherwise hold it for
 * the whole session. Invalidate, await, and the next request carries the
 * healed credential.
 */
export async function invalidateBearer(): Promise<void> {
	pending = null;
	await refreshBearer();
}

/**
 * The ONE credential read per app session.
 *
 * Memoized, and shared: the layout kicks the bootstrap off at startup, and
 * the typed client's middleware awaits THIS promise before it attaches the
 * bearer. Without the shared promise the first wire read was a RACE — the
 * layout's `void bootstrapToken()` starts an async keychain read, the route's
 * mount effect fired its one read before that read resolved, and the request
 * went out with NO `Authorization` header, against a kernel that requires one
 * and with nothing to retry it (the effect runs once). The credential is now
 * a PRECONDITION of the first request, not a race with it.
 */
let pending: Promise<boolean> | null = null;

export function bootstrapToken(): Promise<void> {
	const read = (pending ??= refreshBearer());
	return read.then(() => {
		if (withheld && pending === read) pending = null;
	});
}
