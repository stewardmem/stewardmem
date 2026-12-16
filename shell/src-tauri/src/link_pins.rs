//! W-P4/HT-9 — the chat link guard's structural pins. The layer hunt's
//! finding: assistant markdown rendered plain `<a href>` with GFM
//! autolinks on and no navigation guard, so one click on a link that came
//! from recalled (possibly injected) memory navigated the app's ONLY
//! window with no way back. The closure is three layers, and each has a
//! pin here or beside it:
//!
//! 1. the NAVIGATION GUARD: a plugin-level `on_navigation` in `lib.rs`
//!    (the plugin form is what covers config-declared windows) that
//!    allows only the app's own origins and cancels everything else,
//!    named in the log;
//! 2. the EXTERNAL-LINK SEAM: `open_external_url` with its scheme
//!    allowlist in the Rust core (no `opener:*` capability reaches the
//!    renderer, so there is no second path);
//! 3. the ANCHOR OVERRIDE: SafeLink in the markdown renderer map, which
//!    allowlists the same schemes, shows the real host, and confirms
//!    before opening. The behavioral layer lives in
//!    `shell/tests/chat-link-guard.test.ts`.

const LIB_RS: &str = include_str!("lib.rs");
const MARKDOWN_TS: &str = include_str!("../../src/lib/chat/markdown.ts");
const SAFE_LINK: &str = include_str!("../../src/lib/components/chat/SafeLink.svelte");

/// The guard plugin exists, is named, and refuses loudly: a refactor that
/// drops the `on_navigation` hook (or moves window creation somewhere that
/// loses it) reds here.
#[test]
fn the_navigation_guard_plugin_is_registered() {
    assert!(
        LIB_RS.contains("shell-navigation-guard"),
        "lib.rs must carry the named navigation-guard plugin"
    );
    assert!(
        LIB_RS.contains(".on_navigation(|_webview, url|"),
        "the guard must be an on_navigation hook (the plugin form covers config-declared windows)"
    );
    assert!(
        LIB_RS.contains("navigation refused"),
        "a cancelled navigation must be logged by name, never silently dropped"
    );
    // The app's own origins are the only allowed ones; the dev-server arm
    // must stay behind the debug gate.
    assert!(LIB_RS.contains("url.scheme() == \"tauri\""));
    assert!(LIB_RS.contains("cfg!(debug_assertions)"));
}

/// The external-link seam allowlists in the CORE: http/https/mailto and
/// nothing else. A guest-side allowlist alone would be advisory.
#[test]
fn the_external_link_seam_allowlists_in_the_core() {
    assert!(
        LIB_RS.contains("fn open_external_url"),
        "the open_external_url command must exist (the guarded link's only exit)"
    );
    assert!(
        LIB_RS.contains("\"http\" | \"https\" | \"mailto\""),
        "the scheme allowlist must live in the Rust command"
    );
    assert!(
        LIB_RS.contains("chat_link_scheme_refused"),
        "a refused scheme must fail by name"
    );
}

/// No opener permission reaches the renderer: the capability file is the
/// check, and this pin holds it. The Rust command is the only caller.
#[test]
fn the_renderer_carries_no_opener_capability() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("capabilities");
    for entry in std::fs::read_dir(&dir).expect("the capabilities dir must be readable") {
        let path = entry.expect("capability entry").path();
        let body = std::fs::read_to_string(&path).expect("capability file readable");
        assert!(
            !body.contains("opener:"),
            "{} grants an opener permission — the seam is the command, not a capability",
            path.display()
        );
    }
}

/// The anchor override is wired in the ONE markdown plugin set, and
/// SafeLink wins the `a` key by construction.
#[test]
fn the_markdown_stack_wires_safelink_for_anchors() {
    assert!(
        MARKDOWN_TS.contains("a: SafeLink"),
        "chatMarkdownPlugins must map `a` to SafeLink (the renderer map is the override point)"
    );
    assert!(
        MARKDOWN_TS.contains("...codeRenderer, a: SafeLink"),
        "SafeLink must come LAST in the map — a caller-supplied `a` must not win the key"
    );
}

/// SafeLink's own laws: the scheme allowlist, the inert fallback, the
/// host display, and the confirm sheet before the seam is invoked.
#[test]
fn safelink_allowlists_schemes_and_confirms_before_opening() {
    assert!(
        SAFE_LINK.contains("'http:'")
            && SAFE_LINK.contains("'https:'")
            && SAFE_LINK.contains("'mailto:'"),
        "SafeLink judges the same scheme set the Rust seam judges"
    );
    assert!(
        SAFE_LINK.contains("chat-link-inert"),
        "a refused scheme renders as inert text (words survive, affordance does not)"
    );
    assert!(
        SAFE_LINK.contains("open_external_url"),
        "the only open path is the Rust seam"
    );
    assert!(
        SAFE_LINK.contains("confirming"),
        "opening rides the confirm sheet, never a bare click"
    );
}

/// The renderer-side pin guards the same wire the kernel screens; this
/// last pin only records that the pinned module is reachable from the
/// pin file, so a future refactor cannot strand these tests from the
/// module they pin.
#[test]
fn the_pin_module_reaches_the_library_it_pins() {
    // `build_channel` is the crate's own channel law (direct | mas);
    // calling it keeps the pin bound to the live module graph.
    let channel = super::build_channel();
    assert!(!channel.is_empty());
}
