import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';
import { shellRoot } from './fixtures';

/**
 * The launch round (2026-12-10) — window geometry, reveal, and saved state.
 *
 * The window opens at 1280x800 (minimum 960x640), centered, HIDDEN. The
 * reveal is Rust-side and fires only on a finished page load; the window
 * state plugin records geometry but never shows the window itself. These
 * pins read the real configs, the real builder, and the real capability so
 * a silent revert is a red test, not a surprise flash on a cold profile.
 */

type WindowConfig = {
	app?: { windows?: Array<Record<string, unknown>> };
};

const baseConfig = JSON.parse(
	readFileSync(join(shellRoot, 'src-tauri', 'tauri.conf.json'), 'utf8')
) as WindowConfig;
const macConfig = JSON.parse(
	readFileSync(join(shellRoot, 'src-tauri', 'tauri.macos.conf.json'), 'utf8')
) as WindowConfig;
const libRs = readFileSync(join(shellRoot, 'src-tauri', 'src', 'lib.rs'), 'utf8');
const cargoToml = readFileSync(join(shellRoot, 'src-tauri', 'Cargo.toml'), 'utf8');
const capability = JSON.parse(
	readFileSync(join(shellRoot, 'src-tauri', 'capabilities', 'main.json'), 'utf8')
) as { permissions: string[] };

function mainWindow(config: WindowConfig): Record<string, unknown> {
	const window = config.app?.windows?.find((entry) => entry.label === 'main');
	expect(window, 'the main window is declared').toBeDefined();
	return window as Record<string, unknown>;
}

const SHAPE = {
	width: 1280,
	height: 800,
	minWidth: 960,
	minHeight: 640,
	center: true,
	visible: false,
	resizable: true
} as const;

test('base_window_opens_centered_hidden_at_1280x800', () => {
	const window = mainWindow(baseConfig);
	for (const [key, value] of Object.entries(SHAPE)) {
		expect(window[key], `base window.${key}`).toBe(value);
	}
	// The launch contract: no half-painted first frame anywhere. Every
	// platform relies on the hidden window plus the reveal-on-ready hook.
	expect(window).not.toHaveProperty('backgroundColor');
	expect(window).not.toHaveProperty('trafficLightPosition');
});

test('macos_window_duplicates_every_shape_field_and_keeps_the_overlay', () => {
	const window = mainWindow(macConfig);
	for (const key of Object.keys(SHAPE)) {
		expect(window[key], `macOS window.${key}`).toBe(SHAPE[key as keyof typeof SHAPE]);
	}
	// The macOS file REPLACES the base window array, so the overlay keys
	// must live here; losing one silently changes the titlebar contract.
	expect(window['titleBarStyle']).toBe('Overlay');
	expect(window['hiddenTitle']).toBe(true);
	// Opaque, with no sidebar material (2026-12-18): the page paints Claude's
	// solid colours and nothing behind the window shows through. The page
	// sets its own background, and a light position is a measured decision,
	// not a default.
	expect(window).not.toHaveProperty('transparent');
	expect(window).not.toHaveProperty('windowEffects');
	expect(window).not.toHaveProperty('backgroundColor');
	expect(window).not.toHaveProperty('trafficLightPosition');
});

test('reveal_is_rust_side_and_fires_only_on_finished_page_load', () => {
	expect(libRs).toContain('use tauri::webview::PageLoadEvent;');
	expect(libRs).toContain('PageLoadEvent::Finished');
	expect(libRs).toContain('webview.window()');
	expect(libRs).toContain('window.show()');
	expect(libRs).not.toContain('visible: true');
	// The plugin records geometry but is not allowed to show the window;
	// the finished-load hook is the only reveal path in release.
	expect(cargoToml).toContain('tauri-plugin-window-state = "2.5.1"');
	expect(libRs).toContain('StateFlags::all() & !StateFlags::VISIBLE');
	// The reveal is Rust-side: the webview gets no show permission (the
	// capability stays core defaults plus start-dragging).
	expect(capability.permissions).not.toContain('core:window:allow-show');
});
