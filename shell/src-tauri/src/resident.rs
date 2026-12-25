use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};

use brain_shell_native::surface_forget;
use tauri::menu::{IsMenuItem, Menu, MenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, Manager, Window, WindowEvent, Wry};

use crate::app_menu::AppMenu;
use crate::jobs::Job;
use crate::jobs_report::is_phase;
use crate::{activity, sidecar, surface};

pub const MAIN: &str = "main";
pub const ENGLISH: &str = "en";
const GENERAL_PHASE: &str = "working";
const CATALOGS: [(&str, &str); 5] = [
    (ENGLISH, include_str!("../../src/lib/i18n/en.json")),
    ("nl", include_str!("../../src/lib/i18n/nl.json")),
    ("de", include_str!("../../src/lib/i18n/de.json")),
    ("fr", include_str!("../../src/lib/i18n/fr.json")),
    ("es", include_str!("../../src/lib/i18n/es.json")),
];
const LOST: &str = "kernel://lost";
const JOB: &str = "job";
const QUIT: &str = "quit";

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

type Words = HashMap<String, String>;

static WORDS: LazyLock<HashMap<&str, Words>> = LazyLock::new(|| {
    CATALOGS
        .into_iter()
        .filter_map(|(language, catalog)| Some((language, serde_json::from_str(catalog).ok()?)))
        .collect()
});
static LANGUAGE: Mutex<&str> = Mutex::new(ENGLISH);

pub fn word(language: &str, key: &str) -> &'static str {
    WORDS
        .get(language)
        .and_then(|words| words.get(key))
        .map_or("", String::as_str)
}

pub fn known_phase(phase: &str) -> &str {
    if word(ENGLISH, &format!("jobs.phase.{phase}")).is_empty() {
        GENERAL_PHASE
    } else {
        phase
    }
}

pub fn job_line(job: Option<&Job>, language: &str) -> String {
    let word = |key: &str| word(language, key);
    let Some(job) = job else {
        return word("jobs.none").to_string();
    };
    let detail = match job.state.as_str() {
        state @ ("queued" | "waiting_approval") => word(&format!("jobs.state.{state}")).to_string(),
        _ if !is_phase(&job.phase) => word("jobs.state.running").to_string(),
        _ => {
            let phase = word(&format!("jobs.phase.{}", known_phase(&job.phase)));
            if job.total == 0 {
                phase.to_string()
            } else {
                word("jobs.progress")
                    .replace("{phase}", phase)
                    .replace("{done}", &job.done.to_string())
                    .replace("{total}", &job.total.to_string())
            }
        }
    };
    format!("{} · {detail}", word(&format!("jobs.kind.{}", job.kind)))
}

pub fn language() -> &'static str {
    *LANGUAGE.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn speak(language: &str) -> bool {
    let Some((known, _)) = WORDS.get_key_value(language) else {
        return false;
    };
    let mut spoken = LANGUAGE.lock().unwrap_or_else(PoisonError::into_inner);
    std::mem::replace(&mut *spoken, known) != *known
}

#[tauri::command]
pub fn resident_language(app: AppHandle, language: String) {
    if speak(&language) {
        relabel(&app, |id| id != JOB);
        if let Some(menu) = app.try_state::<AppMenu<Wry>>() {
            menu.reword(&language);
        }
        activity::reworded(&app);
    }
}

pub fn tray_items(holds_kernel: bool, language: &str) -> [TrayItem; 4] {
    let quit = if holds_kernel {
        "menu.quit.stop"
    } else {
        "menu.quit.keep"
    };
    [
        TrayItem {
            id: "show",
            label: word(language, "menu.show"),
            enabled: true,
        },
        TrayItem {
            id: JOB,
            label: word(language, "jobs.none"),
            enabled: false,
        },
        TrayItem {
            id: "settings",
            label: word(language, "menu.settings"),
            enabled: true,
        },
        TrayItem {
            id: QUIT,
            label: word(language, quit),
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

struct Entries(Vec<MenuItem<Wry>>);

fn holds_kernel(app: &AppHandle) -> bool {
    sidecar::child_alive(app.state::<sidecar::KernelState>().inner())
}

pub fn build_tray(app: &AppHandle) -> tauri::Result<()> {
    let items = tray_items(holds_kernel(app), language())
        .iter()
        .map(|item| MenuItem::with_id(app, item.id, item.label, item.enabled, None::<&str>))
        .collect::<tauri::Result<Vec<_>>>()?;
    let entries: Vec<&dyn IsMenuItem<Wry>> = items
        .iter()
        .map(|item| item as &dyn IsMenuItem<Wry>)
        .collect();
    let menu = Menu::with_items(app, &entries)?;
    app.manage(Entries(items));
    TrayIconBuilder::with_id(MAIN)
        .icon_templated(tauri::include_image!("icons/tray.png"))
        .tooltip("StewardMem")
        .menu(&menu)
        .show_menu_on_left_click(true)
        .build(app)?;
    Ok(())
}

fn say(app: &AppHandle, id: &str, label: &str) {
    let entries = app.try_state::<Entries>();
    let entry = entries
        .as_ref()
        .and_then(|entries| entries.0.iter().find(|entry| entry.id() == id));
    if let Some(entry) = entry
        && let Err(error) = entry.set_text(label)
    {
        eprintln!("shell: the tray's {id} entry was not refreshed: {error}");
    }
}

fn relabel(app: &AppHandle, wanted: impl Fn(&str) -> bool) {
    for item in tray_items(holds_kernel(app), language()) {
        if wanted(item.id) {
            say(app, item.id, item.label);
        }
    }
}

pub fn refresh_quit(app: &AppHandle) {
    relabel(app, |id| id == QUIT);
}

pub fn watch_kernel(app: &AppHandle, pid: u32) {
    let app = app.clone();
    let watching = std::thread::Builder::new()
        .name("kernel-watch".to_string())
        .spawn(move || {
            let state = app.state::<sidecar::KernelState>();
            sidecar::watch_child(state.inner(), pid, |exit| {
                refresh_quit(&app);
                if let Err(code) = surface::kernel_lost(state.inner(), pid, surface_forget) {
                    eprintln!("shell: the kit keeps the ended kernel's credential: {code}");
                }
                if let Err(error) = app.emit(LOST, exit) {
                    eprintln!("shell: the page was not told that its kernel ended: {error}");
                }
            });
        });
    if let Err(error) = watching {
        eprintln!("shell: the kernel runs unwatched: {error}");
    }
}

pub fn refresh_job(app: &AppHandle, line: &str) {
    say(app, JOB, line);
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
        QUIT => app.exit(0),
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
