// The shell's Rust core: system integration ONLY — zero business logic
// (the kernel owns every rule; the webview talks the typed wire). Phase A
// carried the D7 token pass-through, which reads the OPERATOR'S OWN
// environment at runtime so the token never enters the JS bundle. Phase I
// adds `recall.rs`: the recall wire's BOUNDS and its reading of the
// kernel's answer. III-3 adds `sidecar.rs`, the ONE module that reverses the
// fs/process half of the posture: it owns the data root, the consent marker,
// the auth file, the log, and the bundled kernel's lifecycle. It adds no
// HTTP client (the health probe is a raw loopback `TcpStream`) and no Tauri
// plugin; there is NO unsafe.
//
// The core does NOT hold the wire. `capabilities/main.json` states the
// posture this file now matches: the webview reaches the kernel over the
// pinned loopback origin through the page's own fetch, and never through
// Tauri. What lives here is the part that must not live in a renderer or in
// Swift — the bounds, the classification of what came back (including the
// refusal that must never render as "no results"), and the kernel contract's
// detect/start/refuse edges.
#![warn(clippy::all)]
#![deny(clippy::cargo)]
#![forbid(unsafe_code)]

pub mod forget;
pub mod recall;
pub mod sidecar;
pub mod verify;
// The direct channel's updater (III-4). EXCLUDED from the `mas` build: the
// store owns updates there (guideline 2.5.2), so the module, its pins, its
// commands and its plugin are all compiled out — an excision, not a runtime
// flag (PLAN_MAS_FORK §3).
#[cfg(not(feature = "mas"))]
pub mod updater;
// W-1 — the install core for the SERVICE posture. The same config boundary
// as the updater: the wizard's install surface is DIRECT-CHANNEL ONLY
// (2.4.5(ii)/(iii)), so the module, its pins and its commands are all
// compiled out of the `mas` build — an excision, not a runtime flag.
#[cfg(not(feature = "mas"))]
pub mod service;
// W-T1 — the detection core (D1–D5): the installer's REPORT of what the
// machine already has. Same config boundary: the wizard's proposal cards
// are DIRECT-CHANNEL ONLY, so the module, its pins and its command are
// compiled out of the `mas` build. The ONE production module whose source
// legally names the operator's label — reading the D1 plist to PROPOSE is
// the design; ZERO writes, pinned.
#[cfg(not(feature = "mas"))]
pub mod detect;
// The credential self-heal: when the running kernel rejects the shell's
// bearer, adopt the kernel's own proven token file fragment into the
// keychain — prove before adopt, mode law before read. Depends on `detect`
// (the declared token path) and `token` (the keychain), so it shares the
// same config boundary as the service/detect cores it reads alongside.
#[cfg(not(feature = "mas"))]
pub mod heal;

// The workspace import's APP SIDE: resolve, spawn the sidecar, hand back
// the tool's own JSON. No SQL here - the shell has no second path to the
// store's bytes. cfg(not(mas)): the store build has nothing to import from.
#[cfg(not(feature = "mas"))]
pub mod import;
mod jobs;
mod jobs_report;
mod lines;
mod trust;

// CG-12 — the rerank tier's WRITE path: the 0600 choice marker beside the
// posture marker, the disclosed model staging, and the two owned postures'
// restart flows. cfg(not(mas)) AS A WHOLE MODULE (the updater/service
// excision posture): the store edition has no marker reader, no staging,
// and no spawn-env extension — nothing can arm the tier there, so NO
// reranker download can ever occur in MAS (P-4, by construction). The READ
// path needs nothing from this module: the section's kernel facts ride the
// typed wire (`kernel-facts.ts`).
#[cfg(not(feature = "mas"))]
pub mod rerank;

mod activity;
mod app_menu;
mod appearance;
mod capabilities;
pub mod choice;
mod deep_link;
mod grants;
pub mod mirror;
mod native_text;
pub mod proof;
mod resident;
pub mod search_model;
mod signature;
#[cfg(not(feature = "mas"))]
mod single_instance;
mod spotlight;
mod surface;
mod talk;
mod term;
mod token;

#[cfg(test)]
mod activity_pins;
#[cfg(test)]
mod app_menu_pins;
#[cfg(test)]
mod capabilities_pins;
#[cfg(test)]
mod deep_link_pins;
#[cfg(all(test, not(feature = "mas")))]
mod detect_pins;
#[cfg(test)]
mod forget_pins;
#[cfg(test)]
mod grants_pins;
#[cfg(all(test, not(feature = "mas")))]
mod heal_pins;
#[cfg(all(test, not(feature = "mas")))]
mod import_pins;
#[cfg(test)]
mod jobs_pins;
#[cfg(all(test, not(feature = "mas")))]
mod jobs_report_pins;
#[cfg(test)]
mod link_pins;
#[cfg(test)]
mod mirror_pins;
#[cfg(test)]
mod open_external_pins;
#[cfg(test)]
mod proof_pins;
#[cfg(test)]
mod recall_pins;
#[cfg(all(test, not(feature = "mas")))]
mod rerank_pins;
#[cfg(test)]
mod resident_pins;
#[cfg(test)]
mod search_model_pins;
#[cfg(all(test, not(feature = "mas")))]
mod service_pins;
#[cfg(test)]
mod sidecar_pins;
#[cfg(test)]
mod signature_pins;
#[cfg(all(test, not(feature = "mas")))]
mod single_instance_pins;
#[cfg(test)]
mod spotlight_pins;
#[cfg(test)]
mod surface_pins;
#[cfg(test)]
mod term_pins;
#[cfg(test)]
mod token_pins;
#[cfg(all(test, not(feature = "mas")))]
mod tools_pkg_pins;
#[cfg(all(test, not(feature = "mas")))]
mod updater_pins;
#[cfg(test)]
mod verify_pins;

pub use forget::{
    AuthorizedForget, ForgetDoc, ForgetOutcome, ForgetRefusal, ForgetRequest, ForgetResult,
    NoSuchRow, Tombstoned, WireForget, authorize as authorize_forget, forget_memory, shape_forget,
    shape_forget_command,
};

pub use recall::{
    AuthorizedRecall, DEFAULT_LIMIT, Decision, MAX_DOMAIN_BYTES, MAX_EXCHANGE_BYTES, MAX_LIMIT,
    MAX_QUERY_BYTES, MIN_LIMIT, Passage, RecallAnswer, RecallDoc, RecallOutcome, RecallQuery,
    RecallRefusal, Refused, Searched, Unreachable, WireExchange, authorize, recall_memory,
    shape_recall, shape_recall_command,
};
pub use verify::{
    AuthorizedVerify, MAX_CLAIM_CHARS, MAX_MATCH_RANGES, MIN_CHUNK_ID, NoSuchChunk, Verdict,
    VerifyDecision, VerifyDoc, VerifyOutcome, VerifyRefusal, VerifyRequest, WireVerify,
    authorize as authorize_verify, shape_verify, shape_verify_command, verify_claim_command,
};

use tauri::Manager;
use tauri::webview::PageLoadEvent;
use tauri_plugin_window_state::{Builder as WindowStateBuilder, StateFlags};

/// Build the NATIVE macOS application menu (the operator's UX call, 2026-10-30:
/// "make the settings as native macOS as possible"). The HIG structure, in
/// order: the app submenu (About / Settings ⌘, / Services / Hide / Quit),
/// File (Close Window), Edit (the standard clipboard roles — WKWebView does
/// NOT wire copy/paste/select-all into the composer without them), View,
/// Window, Help. `Settings…` is a CUSTOM item (⌘, — the canonical macOS
/// preferences accelerator) because Tauri's predefined roles have no
/// settings entry; its selection arrives in the webview as `settings://open`
/// and the frame opens its preferences surface.
fn build_native_menu(app: &tauri::AppHandle) -> tauri::Result<tauri::menu::Menu<tauri::Wry>> {
    use tauri::menu::*;

    let mut entries = app_menu::AppMenu::new();
    let settings = entries.says("menu.settings", |text| {
        MenuItemBuilder::with_id("settings", text)
            .accelerator("CmdOrCtrl+,")
            .build(app)
    })?;
    let about = entries.says("menu.app.about", |text| {
        PredefinedMenuItem::about(app, Some(text), None)
    })?;
    let services = entries.standard(app, "menu.app.services", PredefinedMenuItem::services)?;
    let hide = entries.standard(app, "menu.app.hide", PredefinedMenuItem::hide)?;
    let others = entries.standard(app, "menu.app.others", PredefinedMenuItem::hide_others)?;
    let all = entries.standard(app, "menu.app.all", PredefinedMenuItem::show_all)?;
    let quit = entries.standard(app, "menu.app.quit", PredefinedMenuItem::quit)?;

    let app_submenu = SubmenuBuilder::new(app, "StewardMem")
        .item(&about)
        .item(&settings)
        .separator()
        .item(&services)
        .separator()
        .item(&hide)
        .item(&others)
        .item(&all)
        .separator()
        .item(&quit)
        .build()?;

    let close = entries.standard(app, "menu.close", PredefinedMenuItem::close_window)?;
    let file_submenu = entries.says("menu.file", |text| {
        SubmenuBuilder::new(app, text).item(&close).build()
    })?;

    let undo = entries.standard(app, "menu.undo", PredefinedMenuItem::undo)?;
    let redo = entries.standard(app, "menu.redo", PredefinedMenuItem::redo)?;
    let cut = entries.standard(app, "menu.cut", PredefinedMenuItem::cut)?;
    let copy = entries.standard(app, "chat.actions.copy", PredefinedMenuItem::copy)?;
    let paste = entries.standard(app, "menu.paste", PredefinedMenuItem::paste)?;
    let select_all = entries.standard(app, "menu.all", PredefinedMenuItem::select_all)?;
    let edit_submenu = entries.says("menu.edit", |text| {
        SubmenuBuilder::new(app, text)
            .item(&undo)
            .item(&redo)
            .separator()
            .item(&cut)
            .item(&copy)
            .item(&paste)
            .item(&select_all)
            .build()
    })?;

    // The proof surfaces' toggles: the View menu mirrors the sidebar's
    // right-click menu, so every surface has a keyboard-reachable path
    // (WCAG 2.1.1) even when the sidebar is hidden. The webview owns the
    // state: a click emits `surfaces://toggle` with the post-click check
    // state (muda toggles on macOS before the event fires), and every
    // change comes back through `surfaces://sync` so the checkmarks never
    // disagree with the store.
    let memory_item = entries.says("nav.memory", |text| {
        CheckMenuItemBuilder::with_id("surface:memory", text)
            .checked(false)
            .build(app)
    })?;
    let review_item = entries.says("nav.review", |text| {
        CheckMenuItemBuilder::with_id("surface:review", text)
            .checked(false)
            .build(app)
    })?;
    let audit_item = entries.says("nav.audit", |text| {
        CheckMenuItemBuilder::with_id("surface:audit", text)
            .checked(false)
            .build(app)
    })?;
    let governance_item = entries.says("nav.governance", |text| {
        CheckMenuItemBuilder::with_id("surface:governance", text)
            .checked(false)
            .build(app)
    })?;
    let journey_item = entries.says("nav.journey", |text| {
        CheckMenuItemBuilder::with_id("surface:journey", text)
            .checked(false)
            .build(app)
    })?;
    // The Today surface (2026-12-13, decision 7): shipped hidden, like the
    // proof surfaces — the View menu carries the keyboard-reachable reveal.
    let today_item = entries.says("nav.today", |text| {
        CheckMenuItemBuilder::with_id("surface:today", text)
            .checked(false)
            .build(app)
    })?;

    // Text size, as Messages words it. The page owns the size (Settings →
    // Appearance shows the same number); the menu only asks for a step.
    // Only the Mac app's type scale follows the size, so only it has them.
    let text_bigger = entries.says("menu.text.bigger", |text| {
        MenuItemBuilder::with_id("text:bigger", text)
            .accelerator("CmdOrCtrl+=")
            .build(app)
    })?;
    let text_normal = entries.says("menu.text.normal", |text| {
        MenuItemBuilder::with_id("text:normal", text)
            .accelerator("CmdOrCtrl+0")
            .build(app)
    })?;
    let text_smaller = entries.says("menu.text.smaller", |text| {
        MenuItemBuilder::with_id("text:smaller", text)
            .accelerator("CmdOrCtrl+-")
            .build(app)
    })?;

    let fullscreen = entries.standard(app, "menu.fullscreen", PredefinedMenuItem::fullscreen)?;
    let view_submenu = entries.says("menu.view", |text| {
        let mut view_submenu = SubmenuBuilder::new(app, text);
        if cfg!(target_os = "macos") {
            view_submenu = view_submenu
                .item(&text_bigger)
                .item(&text_normal)
                .item(&text_smaller)
                .separator();
        }
        view_submenu
            .item(&memory_item)
            .item(&review_item)
            .item(&audit_item)
            .item(&governance_item)
            .item(&journey_item)
            .item(&today_item)
            .separator()
            .item(&fullscreen)
            .build()
    })?;

    let minimize = entries.standard(app, "menu.minimize", PredefinedMenuItem::minimize)?;
    let close = entries.standard(app, "menu.close", PredefinedMenuItem::close_window)?;
    let window_submenu = entries.says("menu.window", |text| {
        SubmenuBuilder::new(app, text)
            .item(&minimize)
            .separator()
            .item(&close)
            .build()
    })?;

    let help_submenu = entries.says("menu.help", |text| SubmenuBuilder::new(app, text).build())?;

    app.manage(entries);
    MenuBuilder::new(app)
        .item(&app_submenu)
        .item(&file_submenu)
        .item(&edit_submenu)
        .item(&view_submenu)
        .item(&window_submenu)
        .item(&help_submenu)
        .build()
}

/// D7 / III-2 — the bearer token's runtime injection point. Read order: the
/// login keychain (service `com.stewardmem.shell/token`, account `default`), then
/// the shell's own `BRAIN_SHELL_TOKEN`, absent last. Once handed over it is
/// held in JS memory only (see src/lib/api/token.ts); the webview never logs,
/// renders or persists it. The kernel's operator credentials (`AUTH_TOKEN`,
/// `BRAIN_TOKEN`, and their files) are NOT read here: that is the privilege
/// boundary this shell keeps.
///
/// The keychain read runs on the blocking pool — a login-keychain access can
/// wait on a system prompt, and a sync command would freeze the UI.
#[tauri::command]
async fn kernel_token() -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(proof::own_token)
        .await
        .map_err(|_| "kernel_token_failed".to_string())?
}

const PRIVACY_PANE: &str = "x-apple.systempreferences:com.apple.preference.security?Privacy";

pub(crate) fn admit_external(url: &str) -> Result<(), String> {
    if url == PRIVACY_PANE {
        return Ok(());
    }
    let parsed = tauri::Url::parse(url).map_err(|e| format!("chat_link_invalid: {url} ({e})"))?;
    match parsed.scheme() {
        "http" | "https" | "mailto" => Ok(()),
        other => Err(format!("chat_link_scheme_refused: {other}")),
    }
}

/// W-P4/HT-9 — THE EXTERNAL-LINK SEAM: the only way renderer content
/// reaches the system browser. The navigation guard (the plugin above)
/// makes the webview unable to follow a link; this command is the
/// sanctioned detour, and its scheme allowlist lives HERE, in the Rust
/// core — the guest may ask, but the core owns the law. `http`/`https`
/// and `mailto`, and the one Privacy & Security link by its whole text;
/// everything else refuses by name. The opener
/// plugin's default permission set is NOT granted to the renderer (the
/// capability file carries nothing `opener:*`), so there is no second
/// path that bypasses this check.
#[tauri::command]
fn open_external_url(app: tauri::AppHandle, url: String) -> Result<(), String> {
    admit_external(&url)?;
    use tauri_plugin_opener::OpenerExt;
    app.opener()
        .open_url(&url, None::<&str>)
        .map_err(|e| format!("chat_link_open_failed: {e}"))
}

/// III-2/III-3 — write the bearer to the login keychain AND rotate the
/// running kernel's token file. The keychain is the SHELL's bearer; a
/// running kernel reads ITS bearer from `<data_root>/auth-token`, and the
/// kernel's `TokenStore` reloads that file when the path's mtime advances.
/// Writing only the keychain left the running kernel on the OLD token until
/// the app restarted — the first pass's OWED. The rotation's outcome comes
/// back to the caller so the Settings panel can say what actually happened;
/// a failed rotation is never reported as a saved-and-live token.
#[tauri::command]
async fn store_kernel_token(
    app: tauri::AppHandle,
    token: String,
) -> Result<sidecar::RotationDto, String> {
    let token = token::from_page(build_channel(), token).map_err(|e| e.code().to_string())?;
    let for_keychain = token.clone();
    let config = app
        .path()
        .app_config_dir()
        .map_err(|_| token::TokenError::NoteFailed.code().to_string())?;
    tauri::async_runtime::spawn_blocking(move || {
        token::note_set(&config, &for_keychain)?;
        token::write_platform(&for_keychain)
    })
    .await
    .map_err(|_| "keychain_write_failed".to_string())?
    .map_err(|e| e.code().to_string())?;
    rotate_kernel(app, token).await
}

#[cfg(feature = "mas")]
#[tauri::command]
async fn rotate_kernel_token(app: tauri::AppHandle) -> Result<sidecar::RotationDto, String> {
    let token = tauri::async_runtime::spawn_blocking(|| sidecar::new_token(token::write_platform))
        .await
        .map_err(|_| "keychain_write_failed".to_string())?
        .map_err(|error| error.kind().to_string())?;
    rotate_kernel(app, token).await
}

async fn rotate_kernel(
    app: tauri::AppHandle,
    token: String,
) -> Result<sidecar::RotationDto, String> {
    // The rotation is fs work, so it runs on the blocking pool too.
    let rotated = tauri::async_runtime::spawn_blocking(move || {
        let rotated = sidecar::rotate_running_auth(&app, &token);
        jobs::follow_new_token(build_channel(), move || rejoin_jobs(&app));
        rotated
    })
    .await
    .map_err(|_| "rotation_task_failed".to_string())?;

    // A failed rotation is REPORTED, not propagated: the DTO carries the
    // refusal, so the caller renders it rather than losing the state.
    Ok(rotated.unwrap_or_else(|error| sidecar::RotationDto {
        kernel_synced: false,
        data_root_missing: false,
        error: Some(error.kind().to_string()),
        files_written: Vec::new(),
    }))
}

/// III-2 — remove the stored bearer. Clearing an absent item is success.
#[tauri::command]
async fn clear_kernel_token() -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(token::clear_platform)
        .await
        .map_err(|_| "keychain_clear_failed".to_string())?
        .map_err(|e| e.code().to_string())
}

#[tauri::command]
async fn token_set_by_person(app: tauri::AppHandle) -> bool {
    tauri::async_runtime::spawn_blocking(move || {
        let held = token::read_platform().ok().flatten();
        app.path()
            .app_config_dir()
            .is_ok_and(|config| token::set_by_person(&config, held.as_deref()))
    })
    .await
    .unwrap_or(false)
}

pub(crate) fn rejoin_jobs(app: &tauri::AppHandle) {
    jobs::ensure(app, build_channel());
    mirror::ensure(app, build_channel());
}

pub(crate) fn opens_streams(state: &str) -> bool {
    matches!(state, "ready" | "started" | "alreadyRunning")
}

fn follow_jobs(app: &tauri::AppHandle, status: &sidecar::StatusDto) {
    if opens_streams(&status.state) {
        jobs::ensure(app, build_channel());
        mirror::ensure(app, build_channel());
    }
}

/// III-3 — detect. Reads the sealed provenance and probes `/health`; it never
/// spawns, never creates a directory, and never kills a listener it did not
/// start. A refusal is a DTO the gate renders, not a thrown error.
#[tauri::command]
async fn kernel_status(app: tauri::AppHandle) -> Result<sidecar::StatusDto, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let status = sidecar::status(&app);
        resident::refresh_quit(&app);
        follow_jobs(&app, &status);
        #[cfg(not(feature = "mas"))]
        grants::follow(&app, &status.state);
        surface::follow(&app, &status.state);
        status
    })
    .await
    .map_err(|error| format!("kernel_status task failed: {error}"))
}

/// III-3 — start (consent → token → auth file → spawn → bounded wait). The
/// wait runs on the blocking pool, NOT in the webview: the bound and the
/// timeout kill are only enforceable on this side.
#[tauri::command]
async fn kernel_start(app: tauri::AppHandle, consent: bool) -> Result<sidecar::StatusDto, String> {
    tauri::async_runtime::spawn_blocking(move || {
        #[cfg(feature = "mas")]
        if let Err(error) = token::clear_retired_link() {
            eprintln!(
                "brain-shell: a retired kernel token was not deleted: {}",
                error.code()
            );
        }
        let state = app.state::<sidecar::KernelState>();
        let started = sidecar::start(&app, state.inner(), consent);
        #[cfg(feature = "mas")]
        if matches!(started.state.as_str(), "started" | "alreadyRunning") {
            grants::keep_access(&app);
        }
        #[cfg(not(feature = "mas"))]
        grants::follow_now(&app, &started.state);
        surface::follow(&app, &started.state);
        resident::refresh_quit(&app);
        follow_jobs(&app, &started);
        started
    })
    .await
    .map_err(|error| format!("kernel_start task failed: {error}"))
}

/// III-4 — the WIRE diagnosis: what the webview would experience with the
/// running kernel, asked of the kernel itself over the raw loopback stream.
///
/// The renderer cannot tell a blocked response from a rejected bearer from a
/// dead port — the browser engine reports all three as one network failure —
/// so the shell asks, and NAMES the fault: the origin is not allowed, the
/// credential is rejected, no credential is configured, or nothing is
/// listening. Read-only: it never resolves, generates or stores a credential.
#[tauri::command]
async fn kernel_wire_status() -> Result<sidecar::WireDto, String> {
    tauri::async_runtime::spawn_blocking(|| sidecar::wire_status(sidecar::active_port()))
        .await
        .map_err(|_| "wire_status task failed".to_string())
}

/// The credential SELF-HEAL: when the running kernel rejects this app's
/// bearer (`unauthorized`) or none is configured (`no_credential`), adopt the
/// kernel's own token — read from the kernel's on-disk source under the mode
/// law, PROVEN against the live kernel on an authenticated route, and only
/// then written to the keychain. The answer names every candidate tried and
/// why it produced nothing; no token material ever leaves this module.
///
/// Read-only on the kernel's files: the heal never WRITES a token file — a
/// rotation stays the Settings panel's explicit act. Blocking loopback + fs
/// work: the blocking pool, like every edge beside it.
#[cfg(not(feature = "mas"))]
#[tauri::command]
async fn kernel_heal_credential(app: tauri::AppHandle) -> Result<heal::HealDto, String> {
    use tauri::Manager;
    tauri::async_runtime::spawn_blocking(move || {
        let data_root = app
            .path()
            .app_data_dir()
            .map(|dir| dir.join("kernel"))
            .map_err(|error| format!("app_data_dir: {error}"))?;
        let service_root = app
            .path()
            .app_data_dir()
            .map(|dir| dir.join("service"))
            .map_err(|error| format!("app_data_dir: {error}"))?;
        let home = app
            .path()
            .home_dir()
            .map_err(|error| format!("home_dir: {error}"))?;
        let bearer = crate::token::resolve_platform(std::env::var("BRAIN_SHELL_TOKEN").ok());
        let healed = heal::heal_running(&data_root, &service_root, &home, bearer.as_deref());
        jobs::follow_new_token(build_channel(), move || rejoin_jobs(&app));
        Ok(healed)
    })
    .await
    .map_err(|_| "heal task failed".to_string())?
}

/// W-1 — the SERVICE posture's install (posture B). Consent, the port
/// decision, the generated LaunchAgent plist, the mode laws and the version
/// gate all live in `service.rs`; this edge only moves the work to the
/// blocking pool (launchctl and the fs are blocking work, not webview work).
#[cfg(not(feature = "mas"))]
#[tauri::command]
async fn service_install(app: tauri::AppHandle) -> Result<service::InstallDto, String> {
    tauri::async_runtime::spawn_blocking(move || {
        jobs::stop_streams();
        let state = app.state::<sidecar::KernelState>();
        let installed = service::service_install(&app, state.inner());
        if matches!(installed.outcome.as_str(), "installed" | "alreadyInstalled") {
            rejoin_jobs(&app);
            surface::follow(&app, "ready");
        }
        resident::refresh_quit(&app);
        installed
    })
    .await
    .map_err(|error| format!("service_install task failed: {error}"))
}

/// W-1 — the SERVICE posture's uninstall: bootout OUR label, remove OUR
/// plist, enumerate. The data root is OFFERED by the DTO, never deleted
/// here; clearing it is `service_remove_data`, its own named act.
#[cfg(not(feature = "mas"))]
#[tauri::command]
async fn service_uninstall(app: tauri::AppHandle) -> Result<service::UninstallDto, String> {
    tauri::async_runtime::spawn_blocking(move || {
        jobs::stop_streams();
        let removed = service::service_uninstall(&app);
        resident::refresh_quit(&app);
        removed
    })
    .await
    .map_err(|error| format!("service_uninstall task failed: {error}"))
}

/// W-4 — the OFFERED service-data removal: deletes exactly the service root
/// the uninstall DTO named. A named act with a named path, never silent.
#[cfg(not(feature = "mas"))]
#[tauri::command]
async fn service_remove_data(app: tauri::AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || service::service_remove_data(&app))
        .await
        .map_err(|error| format!("service_remove_data task failed: {error}"))?
        .map_err(|error| error.kind().to_string())
}

/// W-2 — the posture marker's reading: what the user CHOSE (the machine's
/// reality — launchd, the probe — is reported beside it by the caller).
#[cfg(not(feature = "mas"))]
#[tauri::command]
async fn service_posture(app: tauri::AppHandle) -> Result<service::PostureReport, String> {
    tauri::async_runtime::spawn_blocking(move || service::posture_report(&app))
        .await
        .map_err(|error| format!("service_posture task failed: {error}"))
}

/// W-2 — the posture choice, validated and saved. There is NO token
/// parameter: posture C never receives a credential through this app (the
/// operator pastes it into the remote kernel's own auth file).
#[cfg(not(feature = "mas"))]
#[tauri::command]
async fn store_service_posture(
    app: tauri::AppHandle,
    posture: String,
    url: Option<String>,
) -> Result<service::PostureDto, String> {
    tauri::async_runtime::spawn_blocking(move || {
        jobs::stop_streams();
        service::posture_store(&app, &posture, url.as_deref())
    })
    .await
    .map_err(|error| format!("store_service_posture task failed: {error}"))?
    .map_err(|error| error.kind().to_string())
}

/// W-T1 — the detection report the wizard's proposal cards consume. Every
/// card carries its evidence path; the offered sidecar for D5 is the app's
/// own sealed kernel (what posture B would serve). Read-only by law.
#[cfg(not(feature = "mas"))]
#[tauri::command]
async fn detect_cards(app: tauri::AppHandle) -> Result<detect::DetectDto, String> {
    use tauri::Manager;
    tauri::async_runtime::spawn_blocking(move || {
        let home = app
            .path()
            .home_dir()
            .map_err(|error| format!("home_dir: {error}"))?;
        let offered = signature::program(sidecar::SIDECAR_NAME).ok();
        Ok(detect::detect_all(&home, offered.as_deref()))
    })
    .await
    .map_err(|error| format!("detect_cards task failed: {error}"))?
}

/// The workspace import — the REPORT (the default act; lands nothing).
/// `sourcePath` must name a file inside the documented OpenClaw workspace;
/// the sidecar does every store-level check and its JSON is the answer.
#[cfg(not(feature = "mas"))]
#[tauri::command]
async fn import_report(
    app: tauri::AppHandle,
    source_path: String,
) -> Result<import::ImportOutcome, String> {
    tauri::async_runtime::spawn_blocking(move || import::report(&app, &source_path))
        .await
        .map_err(|error| format!("import_report task failed: {error}"))?
}

/// The workspace import — the COMMIT (the named act; the batch id comes
/// from the report the user saw; the tool refuses a stale one).
#[cfg(not(feature = "mas"))]
#[tauri::command]
async fn import_commit(
    app: tauri::AppHandle,
    source_path: String,
    batch_id: String,
) -> Result<import::ImportOutcome, String> {
    tauri::async_runtime::spawn_blocking(move || import::commit(&app, &source_path, &batch_id))
        .await
        .map_err(|error| format!("import_commit task failed: {error}"))?
}

/// The workspace import — the REVERSAL (the undo one click from the
/// outcome; the receipt names what the batch created).
#[cfg(not(feature = "mas"))]
#[tauri::command]
async fn import_revert(
    app: tauri::AppHandle,
    batch_id: String,
) -> Result<import::ImportOutcome, String> {
    tauri::async_runtime::spawn_blocking(move || import::revert(&app, &batch_id))
        .await
        .map_err(|error| format!("import_revert task failed: {error}"))?
}

/// The workspace candidates the Settings surface offers BY NAME (metadata
/// only — the D3 listing's shape; the contents are the user's).
#[cfg(not(feature = "mas"))]
#[tauri::command]
async fn import_workspace_candidates(
    app: tauri::AppHandle,
) -> Result<Vec<import::ImportCandidateDto>, String> {
    tauri::async_runtime::spawn_blocking(move || import::workspace_candidates(&app))
        .await
        .map_err(|error| format!("import_workspace_candidates task failed: {error}"))?
}

/// CG-12 — the rerank choice's READING: the marker beside the posture
/// marker, the staged reality beside it, and the posture the app would act
/// on. Read-only; the kernel's live state comes over the typed wire
/// (`fetchRerankState`), never through here.
#[cfg(not(feature = "mas"))]
#[tauri::command]
async fn rerank_posture(app: tauri::AppHandle) -> Result<rerank::RerankDto, String> {
    tauri::async_runtime::spawn_blocking(move || rerank::rerank_posture(&app))
        .await
        .map_err(|error| format!("rerank_posture task failed: {error}"))
}

/// CG-12 — the rerank CHOICE, made real: refuse an external posture (P-9),
/// stage the disclosed model, write the 0600 marker, restart the owned
/// kernel (A: stop+start; B: the plist rewritten, then the agent booted
/// out and bootstrapped). A refused or failed flow arms NOTHING — the
/// marker is the CHOICE, and it is written only once the reality can hold
/// it.
#[cfg(not(feature = "mas"))]
#[tauri::command]
async fn rerank_set_enabled(
    app: tauri::AppHandle,
    enable: bool,
) -> Result<rerank::RerankOutcomeDto, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<sidecar::KernelState>();
        let outcome = rerank::rerank_set_enabled(&app, state.inner(), enable);
        rejoin_jobs(&app);
        outcome
    })
    .await
    .map_err(|error| format!("rerank_set_enabled task failed: {error}"))
}

#[tauri::command]
async fn search_model_status(app: tauri::AppHandle) -> Result<search_model::Status, String> {
    tauri::async_runtime::spawn_blocking(move || search_model::status(&app))
        .await
        .map_err(|error| format!("search_model_status task failed: {error}"))?
}

#[tauri::command]
async fn search_model_download(app: tauri::AppHandle) -> Result<choice::Outcome, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<sidecar::KernelState>();
        let outcome = search_model::download(&app, state.inner());
        rejoin_jobs(&app);
        outcome
    })
    .await
    .map_err(|error| format!("search_model_download task failed: {error}"))?
}

/// III-4 — the update CHECK. Read-only: it never installs and never writes.
/// The answer is a DTO, never a thrown error, and `unreachable` is its own
/// state — an endpoint that cannot be reached is never "you are up to date".
#[cfg(not(feature = "mas"))]
#[tauri::command]
async fn update_check(app: tauri::AppHandle) -> Result<updater::UpdateDto, String> {
    updater::check(&app).await
}

/// III-4 — the update INSTALL. The same gate, then the download, then the
/// install and the relaunch. A refusal never reaches the download.
#[cfg(not(feature = "mas"))]
#[tauri::command]
async fn update_install(app: tauri::AppHandle) -> Result<updater::UpdateDto, String> {
    updater::install(&app).await
}

/// The distribution channel this binary was built for (PLAN_MAS_FORK §3).
/// The renderer gates the direct channel's affordances on it — the store
/// edition renders no updater surface and never learns an update endpoint.
#[tauri::command]
fn build_channel() -> &'static str {
    channel()
}

pub(crate) fn channel() -> &'static str {
    if cfg!(feature = "mas") {
        "mas"
    } else {
        "direct"
    }
}

#[tauri::command(async)]
fn platform_capabilities(app: tauri::AppHandle) -> capabilities::PlatformCapabilities {
    capabilities::read_platform_capabilities(build_channel(), surface::spotlight_refusal(&app))
}

#[tauri::command]
fn permission_receipt() -> serde_json::Value {
    capabilities::permission_receipt()
}

/// The user's macOS accent, as sRGB bytes: `accent` for rings and controls,
/// `selection` for filled buttons.
#[derive(Clone, Debug, serde::Serialize)]
struct SystemAccent {
    accent: [u8; 3],
    selection: [u8; 3],
}

/// The accent chosen in System Settings. WebKit answers a page's
/// `AccentColor` with the default blue whatever the user chose, so the core
/// reads AppKit. `None` off macOS. Not `async`: AppKit is read on the main
/// thread, where a synchronous command runs.
#[tauri::command]
fn system_accent() -> Option<SystemAccent> {
    #[cfg(target_os = "macos")]
    {
        use objc2_app_kit::{NSColor, NSColorSpace};
        let bytes = |color: &NSColor| {
            let color = color.colorUsingColorSpace(&NSColorSpace::sRGBColorSpace())?;
            let byte = |part: f64| (part.clamp(0.0, 1.0) * 255.0).round() as u8;
            Some([
                byte(color.redComponent()),
                byte(color.greenComponent()),
                byte(color.blueComponent()),
            ])
        };
        Some(SystemAccent {
            accent: bytes(&NSColor::controlAccentColor())?,
            selection: bytes(&NSColor::selectedContentBackgroundColor())?,
        })
    }
    #[cfg(not(target_os = "macos"))]
    None
}

/// One SF Symbol as an alpha mask: its size in ems and a base64 TIFF.
#[derive(Clone, Debug, serde::Serialize)]
struct SystemSymbol {
    width: f64,
    height: f64,
    data: String,
}

/// The system's own icons, drawn by AppKit for the page to use as masks. A
/// name this macOS does not know is left out and the page draws its fallback.
/// Empty off macOS. Synchronous for the reason `system_accent` is.
#[tauri::command]
fn system_symbols(
    names: Vec<String>,
) -> Result<std::collections::BTreeMap<String, SystemSymbol>, &'static str> {
    if names.len() > MAX_SYMBOL_NAMES {
        return Err("too_many_names");
    }
    if names.iter().any(|name| name.len() > MAX_SYMBOL_NAME_BYTES) {
        return Err("name_too_long");
    }
    Ok(names
        .into_iter()
        .filter_map(|name| draw_symbol(&name).map(|symbol| (name, symbol)))
        .collect())
}

const MAX_SYMBOL_NAMES: usize = 64;
const MAX_SYMBOL_NAME_BYTES: usize = 128;

#[cfg(target_os = "macos")]
fn draw_symbol(name: &str) -> Option<SystemSymbol> {
    use objc2_app_kit::{NSImage, NSImageSymbolConfiguration, NSTIFFCompression};
    use objc2_foundation::{NSDataBase64EncodingOptions, NSString};
    /// Large enough for the app's biggest icon on a 2x display.
    const POINTS: f64 = 48.0;
    /// `NSFontWeightRegular`; reading the extern constant would need `unsafe`.
    const REGULAR: f64 = 0.0;
    let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str(name),
        None,
    )?;
    let image = image.imageWithSymbolConfiguration(
        &NSImageSymbolConfiguration::configurationWithPointSize_weight(POINTS, REGULAR),
    )?;
    let size = image.size();
    let tiff = image.TIFFRepresentationUsingCompression_factor(NSTIFFCompression::LZW, 0.0)?;
    Some(SystemSymbol {
        width: size.width / POINTS,
        height: size.height / POINTS,
        data: tiff
            .base64EncodedStringWithOptions(NSDataBase64EncodingOptions(0))
            .to_string(),
    })
}

#[cfg(not(target_os = "macos"))]
fn draw_symbol(_name: &str) -> Option<SystemSymbol> {
    None
}

/// The optional Signal gateway module's local posture (PLAN_MAS_FORK §1):
/// DESCRIBE + DETECT, nothing more. The gateway is a SEPARATE, AGPL-licensed
/// process the user installs themselves from the website — this command
/// never installs, downloads, executes, or configures it (guideline
/// 2.4.5(iv)); it probes the gateway's documented loopback address with a
/// bounded TCP connect and reports what it found. A sandboxed app may
/// connect out to localhost (`network.client`), which is exactly this shape.
#[tauri::command]
fn signal_gateway_status() -> SignalGatewayStatus {
    // tools/signal-gateway/config.example.yaml: 127.0.0.1:8080, loopback-only
    // unless the operator deliberately widened it — the app probes the
    // documented default and nothing else.
    let address = std::net::SocketAddr::from(([127, 0, 0, 1], 8080));
    let bound =
        std::net::TcpStream::connect_timeout(&address, std::time::Duration::from_millis(300))
            .is_ok();
    SignalGatewayStatus {
        present: bound,
        address: "127.0.0.1:8080".to_string(),
    }
}

/// The detect-only DTO: whether a gateway answered on the documented
/// loopback address. No version, no capability list, no content — the less
/// the surface says, the less there is to review (4.2.3(i): fully
/// functional without it).
#[derive(Clone, Debug, serde::Serialize)]
struct SignalGatewayStatus {
    present: bool,
    address: String,
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let context = tauri::generate_context!();
    let builder = tauri::Builder::default();
    #[cfg(not(feature = "mas"))]
    let builder = if single_instance::may_register(&context.config().identifier) {
        builder.plugin(tauri_plugin_single_instance::init(
            single_instance::hand_over,
        ))
    } else {
        eprintln!(
            "shell: the single-instance socket belongs to another account; this launch runs without it"
        );
        builder
    };
    let builder = builder
        .manage(sidecar::KernelState::default())
        .manage(resident::Resident::new(build_channel()))
        .manage(deep_link::PendingLink::default())
        .manage(jobs::JobStream::default())
        .manage(term::Terminal::default())
        .on_window_event(resident::on_window_event)
        .plugin(
            WindowStateBuilder::default()
                .with_state_flags(StateFlags::all() & !StateFlags::VISIBLE)
                .build(),
        )
        // The window starts hidden (both configs). Revealing only on a
        // finished page load means no half-painted frame and no white
        // flash before the page paints its own colours. The plugin above never
        // shows it: VISIBLE is excluded from its state flags, so this hook
        // is the only reveal path in release.
        .on_page_load(|webview, payload| {
            if payload.event() != PageLoadEvent::Finished {
                return;
            }
            let window = webview.window();
            match window.is_visible() {
                Ok(true) => {}
                _ => {
                    if let Err(err) = window.show() {
                        eprintln!("shell: show after page load failed: {err}");
                        return;
                    }
                    if let Err(err) = window.set_focus() {
                        eprintln!("shell: focus after page load failed: {err}");
                    }
                }
            }
        })
        .setup(|app| {
            // The native menu (HIG structure above) + the settings event:
            // the ⌘, selection crosses to the webview, where the frame owns
            // the preferences surface.
            let handle = app.handle().clone();
            proof::settle(&handle);
            #[cfg(not(feature = "mas"))]
            service::repair_at_launch(&handle);
            // Light or dark as last chosen, before the window is first shown.
            appearance::restore(&handle);
            let menu = build_native_menu(&handle)?;
            app.set_menu(menu.clone())?;
            resident::build_tray(&handle)?;
            // The View menu's surface toggles arrive here; muda has already
            // flipped the item on macOS, so `is_checked()` is the click's
            // new state. The webview applies it and answers with
            // `surfaces://sync` (the whole map), keeping the menu's
            // checkmarks true to the store.
            let menu_events = menu.clone();
            app.on_menu_event(move |_app, event| {
                if resident::on_tray_item(_app, event.id().0.as_str()) {
                    return;
                }
                if event.id().0 == "settings" {
                    use tauri::Emitter;
                    resident::show_main(_app);
                    if let Err(error) = _app.emit("settings://open", ()) {
                        eprintln!("settings menu event could not reach the webview: {error}");
                    }
                    return;
                }
                if let Some(step) = event.id().0.strip_prefix("text:") {
                    use tauri::Emitter;
                    if let Err(error) = _app.emit("appearance://text-size", step) {
                        eprintln!("text size menu event could not reach the webview: {error}");
                    }
                    return;
                }
                if let Some(surface) = event.id().0.strip_prefix("surface:") {
                    use tauri::Emitter;
                    let visible = menu_events
                        .get(event.id().0.as_str())
                        .and_then(|item| item.as_check_menuitem().map(|check| check.is_checked()))
                        .and_then(Result::ok)
                        .unwrap_or(false);
                    if let Err(error) = _app.emit(
                        "surfaces://toggle",
                        serde_json::json!({ "surface": surface, "visible": visible }),
                    ) {
                        eprintln!("surface menu event could not reach the webview: {error}");
                    }
                }
            });
            // The webview owns the surfaces' visibility; every change (the
            // View menu, the right-click menu, the palette) comes back here
            // and sets the matching checkmarks.
            use tauri::Listener;
            let menu_sync = menu;
            app.listen("surfaces://sync", move |event| {
                let Ok(map) = serde_json::from_str::<serde_json::Value>(event.payload()) else {
                    return;
                };
                for key in [
                    "memory",
                    "review",
                    "audit",
                    "governance",
                    "journey",
                    "today",
                ] {
                    let visible = map.get(key).and_then(|v| v.as_bool()).unwrap_or(false);
                    if let Some(item) = menu_sync.get(format!("surface:{key}").as_str())
                        && let Some(check) = item.as_check_menuitem()
                        && let Err(error) = check.set_checked(visible)
                    {
                        eprintln!("surface menu checkmark for {key} not synced: {error}");
                    }
                }
            });
            // Dev safety net: a dev server that never finishes loading must
            // not leave an invisible window. Release still reveals only
            // from the finished page load hook above.
            #[cfg(debug_assertions)]
            if let Some(window) = app.get_webview_window("main")
                && !window.is_visible().unwrap_or(false)
                && let Err(err) = window.show()
            {
                eprintln!("shell: debug show failed: {err}");
            }
            Ok(())
        });
    // III-4 — the updater plugin, and NOTHING of it to the webview: the
    // capability grants no `updater:*` permission, so the renderer cannot
    // check or install anything. The Rust core owns both, and it reads the
    // pinned public key from the app's own configuration. ABSENT from the
    // `mas` build entirely (2.5.2: the store owns updates) — an excision,
    // not a runtime flag, which is why the registration lives on its own
    // statement and not in the chain above (a method chain cannot carry a
    // cfg gate).
    #[cfg(not(feature = "mas"))]
    let builder = builder.plugin(tauri_plugin_updater::Builder::new().build());
    // W-P4/HT-9 — THE NAVIGATION GUARD: the webview's ONLY permitted
    // origins are the app's own — the `tauri` scheme, `about:` pages, and
    // (debug builds only) the dev server. A link that reaches the screen,
    // however it got there (recalled memory echoed by the model, the
    // model's own prose), can NEVER navigate the one window: returning
    // false cancels the navigation. The plugin-level hook is deliberate —
    // it is the one form that covers CONFIG-DECLARED windows (the main
    // window is config, not code; a WebviewWindowBuilder method would
    // never run for it).
    let builder = builder.plugin(
        tauri::plugin::Builder::<tauri::Wry>::new("shell-navigation-guard")
            .on_navigation(|_webview, url| {
                let allowed = url.scheme() == "tauri"
                    || url.as_str().starts_with("about:")
                    || (cfg!(debug_assertions)
                        && (url.host_str() == Some("localhost")
                            || url.host_str() == Some("127.0.0.1")));
                if !allowed {
                    eprintln!("shell: navigation refused: {url}");
                }
                allowed
            })
            .build(),
    );
    // W-P4/HT-9 — the opener: the external-link seam the guard pairs
    // with. Links do not navigate (the guard cancels that); the only way
    // renderer content reaches the system browser is the
    // `open_external_url` command below, whose scheme allowlist lives
    // HERE, in the Rust core.
    let builder = builder.plugin(tauri_plugin_opener::init());
    let builder = builder.plugin(tauri_plugin_dialog::init());
    let app = builder
        .invoke_handler(tauri::generate_handler![
            kernel_token,
            proof::kernel_proven,
            open_external_url,
            store_kernel_token,
            #[cfg(feature = "mas")]
            rotate_kernel_token,
            clear_kernel_token,
            token_set_by_person,
            kernel_status,
            kernel_start,
            kernel_wire_status,
            #[cfg(not(feature = "mas"))]
            kernel_heal_credential,
            build_channel,
            platform_capabilities,
            permission_receipt,
            deep_link::take_deep_link,
            search_model_status,
            search_model_download,
            grants::pick_folder,
            grants::held_folders,
            grants::revoke_folder,
            mirror::mirror_choose,
            mirror::mirror_status,
            mirror::mirror_stop,
            surface::surface_status,
            surface::surface_set,
            jobs::jobs_snapshot,
            resident::resident_sync,
            resident::resident_hide,
            resident::resident_language,
            signature::programs_refused,
            signal_gateway_status,
            system_accent,
            system_symbols,
            appearance::set_appearance,
            appearance::font_families,
            native_text::copy_text,
            native_text::speak,
            native_text::is_speaking,
            native_text::stop_speaking,
            native_text::dictation,
            talk::talk_listen,
            talk::talk_stop,
            talk::talk_available,
            term::term_commands,
            term::term_run,
            term::term_send,
            term::term_stop,
            #[cfg(not(feature = "mas"))]
            service_install,
            #[cfg(not(feature = "mas"))]
            service_uninstall,
            #[cfg(not(feature = "mas"))]
            service_remove_data,
            #[cfg(not(feature = "mas"))]
            service_posture,
            #[cfg(not(feature = "mas"))]
            store_service_posture,
            #[cfg(not(feature = "mas"))]
            detect_cards,
            #[cfg(not(feature = "mas"))]
            import_report,
            #[cfg(not(feature = "mas"))]
            import_commit,
            #[cfg(not(feature = "mas"))]
            import_revert,
            #[cfg(not(feature = "mas"))]
            import_workspace_candidates,
            #[cfg(not(feature = "mas"))]
            import::import_folder,
            #[cfg(not(feature = "mas"))]
            import::approve_folders,
            #[cfg(not(feature = "mas"))]
            grants::read_folders,
            #[cfg(not(feature = "mas"))]
            grants::reconcile_folders,
            #[cfg(not(feature = "mas"))]
            rerank_posture,
            #[cfg(not(feature = "mas"))]
            rerank_set_enabled,
            #[cfg(not(feature = "mas"))]
            update_check,
            #[cfg(not(feature = "mas"))]
            update_install,
            recall_memory,
            shape_recall_command,
            verify_claim_command,
            shape_verify_command,
            forget_memory,
            shape_forget_command
        ])
        .build(context)
        .expect("error while building the shell");
    app.run(|handle, event| match event {
        #[cfg(target_os = "macos")]
        tauri::RunEvent::Opened { urls } => deep_link::deliver(handle, &urls),
        #[cfg(target_os = "macos")]
        tauri::RunEvent::Reopen {
            has_visible_windows,
            ..
        } => resident::on_reopen(handle, has_visible_windows),
        tauri::RunEvent::Exit => {
            handle.state::<term::Terminal>().stop();
            activity::leave();
            // Only the child this process spawned is held; an attached kernel
            // is not ours to stop. A kill failure is the one thing the exit
            // path can still say out loud.
            if let Some(error) = sidecar::shutdown_app(handle) {
                eprintln!("brain-shell: the spawned kernel could not be killed: {error}");
            }
        }
        _ => {}
    });
}

#[cfg(all(test, target_os = "macos"))]
mod symbol_pins {
    use super::{MAX_SYMBOL_NAME_BYTES, MAX_SYMBOL_NAMES, draw_symbol, system_symbols};

    /// A misspelled name draws nothing and the app silently shows the drawn
    /// fallback, so every name `icons.ts` asks for is drawn here.
    #[test]
    fn every_icon_the_app_names_is_a_system_symbol() {
        let names: Vec<&str> = include_str!("../../src/lib/icons.ts")
            .split("= icon('")
            .skip(1)
            .filter_map(|rest| rest.split('\'').next())
            .collect();
        assert!(names.len() > 20, "the scan reads icons.ts: {names:?}");
        for name in names {
            let symbol = draw_symbol(name).unwrap_or_else(|| panic!("{name} is not a symbol"));
            // A flat symbol such as `minus` is wide and short: drawn is
            // either side reaching past a third of the point size.
            assert!(symbol.width.max(symbol.height) > 0.3, "{name} is empty");
            assert!(symbol.data.len() > 1000, "{name} carries no drawing");
        }
        assert!(draw_symbol("no.such.symbol").is_none());
    }

    #[test]
    fn bounded_page_refuses_too_many_names() {
        let ask = |count: usize| {
            system_symbols((0..count).map(|index| format!("no.such.{index}")).collect())
        };
        assert!(ask(MAX_SYMBOL_NAMES).is_ok_and(|drawn| drawn.is_empty()));
        assert_eq!(ask(MAX_SYMBOL_NAMES + 1).err(), Some("too_many_names"));
        assert_eq!(MAX_SYMBOL_NAMES, 64);
        let asked = include_str!("../../src/lib/icons.ts")
            .matches("= icon('")
            .count();
        assert!((1..=MAX_SYMBOL_NAMES).contains(&asked), "{asked}");
    }

    #[test]
    fn bounded_page_refuses_a_name_that_is_too_long() {
        let ask = |bytes: usize| {
            system_symbols(vec!["xmark".to_string(), "a".repeat(bytes)]).map(|drawn| drawn.len())
        };
        assert_eq!(ask(MAX_SYMBOL_NAME_BYTES), Ok(1));
        assert_eq!(ask(MAX_SYMBOL_NAME_BYTES + 1), Err("name_too_long"));
        assert_eq!(MAX_SYMBOL_NAME_BYTES, 128);
    }
}
