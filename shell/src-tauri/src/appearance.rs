//! Appearance: whether the app is light or dark, and which fonts this Mac has.
//!
//! Light or dark is the app's own `NSAppearance` (tao's `set_theme`), so the
//! window, its sidebar material, the menus and the pop-up lists all follow it,
//! and the page sees it as `prefers-color-scheme`. The choice is kept in one
//! small file beside the app's settings, so the window opens in it before the
//! page has loaded.

use std::path::{Path, PathBuf};

use tauri::Manager;

const FILE: &str = "appearance";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    /// Follow System Settings.
    Auto,
    Light,
    Dark,
}

impl Mode {
    pub(crate) fn parse(word: &str) -> Option<Self> {
        match word.trim() {
            "auto" => Some(Self::Auto),
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            _ => None,
        }
    }

    fn word(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    fn theme(self) -> Option<tauri::Theme> {
        match self {
            Self::Auto => None,
            Self::Light => Some(tauri::Theme::Light),
            Self::Dark => Some(tauri::Theme::Dark),
        }
    }
}

/// A missing or unreadable file means the app was never told otherwise.
pub(crate) fn read(path: &Path) -> Mode {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|word| Mode::parse(&word))
        .unwrap_or(Mode::Auto)
}

pub(crate) fn write(path: &Path, mode: Mode) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, mode.word())
}

fn file(app: &tauri::AppHandle) -> Option<PathBuf> {
    app.path().app_config_dir().ok().map(|dir| dir.join(FILE))
}

/// At launch, before the window is shown.
pub(crate) fn restore(app: &tauri::AppHandle) {
    if let Some(path) = file(app) {
        app.set_theme(read(&path).theme());
    }
}

/// `auto`, `light` or `dark`. The change shows at once; a failed save is
/// reported, so the page does not claim a choice the next launch will forget.
#[tauri::command]
pub(crate) fn set_appearance(app: tauri::AppHandle, mode: String) -> Result<(), String> {
    let mode = Mode::parse(&mode).ok_or_else(|| "appearance_unknown".to_string())?;
    app.set_theme(mode.theme());
    let path = file(&app).ok_or_else(|| "appearance_not_saved".to_string())?;
    write(&path, mode).map_err(|_| "appearance_not_saved".to_string())
}

/// The font families installed on this Mac, sorted as the system sorts them,
/// and the ones among them with a fixed-pitch face (for code).
#[derive(Clone, Debug, Default, serde::Serialize)]
pub(crate) struct FontFamilies {
    all: Vec<String>,
    fixed: Vec<String>,
}

/// Synchronous so AppKit is asked on the main thread. Empty off macOS: the
/// page then offers the system's own families only.
#[tauri::command]
pub(crate) fn font_families() -> FontFamilies {
    #[cfg(target_os = "macos")]
    {
        installed().unwrap_or_default()
    }
    #[cfg(not(target_os = "macos"))]
    FontFamilies::default()
}

#[cfg(target_os = "macos")]
pub(crate) fn installed() -> Option<FontFamilies> {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSFontManager, NSFontTraitMask};
    use objc2_foundation::NSNumber;

    let manager = NSFontManager::sharedFontManager(MainThreadMarker::new()?);
    let mut families = FontFamilies::default();
    for family in manager.availableFontFamilies().iter() {
        let name = family.to_string();
        // A leading dot marks the system's private faces.
        if name.starts_with('.') {
            continue;
        }
        // Each member is [font name, face, weight, traits].
        let fixed = manager
            .availableMembersOfFontFamily(&family)
            .is_some_and(|members| {
                members.iter().any(|member| {
                    member.count() > 3
                        && member
                            .objectAtIndex(3)
                            .downcast::<NSNumber>()
                            .is_ok_and(|traits| {
                                traits.unsignedIntegerValue()
                                    & NSFontTraitMask::FixedPitchFontMask.bits()
                                    != 0
                            })
                })
            });
        if fixed {
            families.fixed.push(name.clone());
        }
        families.all.push(name);
    }
    Some(families)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_three_words_are_a_choice() {
        assert_eq!(Mode::parse("dark\n"), Some(Mode::Dark));
        assert_eq!(Mode::parse("auto"), Some(Mode::Auto));
        assert_eq!(Mode::parse("Light"), None);
        assert_eq!(Mode::parse(""), None);
    }

    #[test]
    fn the_choice_survives_a_relaunch_and_a_damaged_file_means_auto() {
        let dir = std::env::temp_dir().join(format!("appearance-{}", std::process::id()));
        let path = dir.join("nested").join(FILE);
        assert_eq!(read(&path), Mode::Auto, "never chosen");
        write(&path, Mode::Dark).expect("write");
        assert_eq!(read(&path), Mode::Dark);
        std::fs::write(&path, "purple").expect("damage");
        assert_eq!(read(&path), Mode::Auto);
        std::fs::remove_dir_all(&dir).expect("clean up");
    }
}
