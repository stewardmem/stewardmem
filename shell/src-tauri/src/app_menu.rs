use tauri::menu::{IsMenuItem, MenuItemKind, PredefinedMenuItem};
use tauri::{AppHandle, Runtime};

use crate::resident::{language, word};

pub struct AppMenu<R: Runtime>(Vec<(&'static str, MenuItemKind<R>)>);

impl<R: Runtime> AppMenu<R> {
    pub fn new() -> Self {
        Self(Vec::new())
    }

    pub fn says<T: IsMenuItem<R>>(
        &mut self,
        key: &'static str,
        make: impl FnOnce(&str) -> tauri::Result<T>,
    ) -> tauri::Result<T> {
        let item = make(word(language(), key))?;
        self.0.push((key, item.kind()));
        Ok(item)
    }

    pub fn standard(
        &mut self,
        app: &AppHandle<R>,
        key: &'static str,
        make: fn(&AppHandle<R>, Option<&str>) -> tauri::Result<PredefinedMenuItem<R>>,
    ) -> tauri::Result<PredefinedMenuItem<R>> {
        self.says(key, |text| make(app, Some(text)))
    }

    pub fn reword(&self, language: &str) {
        for (key, item) in &self.0 {
            let label = word(language, key);
            let said = match item {
                MenuItemKind::MenuItem(item) => item.set_text(label),
                MenuItemKind::Submenu(item) => item.set_text(label),
                MenuItemKind::Predefined(item) => item.set_text(label),
                MenuItemKind::Check(item) => item.set_text(label),
                MenuItemKind::Icon(item) => item.set_text(label),
            };
            if let Err(error) = said {
                eprintln!("shell: the menu's {key} entry was not refreshed: {error}");
            }
        }
    }
}
