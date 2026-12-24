use std::collections::HashMap;

use tauri::menu::{CheckMenuItemBuilder, MenuItemBuilder, PredefinedMenuItem};

use super::app_menu::AppMenu;

const CATALOGS: [(&str, &str); 5] = [
    ("nl", include_str!("../../src/lib/i18n/nl.json")),
    ("de", include_str!("../../src/lib/i18n/de.json")),
    ("fr", include_str!("../../src/lib/i18n/fr.json")),
    ("es", include_str!("../../src/lib/i18n/es.json")),
    ("en", include_str!("../../src/lib/i18n/en.json")),
];

fn catalog(text: &str) -> HashMap<String, String> {
    serde_json::from_str(text).expect("the catalog")
}

fn built() -> String {
    let lib = include_str!("lib.rs");
    let rest = lib
        .split_once("\nfn build_native_menu(")
        .expect("the menu")
        .1;
    let body = rest.split_once("\n}\n").expect("its end").0;
    body.lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn literals() -> (Vec<&'static str>, Vec<&'static str>) {
    let english = catalog(CATALOGS[4].1);
    let built: &'static str = Box::leak(built().into_boxed_str());
    built
        .split('"')
        .skip(1)
        .step_by(2)
        .partition(|text| english.contains_key(*text))
}

#[test]
fn every_label_of_the_menu_comes_from_the_catalogs() {
    let (keys, others) = literals();
    assert_eq!(keys.len(), 31, "{keys:?}");
    assert_eq!(
        others,
        [
            "settings",
            "CmdOrCtrl+,",
            "StewardMem",
            "surface:memory",
            "surface:review",
            "surface:audit",
            "surface:governance",
            "surface:journey",
            "surface:today",
            "text:bigger",
            "CmdOrCtrl+=",
            "text:normal",
            "CmdOrCtrl+0",
            "text:smaller",
            "CmdOrCtrl+-",
            "macos",
        ]
    );
    let built = built().split_whitespace().collect::<Vec<_>>().join(" ");
    for (key, act) in [
        ("menu.app.services", "services"),
        ("menu.app.hide", "hide"),
        ("menu.app.others", "hide_others"),
        ("menu.app.all", "show_all"),
        ("menu.app.quit", "quit"),
        ("menu.close", "close_window"),
        ("menu.undo", "undo"),
        ("menu.redo", "redo"),
        ("menu.cut", "cut"),
        ("chat.actions.copy", "copy"),
        ("menu.paste", "paste"),
        ("menu.all", "select_all"),
        ("menu.fullscreen", "fullscreen"),
        ("menu.minimize", "minimize"),
    ] {
        let named = format!("entries.standard(app, \"{key}\", PredefinedMenuItem::{act})?");
        assert!(built.contains(&named), "{named}");
        assert!(!built.contains(&format!(".{act}(")), "{act} has no text");
    }
    assert!(built.contains("PredefinedMenuItem::about(app, Some(text), None)"));
    assert!(!built.contains(".about("), "about has no text");
    assert!(built.contains("app.manage(entries);"));
}

#[test]
fn the_menu_says_what_the_catalogs_say_in_every_language() {
    let app = tauri::test::mock_app();
    let app = app.handle();
    let mut menu = AppMenu::new();
    let entries: Vec<_> = literals()
        .0
        .into_iter()
        .map(|key| {
            let own = menu.says(key, |text| MenuItemBuilder::new(text).build(app));
            let check = menu.says(key, |text| CheckMenuItemBuilder::new(text).build(app));
            let standard = menu.standard(app, key, PredefinedMenuItem::undo);
            let made = "made off the main thread";
            (
                key,
                own.expect(made),
                check.expect(made),
                standard.expect(made),
            )
        })
        .collect();
    assert!(!entries.is_empty());
    for (language, text) in CATALOGS {
        let words = catalog(text);
        menu.reword(language);
        for (key, own, check, standard) in &entries {
            let word = words[*key].as_str();
            assert!(!word.is_empty(), "{language} {key}");
            assert_eq!(own.text().expect("text"), word);
            assert_eq!(check.text().expect("text"), word);
            assert_eq!(standard.text().expect("text"), word);
        }
    }
}

#[test]
fn a_language_the_page_shows_reaches_the_menu() {
    let told = include_str!("resident.rs")
        .split_once("pub fn resident_language(")
        .and_then(|(_, rest)| rest.split_once("\n}\n"))
        .expect("the command")
        .0;
    assert!(told.contains("menu.reword(&language);"), "{told}");
}
