use std::sync::atomic::{AtomicBool, Ordering};

use tauri::menu::{IsMenuItem, Menu, MenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, Manager, Window, WindowEvent, Wry};

use crate::sidecar;

pub const MAIN: &str = "main";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Close {
    Hide,
    Tell,
    Quit,
}

pub struct TrayItem {
    pub id: &'static str,
    pub label: &'static str,
    pub enabled: bool,
}

pub fn resident_default(channel: &str) -> bool {
    matches!(channel, "mas" | "direct")
}

pub fn close_policy(channel: &str, enabled: bool, told: bool) -> Close {
    match (channel, enabled, told) {
        ("mas", true, false) => Close::Tell,
        ("mas" | "direct", true, _) => Close::Hide,
        _ => Close::Quit,
    }
}

pub fn quit_label(holds_kernel: bool) -> &'static str {
    if holds_kernel {
        "Quit and Stop Memory"
    } else {
        "Quit (Memory Keeps Running)"
    }
}

pub fn tray_items(holds_kernel: bool) -> [TrayItem; 4] {
    [
        TrayItem {
            id: "show",
            label: "Show StewardMem",
            enabled: true,
        },
        TrayItem {
            id: "job",
            label: "No activity",
            enabled: false,
        },
        TrayItem {
            id: "settings",
            label: "Settings…",
            enabled: true,
        },
        TrayItem {
            id: "quit",
            label: quit_label(holds_kernel),
            enabled: true,
        },
    ]
}

pub struct Resident {
    channel: &'static str,
    enabled: AtomicBool,
    told: AtomicBool,
}

impl Resident {
    pub fn new(channel: &'static str) -> Self {
        Self {
            channel,
            enabled: AtomicBool::new(resident_default(channel)),
            told: AtomicBool::new(false),
        }
    }
}

struct QuitItem(MenuItem<Wry>);

fn holds_kernel(app: &AppHandle) -> bool {
    sidecar::child_alive(app.state::<sidecar::KernelState>().inner())
}

pub fn build_tray(app: &AppHandle) -> tauri::Result<()> {
    let items = tray_items(holds_kernel(app))
        .iter()
        .map(|item| MenuItem::with_id(app, item.id, item.label, item.enabled, None::<&str>))
        .collect::<tauri::Result<Vec<_>>>()?;
    let entries: Vec<&dyn IsMenuItem<Wry>> = items
        .iter()
        .map(|item| item as &dyn IsMenuItem<Wry>)
        .collect();
    let menu = Menu::with_items(app, &entries)?;
    if let Some(quit) = items.last() {
        app.manage(QuitItem(quit.clone()));
    }
    TrayIconBuilder::with_id(MAIN)
        .icon_templated(tauri::include_image!("icons/tray.png"))
        .tooltip("StewardMem")
        .menu(&menu)
        .show_menu_on_left_click(true)
        .build(app)?;
    Ok(())
}

pub fn refresh_quit(app: &AppHandle) {
    if let Some(quit) = app.try_state::<QuitItem>()
        && let Err(error) = quit.0.set_text(quit_label(holds_kernel(app)))
    {
        eprintln!("shell: the tray's Quit label was not refreshed: {error}");
    }
}

pub fn show_main(app: &AppHandle) {
    let Some(window) = app.get_webview_window(MAIN) else {
        return;
    };
    if let Err(error) = window.show().and_then(|()| window.set_focus()) {
        eprintln!("shell: the window could not be shown: {error}");
    }
}

pub fn on_tray_item(app: &AppHandle, id: &str) -> bool {
    match id {
        "show" => show_main(app),
        "quit" => app.exit(0),
        _ => return false,
    }
    true
}

pub fn on_window_event(window: &Window, event: &WindowEvent) {
    let WindowEvent::CloseRequested { api, .. } = event else {
        return;
    };
    if window.label() != MAIN {
        return;
    }
    let state = window.state::<Resident>();
    let told = state.told.swap(true, Ordering::SeqCst);
    match close_policy(state.channel, state.enabled.load(Ordering::SeqCst), told) {
        Close::Quit => {}
        Close::Hide => {
            api.prevent_close();
            if let Err(error) = window.hide() {
                eprintln!("shell: the window could not be hidden: {error}");
            }
        }
        Close::Tell => {
            api.prevent_close();
            if let Err(error) = window.emit_to(MAIN, "resident://tell", ()) {
                eprintln!("shell: the menu-bar sentence could not reach the page: {error}");
            }
        }
    }
}

#[cfg(target_os = "macos")]
pub fn on_reopen(app: &AppHandle, has_visible_windows: bool) {
    if !has_visible_windows {
        show_main(app);
    }
}

#[tauri::command]
pub fn resident_sync(state: tauri::State<'_, Resident>, enabled: bool, told: bool) {
    state.enabled.store(enabled, Ordering::SeqCst);
    state.told.fetch_or(told, Ordering::SeqCst);
}

#[tauri::command]
pub fn resident_hide(app: AppHandle) {
    if let Some(window) = app.get_webview_window(MAIN)
        && let Err(error) = window.hide()
    {
        eprintln!("shell: the window could not be hidden: {error}");
    }
}
